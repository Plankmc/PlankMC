//! M10b throwers and Riptide through the game loop (B35, B36; X1 S2, S12, S14): `use_item`
//! packets in, the user's and an observer's packets out.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_ports::testing::MemoryStorage;
use plank_ports::{ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as ids;
use plank_protocol::packets::play::{self, EntityDataValue};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Difficulty, GameProfile};

use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::super::super::{Inbound, ServerState};

fn world_info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

fn join(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    state.handle(
        Inbound::Packet {
            connection,
            packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    recorder
}

/// A thrower (connection 1) holding `count` of `item` in the first hotbar slot, and an
/// observer (connection 2), both settled; recordings cleared.
fn setup(item: &str, count: i32) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder, Recorder) {
    let (mut state, storage, channel) = state_full(2, |_| {}, world_info(), |_| {}, test_ports());
    let thrower = join(&mut state, &storage, &channel, 1, "Thrower");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stack_of(item, count));
    let observer = join(&mut state, &storage, &channel, 2, "Observer");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    thrower.0.lock().unwrap().clear();
    observer.0.lock().unwrap().clear();
    (state, storage, channel, thrower, observer)
}

fn stack_of(item: &str, count: i32) -> plank_items::ItemStack {
    plank_items::ItemStack::of(plank_items::ItemId::from_name(item).unwrap(), count)
}

fn use_item(state: &mut ServerState, sequence: i32) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand: play::InteractionHand::MainHand,
                sequence: VarInt(sequence),
                yaw: -90.0,
                pitch: -20.0,
            }),
        },
        Instant::now(),
    );
}

fn packets(recorder: &Recorder) -> Vec<(i32, Bytes)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, Bytes::copy_from_slice(body)))
            }
            _ => None,
        })
        .collect()
}

/// The throw's packets so far (other traffic left out), and clears the recording.
fn throw_ids(recorder: &Recorder) -> Vec<i32> {
    let interesting = [
        ids::ADD_ENTITY,
        ids::SOUND,
        ids::COOLDOWN,
        ids::CONTAINER_SET_SLOT,
    ];
    let ids = packets(recorder)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| interesting.contains(id))
        .collect();
    recorder.0.lock().unwrap().clear();
    ids
}

fn cooldowns(recorder: &Recorder) -> Vec<(String, i32)> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == ids::COOLDOWN)
        .map(|(_, body)| {
            let packet: play::Cooldown = plank_protocol::decode_exact(&body).unwrap();
            (packet.group.to_string(), packet.duration.0)
        })
        .collect()
}

/// `EmptyMapItem.use`: an empty map becomes a filled map of the level at the player's
/// position (scale 0, tracking on, not unlimited), saved under a fresh id.
#[test]
fn an_empty_map_becomes_a_filled_map() {
    use plank_items::{ComponentType, ComponentValue};

    let (mut state, _storage, _channel, thrower, _observer) = setup("minecraft:map", 1);
    use_item(&mut state, 1);
    let stack = state.players[&1].inventory().items.stack(0).unwrap();
    assert_eq!(stack.item().name(), "minecraft:filled_map");
    assert_eq!(stack.count(), 1);
    let Some(ComponentValue::Int(id)) = stack.get(ComponentType::MAP_ID) else {
        panic!("no map id");
    };
    let entry = state.maps.get(*id).unwrap();
    assert_eq!(entry.data.scale, 0);
    assert!(entry.data.tracking_position);
    assert!(!entry.data.unlimited_tracking);
    assert_eq!(entry.data.dimension.as_str(), "minecraft:overworld");
    assert_eq!((entry.data.center_x, entry.data.center_z), (0, 0));
    // The entity sound and the held slot update reach the user.
    let ids: Vec<i32> = packets(&thrower).into_iter().map(|(id, _)| id).collect();
    assert!(ids.contains(&ids::SOUND_ENTITY));
    assert!(ids.contains(&ids::CONTAINER_SET_SLOT));
    // `EmptyMapItem.use` counts the item's use.
    assert_eq!(
        state.players[&1]
            .stats()
            .get(&plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Used,
                "minecraft:map"
            )),
        1
    );
}

/// Opening an empty map broadcasts its sound as an entity sound to the players within
/// range (the holder included), like vanilla's `playSound(null, player, ...)` — not only
/// to the holder.
#[test]
fn opening_an_empty_map_sounds_to_nearby_players() {
    let (mut state, _storage, _channel, thrower, observer) = setup("minecraft:map", 1);
    use_item(&mut state, 1);
    let thrower_id = state.players[&1].entity_id();
    for (name, recorder) in [("thrower", &thrower), ("observer", &observer)] {
        let heard: Vec<play::SoundEntity> = packets(recorder)
            .into_iter()
            .filter(|(id, _)| *id == ids::SOUND_ENTITY)
            .map(|(_, body)| plank_protocol::decode_exact(&body).unwrap())
            .collect();
        assert_eq!(heard.len(), 1, "{name} heard {} entity sounds", heard.len());
        assert_eq!(heard[0].entity_id.0, thrower_id);
        assert_eq!((heard[0].volume, heard[0].pitch), (1.0, 1.0));
    }
}

/// A held map is scanned on the next tick and its data sent (`map_item_data`).
#[test]
fn a_held_map_sends_its_data() {
    let (mut state, _storage, _channel, thrower, _observer) = setup("minecraft:map", 1);
    use_item(&mut state, 1);
    state.tick(Instant::now());
    let ids: Vec<i32> = packets(&thrower).into_iter().map(|(id, _)| id).collect();
    assert!(ids.contains(&ids::MAP_ITEM_DATA), "{ids:?}");
}

fn hotbar_count(state: &ServerState) -> i32 {
    state.players[&1]
        .inventory()
        .items
        .stack(0)
        .unwrap()
        .count()
}

/// B35 (X1 S2, S12): a thrown ender pearl: the pearl's `add_entity`, the throw sound, then
/// `cooldown minecraft:ender_pearl 20`, then the slot, all at once; the observer sees the
/// pearl and hears the sound, never the cooldown. The wind charge's cooldown is 10.
#[test]
fn pearl_and_wind_cooldowns_20_10() {
    let (mut state, _storage, _channel, thrower, observer) = setup("minecraft:ender_pearl", 3);
    use_item(&mut state, 1);
    assert_eq!(
        cooldowns(&thrower),
        [("minecraft:ender_pearl".to_owned(), 20)]
    );
    assert_eq!(
        throw_ids(&thrower),
        [
            ids::ADD_ENTITY,
            ids::SOUND,
            ids::COOLDOWN,
            ids::CONTAINER_SET_SLOT
        ]
    );
    assert_eq!(throw_ids(&observer), [ids::ADD_ENTITY, ids::SOUND]);
    assert_eq!(hotbar_count(&state), 2);
    state.flush_awards();
    let used = |state: &ServerState, name: &str| {
        state.players[&1]
            .stats()
            .get(&plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Used,
                name,
            ))
    };
    assert_eq!(used(&state, "minecraft:ender_pearl"), 1, "the pearl's use");

    let (mut state, _storage, _channel, thrower, _observer) = setup("minecraft:wind_charge", 3);
    use_item(&mut state, 1);
    assert_eq!(
        cooldowns(&thrower),
        [("minecraft:wind_charge".to_owned(), 10)]
    );
    // A snowball has no cooldown.
    let (mut state, _storage, _channel, thrower, _observer) = setup("minecraft:snowball", 3);
    use_item(&mut state, 1);
    assert!(cooldowns(&thrower).is_empty());
    assert_eq!(
        throw_ids(&thrower),
        [ids::ADD_ENTITY, ids::SOUND, ids::CONTAINER_SET_SLOT]
    );
    // The throwers count the item's use.
    state.flush_awards();
    assert_eq!(used(&state, "minecraft:snowball"), 1);
}

/// B35 (M10 D29): a second throw during the cooldown is refused silently: no entity, no
/// sound, no slot, the pearl kept.
#[test]
fn use_on_cooldown_silent() {
    let (mut state, _storage, _channel, thrower, observer) = setup("minecraft:ender_pearl", 3);
    use_item(&mut state, 1);
    thrower.0.lock().unwrap().clear();
    observer.0.lock().unwrap().clear();
    use_item(&mut state, 2);
    assert!(throw_ids(&thrower).is_empty());
    assert!(throw_ids(&observer).is_empty());
    assert_eq!(hotbar_count(&state), 2);
}

/// `Item.use`'s consumable branch is the default action only: a snowball with a consumable
/// component still throws, while a stick with the same component starts a consumable use.
#[test]
fn a_consumable_does_not_replace_a_class_use() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:snowball", 2);
    let apple = stack_of("minecraft:apple", 1);
    let consumable = apple
        .get(plank_items::components::ComponentType::CONSUMABLE)
        .unwrap()
        .clone();
    let mut snowball = stack_of("minecraft:snowball", 2);
    snowball.set(
        plank_items::components::ComponentType::CONSUMABLE,
        consumable.clone(),
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, snowball);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();
    use_item(&mut state, 1);
    assert!(
        packets(&thrower)
            .iter()
            .any(|(id, _)| *id == ids::ADD_ENTITY),
        "the snowball is thrown"
    );

    let (mut state, _storage, _channel, thrower, _observer) = setup("minecraft:stick", 2);
    let mut stick = stack_of("minecraft:stick", 1);
    stick.set(
        plank_items::components::ComponentType::CONSUMABLE,
        consumable,
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stick);
    use_item(&mut state, 1);
    assert!(
        !packets(&thrower)
            .iter()
            .any(|(id, _)| *id == ids::ADD_ENTITY)
    );
    assert!(state.players[&1].living().use_state.is_using());
}

/// The poses the observer got for the thrower (entity data index 6).
fn poses(recorder: &Recorder, entity: i32) -> Vec<i32> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == ids::SET_ENTITY_DATA)
        .filter_map(|(_, body)| {
            let packet: play::SetEntityData = plank_protocol::decode_exact(&body).ok()?;
            (packet.entity_id.0 == entity).then_some(packet.items)
        })
        .flatten()
        .filter_map(|item| match item.value {
            EntityDataValue::Pose(pose) if item.index == 6 => Some(pose),
            _ => None,
        })
        .collect()
}

/// B36 (X1 S14): Riptide's spin shows as pose 4 (`spin_attack`) to the trackers while living
/// flag bit 4 is set, and the pose returns to standing when the spin ends.
#[test]
fn riptide_pose_follows_the_spin_flag() {
    let (mut state, storage, channel, _thrower, observer) = setup("minecraft:trident", 1);
    let entity = state.players[&1].entity_id();
    // The two players stand in one place, so the spin hits at once and ends: the spin is
    // started again before each of the first ticks, as a long spin would be.
    for _ in 0..2 {
        {
            let living = state.players.get_mut(&1).unwrap().living_mut();
            living.spin_attack_ticks = plank_game::interaction::shoot::RIPTIDE_TICKS;
            living.use_state.flags |= plank_game::interaction::shoot::SPIN_FLAG;
        }
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    assert_eq!(
        poses(&observer, entity),
        [plank_protocol::packets::play::entity::pose::SPIN_ATTACK]
    );
    observer.0.lock().unwrap().clear();
    for _ in 0..25 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    assert_eq!(
        poses(&observer, entity),
        [plank_protocol::packets::play::entity::pose::STANDING]
    );
    assert_eq!(state.players[&1].living().use_state.flags & 4, 0);
}

fn use_item_hand(
    state: &mut ServerState,
    connection: ConnectionId,
    hand: play::InteractionHand,
    sequence: i32,
) {
    state.handle(
        Inbound::Packet {
            connection,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand,
                sequence: VarInt(sequence),
                yaw: 0.0,
                pitch: 0.0,
            }),
        },
        Instant::now(),
    );
}

fn written_book(with_content: bool) -> plank_items::ItemStack {
    use plank_items::components::book::{Filterable, WrittenBookContent};
    use plank_items::components::{ComponentType, ComponentValue};
    use std::sync::Arc;
    let mut stack = stack_of("minecraft:written_book", 1);
    if with_content {
        stack.set(
            ComponentType::WRITTEN_BOOK_CONTENT,
            ComponentValue::WrittenBook(Arc::new(WrittenBookContent {
                title: Filterable::pass_through("T".into()),
                author: "A".into(),
                generation: 0,
                pages: Vec::new(),
                resolved: false,
            })),
        );
    }
    stack
}

fn used_stat_count(state: &ServerState, connection: ConnectionId, item: &str) -> i32 {
    use plank_game::stat::{StatKey, StatKind};
    state
        .players
        .get(&connection)
        .unwrap()
        .stats()
        .get(&StatKey::new(StatKind::Used, item))
}

#[test]
fn written_book_main_hand_opens_and_counts() {
    let (mut state, storage, channel, thrower, observer) = setup("minecraft:written_book", 1);
    let book = written_book(true);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book.clone());
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();
    observer.0.lock().unwrap().clear();

    use_item(&mut state, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    assert!(
        out.iter().any(|(id, _)| *id == ids::OPEN_BOOK),
        "expected open_book, got {out:?}"
    );
    assert!(!out.iter().any(|(id, _)| *id == ids::SWING_ANIMATION));
    let obs = packets(&observer);
    assert!(
        obs.iter().any(|(id, _)| *id == ids::SWING_ANIMATION),
        "observer should see swing: {obs:?}"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:written_book"), 1);
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(0)
            .as_ref(),
        Some(&book)
    );
}

#[test]
fn written_book_offhand_opens() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:written_book", 1);
    let book = written_book(true);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(40, book.clone()); // offhand
    // clear main hand
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, plank_items::ItemStack::EMPTY);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();

    use_item_hand(&mut state, 1, play::InteractionHand::OffHand, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    let opens: Vec<_> = out.iter().filter(|(id, _)| *id == ids::OPEN_BOOK).collect();
    assert_eq!(opens.len(), 1, "expected one open_book: {out:?}");
    let mut body: &[u8] = &opens[0].1;
    let packet = play::OpenBook::decode(&mut body).unwrap();
    assert_eq!(packet.hand, play::InteractionHand::OffHand);
    assert_eq!(used_stat_count(&state, 1, "minecraft:written_book"), 1);
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(40)
            .as_ref(),
        Some(&book)
    );
}

#[test]
fn written_book_without_content_counts_but_no_open() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:written_book", 1);
    let book = written_book(false);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book.clone());
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();

    use_item(&mut state, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    assert!(
        !out.iter().any(|(id, _)| *id == ids::OPEN_BOOK),
        "no open_book expected: {out:?}"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:written_book"), 1);
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(0)
            .as_ref(),
        Some(&book)
    );
}

#[test]
fn writable_book_counts_but_no_open() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:writable_book", 1);
    let before = state
        .players
        .get(&1)
        .unwrap()
        .inventory()
        .items
        .stack(0)
        .unwrap();
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();

    use_item(&mut state, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    assert!(
        !out.iter().any(|(id, _)| *id == ids::OPEN_BOOK),
        "no open_book for writable book: {out:?}"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:writable_book"), 1);
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(0)
            .as_ref(),
        Some(&before)
    );
}

#[test]
fn spectator_book_use_does_nothing() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:written_book", 1);
    let book = written_book(true);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book.clone());
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Spectator);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();

    use_item(&mut state, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    assert!(
        !out.iter().any(|(id, _)| *id == ids::OPEN_BOOK),
        "spectator should not open: {out:?}"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:written_book"), 0);
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(0)
            .as_ref(),
        Some(&book)
    );
}

#[test]
fn writable_book_with_written_content_opens_by_component() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:writable_book", 1);
    let mut book = stack_of("minecraft:writable_book", 1);
    // A writable book carrying written book content still opens (component decides).
    let content = written_book(true)
        .get(plank_items::components::ComponentType::WRITTEN_BOOK_CONTENT)
        .unwrap()
        .clone();
    book.set(
        plank_items::components::ComponentType::WRITTEN_BOOK_CONTENT,
        content,
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book.clone());
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();

    use_item(&mut state, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    assert!(
        out.iter().any(|(id, _)| *id == ids::OPEN_BOOK),
        "expected open_book: {out:?}"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:writable_book"), 1);
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(0)
            .as_ref(),
        Some(&book)
    );
}

#[test]
fn written_book_with_consumable_component_opens_and_is_not_eaten() {
    let (mut state, storage, channel, thrower, _observer) = setup("minecraft:written_book", 1);
    let mut book = written_book(true);
    // Give the book a consumable component (like food). The book's own use wins.
    let apple = stack_of("minecraft:apple", 1);
    let consumable = apple
        .get(plank_items::components::ComponentType::CONSUMABLE)
        .unwrap()
        .clone();
    book.set(
        plank_items::components::ComponentType::CONSUMABLE,
        consumable,
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book.clone());
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    thrower.0.lock().unwrap().clear();

    use_item(&mut state, 1);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);

    let out = packets(&thrower);
    assert!(
        out.iter().any(|(id, _)| *id == ids::OPEN_BOOK),
        "expected open_book: {out:?}"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:written_book"), 1);
    // Not eaten: stack unchanged.
    assert_eq!(
        state
            .players
            .get(&1)
            .unwrap()
            .inventory()
            .items
            .stack(0)
            .as_ref(),
        Some(&book)
    );
}

/// Casting a fishing rod counts the rod's own use, not an invalid `minecraft:custom` entry
/// named `minecraft:used`.
#[test]
fn a_fishing_cast_counts_the_rod_not_a_custom_entry() {
    use plank_game::stat::{StatKey, StatKind};

    let (mut state, _storage, _channel, _thrower, _observer) = setup("minecraft:fishing_rod", 1);
    use_item(&mut state, 1);
    state.flush_awards();
    let stats = state.players[&1].stats();
    assert_eq!(
        stats.get(&StatKey::new(StatKind::Used, "minecraft:fishing_rod")),
        1,
        "the rod's use"
    );
    assert_eq!(
        stats.get(&StatKey::custom("minecraft:used")),
        0,
        "no invalid custom entry"
    );
}

// ---------------------------------------------------------------------------------------------
// Armor equip on use (`Equippable.swapWithEquipmentSlot`)
// ---------------------------------------------------------------------------------------------

/// The thrower's chest equipment.
fn worn_chest(state: &ServerState) -> plank_items::ItemStack {
    use plank_items::components::equippable::EquipmentSlot;

    state.players[&1]
        .inventory()
        .items
        .equipment_slot(EquipmentSlot::Chest)
        .stack()
        .cloned()
        .unwrap_or_default()
}

/// Wears `stack` in the chest slot before the use.
fn wear_chest(state: &mut ServerState, stack: plank_items::ItemStack) {
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(38, stack);
}

/// A stack carrying the binding curse.
fn binding_curse(stack: plank_items::ItemStack) -> plank_items::ItemStack {
    use plank_items::components::records::Enchantments;
    use plank_items::{ComponentType, ComponentValue};

    let mut stack = stack;
    let mut levels = std::collections::BTreeMap::new();
    levels.insert(
        plank_items::registry::Ref::from_name("minecraft:binding_curse").unwrap(),
        1,
    );
    stack.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
    );
    stack
}

#[test]
fn armor_use_equips_into_the_empty_slot() {
    let (mut state, _storage, _channel, thrower, _observer) = setup("minecraft:iron_chestplate", 1);
    use_item(&mut state, 1);
    assert_eq!(worn_chest(&state), stack_of("minecraft:iron_chestplate", 1));
    assert!(
        state.players[&1].inventory().items.main_hand().is_empty(),
        "the hand gave the armor away"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:iron_chestplate"), 1);
    assert!(
        packets(&thrower).iter().any(|(id, _)| *id == ids::SOUND),
        "the equip sound"
    );
}

#[test]
fn armor_use_swaps_with_the_worn_stack() {
    let (mut state, _storage, _channel, _thrower, _observer) =
        setup("minecraft:iron_chestplate", 1);
    wear_chest(&mut state, stack_of("minecraft:leather_chestplate", 1));
    use_item(&mut state, 1);
    assert_eq!(worn_chest(&state), stack_of("minecraft:iron_chestplate", 1));
    assert_eq!(
        state.players[&1]
            .inventory()
            .items
            .main_hand()
            .stack()
            .cloned(),
        Some(stack_of("minecraft:leather_chestplate", 1))
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:iron_chestplate"), 1);
}

#[test]
fn armor_use_in_creative_keeps_the_item() {
    let (mut state, _storage, _channel, _thrower, _observer) =
        setup("minecraft:iron_chestplate", 1);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Creative);
    use_item(&mut state, 1);
    assert_eq!(worn_chest(&state), stack_of("minecraft:iron_chestplate", 1));
    assert_eq!(
        state.players[&1]
            .inventory()
            .items
            .main_hand()
            .stack()
            .cloned(),
        Some(stack_of("minecraft:iron_chestplate", 1)),
        "creative keeps the used item"
    );
}

#[test]
fn armor_use_of_several_moves_one_and_stores_the_worn() {
    let (mut state, _storage, _channel, _thrower, _observer) =
        setup("minecraft:iron_chestplate", 2);
    wear_chest(&mut state, stack_of("minecraft:leather_chestplate", 1));
    use_item(&mut state, 1);
    assert_eq!(worn_chest(&state), stack_of("minecraft:iron_chestplate", 1));
    let items = &state.players[&1].inventory().items;
    assert_eq!(
        items.main_hand().stack().cloned(),
        Some(stack_of("minecraft:iron_chestplate", 1))
    );
    assert!(
        (0..36)
            .any(|slot| items.stack(slot).as_ref()
                == Some(&stack_of("minecraft:leather_chestplate", 1))),
        "the worn stack went to the inventory"
    );
}

#[test]
fn binding_curse_keeps_the_worn_armor() {
    let (mut state, _storage, _channel, _thrower, _observer) =
        setup("minecraft:iron_chestplate", 1);
    let bound = binding_curse(stack_of("minecraft:leather_chestplate", 1));
    wear_chest(&mut state, bound.clone());
    use_item(&mut state, 1);
    assert_eq!(worn_chest(&state), bound);
    assert_eq!(
        state.players[&1]
            .inventory()
            .items
            .main_hand()
            .stack()
            .cloned(),
        Some(stack_of("minecraft:iron_chestplate", 1))
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:iron_chestplate"), 0);
}

#[test]
fn an_unswappable_head_item_is_not_equipped() {
    // The carved pumpkin is equippable on the head but not swappable: right-clicking it in
    // the air does nothing (its block use needs a block).
    use plank_items::components::equippable::EquipmentSlot;

    let (mut state, _storage, _channel, _thrower, _observer) = setup("minecraft:carved_pumpkin", 1);
    use_item(&mut state, 1);
    assert!(
        state.players[&1]
            .inventory()
            .items
            .equipment_slot(EquipmentSlot::Head)
            .is_empty()
    );
    assert_eq!(
        state.players[&1]
            .inventory()
            .items
            .main_hand()
            .stack()
            .cloned(),
        Some(stack_of("minecraft:carved_pumpkin", 1))
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:carved_pumpkin"), 0);
}

/// `ItemStack.use`: an instant use applies the pre-use stack's `use_remainder`: throwing
/// the last snowball of a stack whose remainder is a bowl leaves the bowl in the hand.
#[test]
fn an_instant_use_applies_the_remainder() {
    let (mut state, _storage, _channel, _thrower, _observer) = setup("minecraft:snowball", 1);
    let mut snowball = stack_of("minecraft:snowball", 1);
    let bowl = stack_of("minecraft:bowl", 1);
    let template = plank_items::ItemStackTemplate::from_stack(&bowl).unwrap();
    snowball.set(
        plank_items::components::ComponentType::USE_REMAINDER,
        plank_items::components::ComponentValue::UseRemainder(Arc::new(template)),
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, snowball);
    use_item(&mut state, 1);
    assert_eq!(
        state.players[&1].inventory().items.stack(0).as_ref(),
        Some(&bowl)
    );
}

/// `FoodOnAStickItem.use` counts the item's use on every path that is not a boost: on foot
/// the boost fails and the official still awards it.
#[test]
fn a_failed_on_a_stick_boost_counts_the_use() {
    let (mut state, _storage, _channel, _thrower, _observer) =
        setup("minecraft:carrot_on_a_stick", 2);
    use_item(&mut state, 1);
    assert_eq!(used_stat_count(&state, 1, "minecraft:carrot_on_a_stick"), 1);
}

/// `SpawnEggItem.use` counts the egg's use when it spawned a mob in a fluid source.
#[test]
fn a_spawn_egg_used_on_water_counts_the_use() {
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;

    let (mut state, _storage, _channel, _thrower, _observer) = setup("minecraft:cow_spawn_egg", 2);
    // Looking down 45 degrees to the east: the ray enters this source from its side.
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    assert!(state.level_blocks().set_block_default(
        BlockPos::new(2, -60, 0),
        water,
        UpdateFlags::ALL
    ));
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand: play::InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: -90.0,
                pitch: 45.0,
            }),
        },
        Instant::now(),
    );
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        1,
        "the egg spawned its mob"
    );
    assert_eq!(used_stat_count(&state, 1, "minecraft:cow_spawn_egg"), 1);
}

/// `KnowledgeBookItem.use`: the book is consumed, a valid recipe list is learned and the use
/// counted; an unknown recipe answers FAIL after consuming it, without a use.
#[test]
fn knowledge_book_learns_recipes_and_counts_its_use() {
    use std::sync::Arc;

    use plank_items::components::{ComponentType, ComponentValue};
    use plank_types::Identifier;

    fn book(recipe: &str) -> plank_items::ItemStack {
        let mut book = stack_of("minecraft:knowledge_book", 1);
        book.set(
            ComponentType::RECIPES,
            ComponentValue::Recipes(Arc::new(vec![Identifier::minecraft(recipe).unwrap()])),
        );
        book
    }

    let (mut state, _storage, _channel, _thrower, _observer) = setup("minecraft:knowledge_book", 1);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book("stick"));
    use_item(&mut state, 1);
    assert_eq!(used_stat_count(&state, 1, "minecraft:knowledge_book"), 1);
    assert!(state.players[&1].inventory().items.main_hand().is_empty());
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, book("nope"));
    use_item(&mut state, 1);
    assert_eq!(
        used_stat_count(&state, 1, "minecraft:knowledge_book"),
        1,
        "an unknown recipe counts no use"
    );
    assert!(state.players[&1].inventory().items.main_hand().is_empty());
}
