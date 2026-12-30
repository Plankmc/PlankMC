//! The inventory packets through the game loop: join, held slot, creative slots, clicks, hand
//! swap, pick block, and the quit save.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::menu::MenuPacket;
use plank_game::world::events::WorldEvent;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack, ItemStackTemplate};
use plank_nbt::{Compound, Tag};
use plank_ports::{
    ClientSink, JoinRequest, Outbound, PlayerData, PlayerLoadResult, SinkClosed, StoredPlayer,
    WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::Encode;
use plank_protocol::frame::{MAX_FRAME_LEN, MAX_UNCOMPRESSED_LEN};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::block::{PlayerAction, PlayerActionKind};
use plank_protocol::packets::play::inventory::{ChangedSlot, ClickType};
use plank_protocol::packets::play::{
    self, ContainerClick, ContainerSetContent, ContainerSetSlot, PickItemFromBlock, SetCarriedItem,
    SetCreativeModeSlot,
};
use plank_protocol::types::{
    DelimitedComponent, DelimitedItem, DelimitedStack, HashedItem, HashedStack, VarInt,
};
use plank_types::{BlockPos, Difficulty, GameMode, GameProfile};

use crate::game::tests::{Channel, Recorder, pump, state_with, with_subscriber};
use crate::game::{Inbound, ServerState};

const ALEX: u64 = 1;

fn world() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        plank_ports::SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

struct Game {
    state: ServerState,
    storage: Arc<plank_ports::testing::MemoryStorage>,
    channel: Channel,
    client: Recorder,
}

impl Game {
    fn new(stored: Option<StoredPlayer>) -> Self {
        let client = Recorder::default();
        let mut game = Self::with_sink(stored, Box::new(client.clone()));
        game.client = client;
        game
    }

    /// A game whose player's packets go to `sink`; [`Game::take`] then sees nothing.
    fn with_sink(stored: Option<StoredPlayer>, sink: Box<dyn ClientSink>) -> Self {
        let (mut state, storage, channel) = state_with(2, |_| {}, world());
        if let Some(stored) = stored {
            storage.script_player(
                GameProfile::offline("Alex").id,
                PlayerLoadResult::Loaded(Box::new(PlayerData {
                    stored,
                    raw: Arc::new(Compound::new()),
                })),
            );
        }
        state.handle(
            Inbound::Join(JoinRequest {
                connection: ALEX,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink,
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        assert!(state.players.contains_key(&ALEX));
        Self {
            state,
            storage,
            channel,
            client: Recorder::default(),
        }
    }

    fn packet(&mut self, packet: play::Serverbound) {
        self.state.handle(
            Inbound::Packet {
                connection: ALEX,
                packet,
            },
            Instant::now(),
        );
    }

    /// Bodies of the packets sent since the last call, with their ids.
    fn take(&self) -> Vec<(i32, Bytes)> {
        let mut sent = self.client.0.lock().unwrap();
        sent.drain(..)
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = &bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    Some((id, Bytes::copy_from_slice(body)))
                }
                _ => None,
            })
            .collect()
    }

    fn inv(&self) -> &plank_game::inventory::player::PlayerInventory {
        &self.state.players[&ALEX].inventory().items
    }
}

fn stone(count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), count)
}

fn entry(slot: i8, id: &str, count: i32) -> Compound {
    let mut c = Compound::new();
    c.insert("Slot", Tag::Byte(slot));
    c.insert("id", Tag::String(id.into()));
    c.insert("count", Tag::Int(count));
    c
}

fn slots_of(packets: &[(i32, Bytes)]) -> Vec<ContainerSetSlot> {
    packets
        .iter()
        .filter(|(id, _)| *id == cb::CONTAINER_SET_SLOT)
        .map(|(_, body)| {
            let mut body: &[u8] = body;
            ContainerSetSlot::decode(&mut body).unwrap()
        })
        .collect()
}

#[test]
fn join_sends_window0_twice_with_the_off_hand() {
    let game = Game::new(None);
    let packets = game.take();
    let ids: Vec<i32> = packets.iter().map(|(id, _)| *id).collect();
    let center = ids
        .iter()
        .position(|id| *id == cb::SET_CHUNK_CACHE_CENTER)
        .unwrap();
    assert_eq!(
        ids[center + 1..center + 3],
        [cb::CONTAINER_SET_CONTENT, cb::CONTAINER_SET_SLOT]
    );
    // Paper's second send comes after the player's own join message and the tab list.
    let joined = ids.iter().position(|id| *id == cb::SYSTEM_CHAT).unwrap();
    let info = ids
        .iter()
        .position(|id| *id == cb::PLAYER_INFO_UPDATE)
        .unwrap();
    assert!(center + 2 < joined && joined < info, "{ids:?}");
    assert_eq!(
        ids[info + 1..info + 3],
        [cb::CONTAINER_SET_CONTENT, cb::CONTAINER_SET_SLOT]
    );
    let mut body: &[u8] = &packets[center + 1].1;
    let content = ContainerSetContent::decode(&mut body).unwrap();
    assert_eq!((content.container_id.0, content.state_id.0), (0, 1));
    assert_eq!(content.items.len(), 46);
    let state_ids: Vec<i32> = slots_of(&packets).iter().map(|s| s.state_id.0).collect();
    assert_eq!(state_ids, vec![2, 4]);
}

#[test]
fn stored_items_load_and_save_with_locked_entries_kept() {
    let mut broken = entry(7, "minecraft:stone", 2);
    let mut components = Compound::new();
    components.insert("minecraft:damage", Tag::String("x".into()));
    broken.insert("components", Tag::Compound(components));
    let stored = StoredPlayer {
        inventory: vec![entry(0, "minecraft:stone", 5), broken.clone()],
        ender_items: vec![entry(3, "minecraft:dirt", 1)],
        selected_slot: 2,
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    assert_eq!(game.inv().stack(0).unwrap(), stone(5));
    assert!(game.inv().is_locked(7));
    assert_eq!(game.inv().selected(), 2);
    game.state
        .handle(Inbound::Leave { connection: ALEX }, Instant::now());
    game.storage.complete_all();
    let save = game
        .storage
        .player(GameProfile::offline("Alex").id)
        .unwrap();
    let items = save.fields.items.unwrap();
    assert_eq!(items.inventory.len(), 2);
    assert_eq!(items.inventory[1], broken);
    assert_eq!(items.ender_items, vec![entry(3, "minecraft:dirt", 1)]);
    assert_eq!(items.equipment, None);
    assert_eq!(save.fields.selected_slot, 2);
}

#[test]
fn invalid_held_slot_kicks_and_the_same_slot_is_ignored() {
    let mut game = Game::new(None);
    game.take();
    game.packet(play::Serverbound::SetCarriedItem(SetCarriedItem {
        slot: 0,
    }));
    game.packet(play::Serverbound::SetCarriedItem(SetCarriedItem {
        slot: 4,
    }));
    assert_eq!(game.inv().selected(), 4);
    assert!(game.take().is_empty());
    game.packet(play::Serverbound::SetCarriedItem(SetCarriedItem {
        slot: 9,
    }));
    assert!(game.state.players[&ALEX].is_disconnected());
    let ids: Vec<i32> = game.take().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![cb::DISCONNECT]);
}

fn creative_stone(slot: i16, count: i32) -> play::Serverbound {
    play::Serverbound::SetCreativeModeSlot(SetCreativeModeSlot {
        slot,
        stack: DelimitedStack::Item(DelimitedItem {
            item: i32::from(ItemId::from_name("minecraft:stone").unwrap().raw()),
            count,
            added: Vec::new(),
            removed: Vec::new(),
        }),
    })
}

#[test]
fn creative_slots_need_creative_mode_and_valid_stacks() {
    let mut game = Game::new(None);
    game.packet(creative_stone(36, 64));
    assert!(game.inv().stack(0).unwrap().is_empty());
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(creative_stone(36, 64));
    assert_eq!(game.inv().stack(0).unwrap(), stone(64));
    // Not echoed.
    assert!(slots_of(&game.take()).is_empty());
    // Over the max stack size: ignored. Negative slot: a drop.
    game.packet(creative_stone(37, 65));
    assert!(game.inv().stack(1).unwrap().is_empty());
    // The drop spawns at once (the item entities' throttle); the spawn chunk is loaded first.
    for _ in 0..2 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    game.packet(creative_stone(-1, 3));
    assert_eq!(game.state.item_count(), 1);
    // An undecodable component kicks.
    game.packet(play::Serverbound::SetCreativeModeSlot(
        SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: 1,
                count: 1,
                added: vec![plank_protocol::types::DelimitedComponent {
                    component_type: 3,
                    value: Bytes::from_static(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
                }],
                removed: Vec::new(),
            }),
        },
    ));
    assert!(game.state.players[&ALEX].is_disconnected());
}

#[test]
fn a_survival_players_creative_stack_is_never_decoded() {
    // Vanilla skips the whole packet outside creative mode before the stack codec runs,
    // so even an undecodable stack is simply ignored: no kick, nothing sent.
    let mut game = Game::new(None);
    game.take();
    game.packet(play::Serverbound::SetCreativeModeSlot(
        SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: 1,
                count: 1,
                added: vec![plank_protocol::types::DelimitedComponent {
                    component_type: 3,
                    value: Bytes::from_static(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
                }],
                removed: Vec::new(),
            }),
        },
    ));
    assert!(!game.state.players[&ALEX].is_disconnected());
    assert!(game.take().is_empty());
    assert!(game.inv().stack(0).unwrap().is_empty());
}

#[test]
fn an_oversized_creative_stack_kicks_in_creative_mode() {
    // In creative mode the stack is decoded, and a custom_data component whose NBT is
    // over the network quota is a protocol error, as vanilla's decoder refuses it.
    let count: i32 = 1_000_000;
    let mut value = vec![10, 0, 1, b'l', 9, 10];
    value.extend_from_slice(&count.to_be_bytes());
    value.resize(value.len() + 1_000_000, 0);
    value.push(0);
    let mut game = Game::new(None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(play::Serverbound::SetCreativeModeSlot(
        SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: i32::from(ItemId::from_name("minecraft:stone").unwrap().raw()),
                count: 1,
                added: vec![plank_protocol::types::DelimitedComponent {
                    component_type: 0,
                    value: Bytes::from(value),
                }],
                removed: Vec::new(),
            }),
        },
    ));
    assert!(game.state.players[&ALEX].is_disconnected());
}

/// The canonical names of the first `n` items whose 26.3 id differs from the canonical one.
fn shifted_items(n: usize) -> Vec<&'static str> {
    let table = plank_data::translation::registry("minecraft:item").unwrap();
    let mut names = Vec::new();
    for (old, new) in table.from_26_3.iter().enumerate() {
        let Some(new) = new else { continue };
        if usize::try_from(*new).unwrap() == old {
            continue;
        }
        names.push(plank_items::registry::entry_of("minecraft:item", *new).unwrap());
        if names.len() == n {
            break;
        }
    }
    assert_eq!(names.len(), n);
    names
}

/// The shulker of the translation tests: container (bundle (enchanted sword)).
fn nested_shulker() -> ItemStack {
    use plank_items::components::container::ContainerContents;
    use plank_items::components::records::Enchantments;
    use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};

    let items = shifted_items(3);
    let enchantment = plank_data::translation::registry("minecraft:enchantment")
        .unwrap()
        .from_26_3
        .iter()
        .flatten()
        .next()
        .copied()
        .unwrap();
    let mut sword_patch = plank_items::ComponentPatch::new();
    sword_patch.set(
        plank_items::ComponentType::ENCHANTMENTS,
        plank_items::ComponentValue::Enchantments(Arc::new(Enchantments {
            levels: std::collections::BTreeMap::from([(
                Ref::<EnchantmentRegistry>::from_id(enchantment).unwrap(),
                3,
            )]),
        })),
    );
    let mut bundle_patch = plank_items::ComponentPatch::new();
    bundle_patch.set(
        plank_items::ComponentType::BUNDLE_CONTENTS,
        plank_items::ComponentValue::BundleContents(Arc::new(
            plank_items::components::container::BundleContents::new(vec![ItemStackTemplate {
                item: ItemId::from_name(items[0]).unwrap(),
                count: 1,
                patch: sword_patch,
            }]),
        )),
    );
    let mut shulker_patch = plank_items::ComponentPatch::new();
    shulker_patch.set(
        plank_items::ComponentType::CONTAINER,
        plank_items::ComponentValue::Container(Arc::new(ContainerContents {
            items: vec![Some(ItemStackTemplate {
                item: ItemId::from_name(items[1]).unwrap(),
                count: 1,
                patch: bundle_patch,
            })],
        })),
    );
    ItemStack::new(ItemId::from_name(items[2]).unwrap(), 1, shulker_patch)
}

/// The canonical delimited form of a stack.
fn delimited(stack: &ItemStack) -> DelimitedStack {
    use plank_items::wire::Writer;

    let added = stack
        .patch()
        .added()
        .map(|(ty, value)| {
            let mut bytes = Vec::new();
            value.write_wire(ty, &mut Writer::new(&mut bytes)).unwrap();
            DelimitedComponent {
                component_type: i32::from(ty.raw()),
                value: Bytes::from(bytes),
            }
        })
        .collect();
    let removed = stack
        .patch()
        .removed()
        .map(|ty| i32::from(ty.raw()))
        .collect();
    DelimitedStack::Item(DelimitedItem {
        item: i32::from(stack.item().raw()),
        count: stack.count(),
        added,
        removed,
    })
}

/// The 26.3 wire form of a canonical stack (`ItemStack.OPTIONAL_STREAM_CODEC`).
fn stack_26_3(stack: &ItemStack) -> Vec<u8> {
    use plank_items::wire::{Wire, Writer};

    let mut bytes = Vec::new();
    let mut w = Writer::with_translation(
        &mut bytes,
        plank_items::registry::IdTranslation::new(
            plank_data::GameVersion::V26_4,
            plank_data::GameVersion::V26_3,
        ),
    );
    w.var_int(stack.count());
    stack.item().write(&mut w).unwrap();
    stack.patch().write_wire(&mut w).unwrap();
    bytes
}

/// The 26.3 delimited form of a canonical stack (the client side of `set_creative_mode_slot`).
fn delimited_26_3(stack: &ItemStack) -> DelimitedStack {
    use plank_items::wire::{Wire, Writer};

    let translation = plank_items::registry::IdTranslation::new(
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    );
    let mut item_bytes = Vec::new();
    stack
        .item()
        .write(&mut Writer::with_translation(&mut item_bytes, translation))
        .unwrap();
    let item = VarInt::decode(&mut &item_bytes[..]).unwrap().0;
    let added = stack
        .patch()
        .added()
        .map(|(ty, value)| {
            let mut ty_bytes = Vec::new();
            ty.write(&mut Writer::with_translation(&mut ty_bytes, translation))
                .unwrap();
            let component_type = VarInt::decode(&mut &ty_bytes[..]).unwrap().0;
            let mut bytes = Vec::new();
            value
                .write_wire(ty, &mut Writer::with_translation(&mut bytes, translation))
                .unwrap();
            DelimitedComponent {
                component_type,
                value: Bytes::from(bytes),
            }
        })
        .collect();
    let removed = stack
        .patch()
        .removed()
        .map(|ty| {
            let mut ty_bytes = Vec::new();
            ty.write(&mut Writer::with_translation(&mut ty_bytes, translation))
                .unwrap();
            VarInt::decode(&mut &ty_bytes[..]).unwrap().0
        })
        .collect();
    DelimitedStack::Item(DelimitedItem {
        item,
        count: stack.count(),
        added,
        removed,
    })
}

/// The 26.3 packet bytes (id and body) of `packet`.
fn session_packet<P: plank_protocol::Packet + plank_protocol::Encode>(
    version: plank_data::GameVersion,
    packet: &P,
) -> Vec<u8> {
    let id = plank_protocol::version_ids::table(version.family(), "play", "serverbound")
        .unwrap()
        .id_of(
            plank_protocol::version_ids::table(
                plank_data::GameVersion::V26_4.family(),
                "play",
                "serverbound",
            )
            .unwrap()
            .name_of(P::ID)
            .unwrap(),
        )
        .unwrap();
    let mut bytes = Vec::new();
    VarInt(id).encode(&mut bytes).unwrap();
    packet.encode(&mut bytes).unwrap();
    bytes
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one flow: creative in, slot update out, drop out"
)]
fn a_26_3_creative_shulker_is_canonical_inside_and_26_3_again_on_the_way_out() {
    use plank_game::entity::EntityKind;
    use plank_protocol::version::VersionAdapter;

    crate::install_protocol_hooks();
    let adapter = VersionAdapter::explicit(
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    );
    let mut game = Game::new(None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();

    let shulker = nested_shulker();

    // The 26.3 client sends the shulker in creative slot 36.
    let session = session_packet(
        plank_data::GameVersion::V26_3,
        &SetCreativeModeSlot {
            slot: 36,
            stack: delimited_26_3(&shulker),
        },
    );
    let canonical = adapter
        .serverbound(plank_protocol::State::Play, &session)
        .unwrap();
    let (_, body) = plank_protocol::frame::split_packet_id(&canonical).unwrap();
    let packet = SetCreativeModeSlot::decode(&mut &body[..]).unwrap();
    // The canonical stack is exactly the in-process one, every nested id translated.
    assert_eq!(packet.stack, delimited(&shulker));
    game.packet(play::Serverbound::SetCreativeModeSlot(packet));
    assert_eq!(game.inv().stack(0).unwrap(), shulker);

    // A stale click makes the server resend window 0; the slot's stack goes out again.
    game.packet(click(37, 1, &[], &ItemStack::EMPTY));
    let sent = game.take();
    let (id, body) = sent
        .iter()
        .find(|(id, _)| *id == cb::CONTAINER_SET_CONTENT)
        .unwrap();
    let content = ContainerSetContent::decode(&mut &body[..]).unwrap();
    assert_eq!(
        plank_items::wire::decode_optional_stack(content.items[36].as_bytes()).unwrap(),
        shulker
    );
    let mut full = Vec::new();
    VarInt(*id).encode(&mut full).unwrap();
    full.extend_from_slice(body);
    let session = adapter
        .clientbound(plank_protocol::State::Play, &full)
        .unwrap();
    let (_, session_body) = plank_protocol::frame::split_packet_id(&session).unwrap();
    let sent_content = plank_protocol::types::with_stack_decode_version(
        Some(plank_data::GameVersion::V26_3),
        || ContainerSetContent::decode(&mut &session_body[..]).unwrap(),
    );
    assert_eq!(sent_content.items[36].as_bytes(), stack_26_3(&shulker));

    // The same stack dropped (negative slot) keeps its canonical form in the world and goes
    // out to the 26.3 client in the 26.3 form.
    for _ in 0..2 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    game.take();
    let session = session_packet(
        plank_data::GameVersion::V26_3,
        &SetCreativeModeSlot {
            slot: -1,
            stack: delimited_26_3(&shulker),
        },
    );
    let canonical = adapter
        .serverbound(plank_protocol::State::Play, &session)
        .unwrap();
    let (_, body) = plank_protocol::frame::split_packet_id(&canonical).unwrap();
    let packet = SetCreativeModeSlot::decode(&mut &body[..]).unwrap();
    game.packet(play::Serverbound::SetCreativeModeSlot(packet));
    let (dropped, stack) = game
        .state
        .block_changes
        .context
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some((entity.base.id, item.stack().clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(stack, shulker);
    let sent = game.take();
    let update = sent
        .iter()
        .filter(|(id, _)| *id == cb::SET_ENTITY_DATA)
        .map(|(_, body)| play::SetEntityData::decode(&mut &body[..]).unwrap())
        .find(|data| data.entity_id.0 == dropped)
        .unwrap();
    let entity_stack = update
        .items
        .iter()
        .find_map(|item| match &item.value {
            play::EntityDataValue::ItemStack(stack) => Some(stack.as_bytes().to_vec()),
            _ => None,
        })
        .unwrap();
    // The dropped item is only seen: its container arrives empty (the menu above had all).
    let seen = emptied(&shulker);
    assert_eq!(
        plank_items::wire::decode_optional_stack(&entity_stack).unwrap(),
        seen
    );
    let mut full = Vec::new();
    VarInt(cb::SET_ENTITY_DATA).encode(&mut full).unwrap();
    update.encode(&mut full).unwrap();
    let session = adapter
        .clientbound(plank_protocol::State::Play, &full)
        .unwrap();
    let (_, session_body) = plank_protocol::frame::split_packet_id(&session).unwrap();
    let session_update = plank_protocol::types::with_stack_decode_version(
        Some(plank_data::GameVersion::V26_3),
        || play::SetEntityData::decode(&mut &session_body[..]).unwrap(),
    );
    let session_stack = session_update
        .items
        .iter()
        .find_map(|item| match &item.value {
            play::EntityDataValue::ItemStack(stack) => Some(stack.as_bytes().to_vec()),
            _ => None,
        })
        .unwrap();
    assert_eq!(session_stack, stack_26_3(&seen));
}

fn hashed(stack: &ItemStack) -> HashedStack {
    if stack.is_empty() {
        return HashedStack::EMPTY;
    }
    HashedStack(Some(HashedItem {
        item: i32::from(stack.item().raw()),
        count: stack.count(),
        added: Vec::new(),
        removed: Vec::new(),
    }))
}

fn click(
    slot: i16,
    state_id: i32,
    changed: &[(i16, ItemStack)],
    carried: &ItemStack,
) -> play::Serverbound {
    play::Serverbound::ContainerClick(ContainerClick {
        container_id: VarInt(0),
        state_id: VarInt(state_id),
        slot,
        button: 0,
        input: ClickType::Pickup,
        changed_slots: changed
            .iter()
            .map(|(slot, stack)| ChangedSlot {
                slot: *slot,
                stack: hashed(stack),
            })
            .collect(),
        carried: hashed(carried),
    })
}

#[test]
fn clicks_move_items_and_quitting_drops_the_carried_stack_before_the_save() {
    let stored = StoredPlayer {
        inventory: vec![entry(9, "minecraft:stone", 5)],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    game.take();
    // Window 0 is at state 4 after the join.
    game.packet(click(9, 4, &[(9, ItemStack::EMPTY)], &stone(5)));
    game.packet(click(10, 4, &[(10, stone(5))], &ItemStack::EMPTY));
    assert_eq!(game.inv().stack(10).unwrap(), stone(5));
    // No slot update (the client predicted both); only the unlocks of the stone, which the
    // click's broadcast runs before its slot updates.
    assert!(game.take().iter().all(|(id, _)| *id == cb::RECIPE_BOOK_ADD));
    // A stale click gets the full content and the off-hand.
    game.packet(click(10, 1, &[(10, ItemStack::EMPTY)], &stone(5)));
    let ids: Vec<i32> = game.take().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![cb::CONTAINER_SET_CONTENT, cb::CONTAINER_SET_SLOT]);
    // Quit with the stack on the cursor: dropped, not saved.
    game.state
        .handle(Inbound::Leave { connection: ALEX }, Instant::now());
    assert!(matches!(
        game.state.block_changes.context.events.events().last(),
        Some(WorldEvent::SpawnItem { stack, .. }) if *stack == stone(5)
    ));
    game.storage.complete_all();
    let save = game
        .storage
        .player(GameProfile::offline("Alex").id)
        .unwrap();
    assert!(save.fields.items.unwrap().inventory.is_empty());
}

/// Paper's `handleContainerClick` returns at once for an immobile player: a dead player's
/// click moves nothing and answers nothing.
#[test]
fn a_dead_players_click_is_ignored() {
    let stored = StoredPlayer {
        inventory: vec![entry(9, "minecraft:stone", 5)],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    game.take();
    let living = game.state.players.get_mut(&ALEX).unwrap().living_mut();
    living.dead = true;
    living.health = 0.0;
    game.packet(click(9, 4, &[(9, ItemStack::EMPTY)], &stone(5)));
    assert_eq!(game.inv().stack(9).unwrap(), stone(5));
    assert!(
        game.take()
            .iter()
            .all(|(id, _)| *id != cb::CONTAINER_SET_SLOT
                && *id != cb::CONTAINER_SET_CONTENT
                && *id != cb::SET_CURSOR_ITEM)
    );
}

/// At shutdown the players are saved, then disconnected (Paper's stop order): an open
/// menu's carried stack and grid drop as item entities before the chunks are saved, so
/// they survive in the world even when the inventory is full.
#[test]
fn shutdown_drops_the_carried_and_grid_when_the_inventory_is_full() {
    let mut game = Game::new(None);
    game.take();
    for _ in 0..3 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    {
        let player = game.state.players.get_mut(&ALEX).unwrap();
        for index in 0..36 {
            player.inventory_mut().items.set_stack(index, stone(64));
        }
        let menu = &mut player.inventory_mut().menus.inventory;
        menu.local[0] = plank_items::ItemSlot::from_stack(ItemStack::of(
            ItemId::from_name("minecraft:oak_log").unwrap(),
            3,
        ));
        menu.core.carried = ItemStack::of(ItemId::from_name("minecraft:diamond").unwrap(), 7);
    }
    super::before_shutdown_save(&mut game.state, ALEX);
    let stacks: Vec<ItemStack> = game
        .state
        .item_snapshot()
        .into_iter()
        .map(|(stack, _, _)| stack)
        .collect();
    for want in [
        ItemStack::of(ItemId::from_name("minecraft:diamond").unwrap(), 7),
        ItemStack::of(ItemId::from_name("minecraft:oak_log").unwrap(), 3),
    ] {
        assert!(stacks.contains(&want), "missing {want:?} in {stacks:?}");
    }
}

#[test]
fn swapping_hands_resyncs_both_slots_next_tick() {
    let stored = StoredPlayer {
        inventory: vec![entry(0, "minecraft:stone", 5)],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    let swap = play::Serverbound::PlayerAction(PlayerAction {
        action: PlayerActionKind::SwapItemWithOffhand,
        pos: BlockPos::new(0, 0, 0),
        face: 0,
        sequence: VarInt(0),
    });
    // Ignored before `player_loaded`.
    game.packet(swap.clone());
    assert_eq!(game.inv().stack(0).unwrap(), stone(5));
    game.packet(play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    game.packet(swap);
    assert_eq!(game.inv().stack(40).unwrap(), stone(5));
    game.take();
    game.state.tick(Instant::now());
    let slots: Vec<(i16, i32)> = slots_of(&game.take())
        .iter()
        .map(|s| (s.slot, s.state_id.0))
        .collect();
    assert_eq!(slots, vec![(36, 5), (45, 6)]);
}

/// A bundle stack holding `items`, with nothing selected.
fn bundle(items: &[ItemStack]) -> ItemStack {
    use plank_items::components::container::BundleContents;
    use plank_items::{ComponentType, ComponentValue, ItemStackTemplate};
    let templates: Vec<ItemStackTemplate> = items
        .iter()
        .filter_map(ItemStackTemplate::from_stack)
        .collect();
    let mut bundle = ItemStack::of(ItemId::from_name("minecraft:bundle").unwrap(), 1);
    bundle.set(
        ComponentType::BUNDLE_CONTENTS,
        ComponentValue::BundleContents(Arc::new(BundleContents::new(templates))),
    );
    bundle
}

/// The selected entry index of a bundle (−1 for none).
fn bundle_selection(stack: &ItemStack) -> i32 {
    match stack.get(plank_items::ComponentType::BUNDLE_CONTENTS) {
        Some(plank_items::ComponentValue::BundleContents(contents)) => contents.selected(),
        _ => -1,
    }
}

#[test]
fn bundle_item_selected_toggles_the_menu_slot() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dirt = ItemStack::of(ItemId::from_name("minecraft:dirt").unwrap(), 5);
    let mut game = Game::new(None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(9, bundle(&[stone(3), dirt]));
    game.take();
    let select = |index: i32| {
        play::Serverbound::BundleItemSelected(play::BundleItemSelected {
            slot_id: VarInt(9),
            selected_item_index: VarInt(index),
        })
    };
    // The selection is kept on the slot's stack and nothing is sent back.
    game.packet(select(1));
    assert!(game.take().is_empty());
    assert_eq!(bundle_selection(&game.inv().stack(9).unwrap()), 1);
    // The same index toggles it off; -1 always deselects.
    game.packet(select(1));
    assert_eq!(bundle_selection(&game.inv().stack(9).unwrap()), -1);
    game.packet(select(0));
    assert_eq!(bundle_selection(&game.inv().stack(9).unwrap()), 0);
    game.packet(select(-1));
    assert_eq!(bundle_selection(&game.inv().stack(9).unwrap()), -1);
    // An out-of-bounds index or slot changes nothing.
    game.packet(select(4));
    assert_eq!(bundle_selection(&game.inv().stack(9).unwrap()), -1);
    game.packet(play::Serverbound::BundleItemSelected(
        play::BundleItemSelected {
            slot_id: VarInt(200),
            selected_item_index: VarInt(0),
        },
    ));
    assert_eq!(bundle_selection(&game.inv().stack(9).unwrap()), -1);
}

/// A creative pick with the copy-data modifier keeps the block entity's data: a written
/// sign picked this way carries its text, a plain pick does not.
#[test]
fn pick_block_with_data_copies_the_block_entity() {
    use plank_items::ComponentValue;
    use plank_items::components::ComponentType;
    use plank_world::{BlockEntity, LocalPos};

    let mut game = Game::new(None);
    for _ in 0..3 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    let pos = BlockPos::new(3, -60, 0);
    let sign_state = plank_data::blocks::default_state("minecraft:oak_sign").unwrap();
    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .unwrap()
        .id_of("minecraft:sign")
        .unwrap();
    {
        let chunk = game
            .state
            .world
            .chunks
            .get_mut(pos.chunk())
            .expect("loaded");
        chunk.set_block(3, -60, 0, sign_state);
        let mut entity = BlockEntity::new_at(kind, 3, -60, 0).unwrap();
        let mut front = Compound::new();
        front.insert("has_glowing_text", Tag::Byte(0));
        front.insert("color", Tag::String("black".into()));
        front.insert(
            "messages",
            Tag::List(vec![
                Tag::String("hello".into()),
                Tag::String(String::new()),
                Tag::String(String::new()),
                Tag::String(String::new()),
            ]),
        );
        entity.nbt.insert("front_text", Tag::Compound(front));
        chunk
            .block_entities_mut()
            .insert(LocalPos::from_block(3, -60, 0), entity);
    }
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    let pick = |include_data| {
        play::Serverbound::PickItemFromBlock(PickItemFromBlock { pos, include_data })
    };
    // Without the modifier: the plain clone item, no data.
    game.take();
    game.packet(pick(false));
    assert_eq!(
        game.inv().stack(0).unwrap(),
        ItemStack::of(ItemId::from_name("minecraft:oak_sign").unwrap(), 1)
    );
    assert!(
        game.inv()
            .stack(0)
            .unwrap()
            .get(ComponentType::BLOCK_ENTITY_DATA)
            .is_none()
    );
    // With it: the block entity's saved data on the stack.
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, ItemStack::EMPTY);
    game.packet(pick(true));
    let stack = game.inv().stack(0).unwrap();
    let Some(ComponentValue::BlockEntityData(data)) = stack.get(ComponentType::BLOCK_ENTITY_DATA)
    else {
        panic!("the picked sign carries block_entity_data");
    };
    let front = data.tag.compound("front_text").expect("front_text");
    assert_eq!(
        front.get("messages"),
        Some(&Tag::List(vec![
            Tag::String("hello".into()),
            Tag::String(String::new()),
            Tag::String(String::new()),
            Tag::String(String::new()),
        ]))
    );
}

#[test]
fn pick_block_selects_or_adds_the_clone_item() {
    let mut game = Game::new(None);
    // Load the chunks around the spawn.
    for _ in 0..3 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    let wall_torch = plank_data::blocks::default_state("minecraft:wall_torch").unwrap();
    let pos = BlockPos::new(2, -60, 0);
    {
        let chunk = game
            .state
            .world
            .chunks
            .get_mut(pos.chunk())
            .expect("loaded");
        chunk.set_block(2, -60, 0, wall_torch);
    }
    let pick = play::Serverbound::PickItemFromBlock(PickItemFromBlock {
        pos,
        include_data: false,
    });
    // Survival without the item: nothing but the held slot.
    game.take();
    game.packet(pick.clone());
    assert!(game.inv().stack(0).unwrap().is_empty());
    let ids: Vec<i32> = game.take().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![cb::SET_HELD_SLOT]);
    // Creative: a torch (the clone item of a wall torch) in the first empty hotbar slot.
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(pick);
    let torch = ItemStack::of(ItemId::from_name("minecraft:torch").unwrap(), 1);
    assert_eq!(game.inv().stack(0).unwrap(), torch);
    let packets = game.take();
    assert_eq!(packets[0].0, cb::SET_HELD_SLOT);
    let slots = slots_of(&packets);
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].slot, 36);
}

/// `AbstractBannerBlock.getCloneItemStack` reads the banner's block entity even when the
/// client asks for no block data: the picked item keeps the banner's patterns (and name).
#[test]
fn pick_block_keeps_banner_patterns() {
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;
    use plank_items::components::deep::BannerLayer;
    use plank_items::components::scalar::DyeColor;
    use plank_items::ops::NbtOps;
    use plank_items::registry::{BannerPatterns, Holder, Ref};
    use plank_items::{ComponentType, ComponentValue};

    let mut game = Game::new(None);
    for _ in 0..3 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    let pos = BlockPos::new(2, -60, 0);
    let banner = plank_data::blocks::default_state("minecraft:white_banner").unwrap();
    assert!(
        game.state
            .level_blocks()
            .set_block_default(pos, banner, UpdateFlags::ALL)
    );
    let pattern =
        plank_items::registry::id_of("minecraft:banner_pattern", "minecraft:stripe_top").unwrap();
    let layer = BannerLayer {
        pattern: Holder::Reference(Ref::<BannerPatterns>::from_id(pattern).unwrap()),
        color: DyeColor::Red,
    };
    let patterns = ComponentValue::BannerPatterns(Arc::new(vec![layer.clone()]))
        .encode(ComponentType::BANNER_PATTERNS, &NbtOps)
        .unwrap();
    game.state
        .level_blocks()
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert("patterns", patterns);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(play::Serverbound::PickItemFromBlock(PickItemFromBlock {
        pos,
        include_data: false,
    }));
    let mut expected = ItemStack::of(ItemId::from_name("minecraft:white_banner").unwrap(), 1);
    expected.set(
        ComponentType::BANNER_PATTERNS,
        ComponentValue::BannerPatterns(Arc::new(vec![layer])),
    );
    assert_eq!(game.inv().stack(0).unwrap(), expected);
}

/// A resource pack's inline equip sound is sent with its fixed range when a click equips it:
/// `deliver_now` used to send registry references only, and the range was the volume's 16
/// blocks.
#[test]
fn an_inline_equip_sound_is_sent_with_its_fixed_range() {
    use plank_items::components::equippable::{EquipmentSlot as EquipSlot, Equippable};
    use plank_items::components::records::SoundEventDirect;
    use plank_items::registry::Holder;
    use plank_protocol::packets::play::block::SoundEventRef;

    let stored = StoredPlayer {
        inventory: vec![entry(9, "minecraft:diamond_boots", 1)],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    game.take();
    let mut boots = ItemStack::of(ItemId::from_name("minecraft:diamond_boots").unwrap(), 1);
    boots.set(
        ComponentType::EQUIPPABLE,
        ComponentValue::Equippable(Arc::new(Equippable {
            slot: EquipSlot::Feet,
            equip_sound: Some(Holder::Direct(Box::new(SoundEventDirect {
                sound_id: plank_types::Identifier::parse("plank:custom.equip").unwrap(),
                range: Some(4.0),
            }))),
            asset_id: None,
            camera_overlay: None,
            allowed_entities: None,
            dispensable: true,
            swappable: true,
            damage_on_hurt: true,
            equip_on_interact: false,
            can_be_sheared: false,
            shearing_sound: None,
        })),
    );
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set(9, plank_items::ItemSlot::from_stack(boots.clone()));
    // Pick the boots up, then put them in the feet slot.
    game.packet(click(9, 4, &[(9, ItemStack::EMPTY)], &boots));
    game.packet(click(8, 4, &[(8, boots.clone())], &ItemStack::EMPTY));
    let sounds: Vec<play::Sound> = game
        .take()
        .into_iter()
        .filter(|(id, _)| *id == cb::SOUND)
        .map(|(_, body)| play::Sound::decode(&mut &body[..]).unwrap())
        .collect();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(
        sounds[0].sound,
        SoundEventRef::Direct {
            location: plank_types::Identifier::parse("plank:custom.equip").unwrap(),
            fixed_range: Some(4.0),
        }
    );
}

/// `ServerPlayer.drop` from a menu: a click outside the window and `THROW` count the item's
/// `dropped` statistic and `drop`; a stack that is not thrown from the hand counts neither.
#[test]
fn menu_throws_count_the_drop_statistics() {
    use plank_game::stat::{StatKey, StatKind, custom};

    let stored = StoredPlayer {
        inventory: vec![
            entry(9, "minecraft:stone", 5),
            entry(10, "minecraft:stone", 7),
        ],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    game.take();
    let counts = |game: &Game| {
        let stats = game.state.players[&ALEX].stats();
        (
            stats.get(&StatKey::new(StatKind::Dropped, "minecraft:stone")),
            stats.get(&StatKey::custom(custom::DROP)),
        )
    };
    let input = |slot: i16, button: i8, input: ClickType| {
        play::Serverbound::ContainerClick(ContainerClick {
            container_id: VarInt(0),
            state_id: VarInt(4),
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        })
    };
    // Pick up 5, throw one with a right click outside, then the other four.
    game.packet(input(9, 0, ClickType::Pickup));
    assert_eq!(counts(&game), (0, 0));
    game.packet(input(-999, 1, ClickType::Pickup));
    assert_eq!(counts(&game), (1, 1));
    game.packet(input(-999, 0, ClickType::Pickup));
    assert_eq!(counts(&game), (5, 2));
    // `Q` over a slot, then control-`Q`.
    game.packet(input(10, 0, ClickType::Throw));
    assert_eq!(counts(&game), (6, 3));
    game.packet(input(10, 1, ClickType::Throw));
    assert_eq!(counts(&game), (12, 4));
    // A stack the game drops for the player (`drop(stack, false)`) counts nothing.
    game.state.drop_from_player(ALEX, stone(2), false);
    assert_eq!(counts(&game), (12, 4));
}

/// A game with the chunks around the spawn loaded.
fn loaded_game(mode: GameMode) -> Game {
    let mut game = Game::new(None);
    for _ in 0..3 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(mode);
    game.take();
    game
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn set_hand(game: &mut Game, stack: ItemStack) {
    let player = game.state.players.get_mut(&ALEX).unwrap();
    assert!(player.inventory_mut().items.set_main_hand(stack));
}

/// Summons `kind` `ahead` blocks south of the player.
fn summon(game: &mut Game, kind: &str, ahead: f64, nbt: Option<&Compound>) -> i32 {
    let feet = game.state.players[&ALEX].pos();
    let at = plank_types::Vec3::new(feet.x, feet.y, feet.z + ahead);
    game.state
        .summon_entity(kind, at, nbt)
        .unwrap_or_else(|error| panic!("{kind}: {error:?}"))
}

fn pick_entity(game: &mut Game, id: i32, include_data: bool) {
    game.packet(play::Serverbound::PickItemFromEntity(
        play::PickItemFromEntity {
            entity_id: VarInt(id),
            include_data,
        },
    ));
}

fn selected(game: &Game) -> ItemStack {
    game.inv()
        .stack(usize::from(game.inv().selected()))
        .unwrap()
}

/// Summons `kind` next to the player and returns what a creative pick of it puts in the
/// empty hand; the entity is removed again.
fn picked(game: &mut Game, kind: &str, nbt: Option<&Compound>) -> ItemStack {
    for slot in 0..36 {
        game.state
            .players
            .get_mut(&ALEX)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(slot, ItemStack::EMPTY);
    }
    let id = summon(game, kind, 2.0, nbt);
    pick_entity(game, id, false);
    let stack = selected(game);
    game.state
        .block_changes
        .context
        .entities
        .remove(id, plank_game::entity::RemovalReason::Discarded);
    stack
}

/// `Entity.getPickResult` per kind of entity.
#[test]
fn pick_entity_gives_each_kind_its_item() {
    let mut game = loaded_game(GameMode::Creative);
    let color = |color: &str| {
        let mut c = Compound::new();
        c.insert("color", Tag::String(color.into()));
        c
    };
    let red = color("red");
    let table: &[(&str, Option<&Compound>, &str)] = &[
        ("minecraft:zombie", None, "minecraft:zombie_spawn_egg"),
        ("minecraft:cow", None, "minecraft:cow_spawn_egg"),
        ("minecraft:wither", None, "minecraft:wither_spawn_egg"),
        ("minecraft:oak_boat", None, "minecraft:oak_boat"),
        (
            "minecraft:bamboo_chest_raft",
            None,
            "minecraft:bamboo_chest_raft",
        ),
        ("minecraft:minecart", None, "minecraft:minecart"),
        ("minecraft:chest_minecart", None, "minecraft:chest_minecart"),
        (
            "minecraft:furnace_minecart",
            None,
            "minecraft:furnace_minecart",
        ),
        ("minecraft:tnt_minecart", None, "minecraft:tnt_minecart"),
        (
            "minecraft:hopper_minecart",
            None,
            "minecraft:hopper_minecart",
        ),
        (
            "minecraft:command_block_minecart",
            None,
            "minecraft:command_block_minecart",
        ),
        ("minecraft:spawner_minecart", None, "minecraft:minecart"),
        ("minecraft:item_frame", None, "minecraft:item_frame"),
        (
            "minecraft:glow_item_frame",
            None,
            "minecraft:glow_item_frame",
        ),
        ("minecraft:painting", None, "minecraft:painting"),
        ("minecraft:armor_stand", None, "minecraft:armor_stand"),
        ("minecraft:end_crystal", None, "minecraft:end_crystal"),
        ("minecraft:leash_knot", None, "minecraft:lead"),
        ("minecraft:cushion", None, "minecraft:white_cushion"),
        ("minecraft:cushion", Some(&red), "minecraft:red_cushion"),
    ];
    for (kind, nbt, expected) in table {
        assert_eq!(picked(&mut game, kind, *nbt), item(expected), "{kind}");
    }
    for kind in [
        "minecraft:tnt",
        "minecraft:arrow",
        "minecraft:experience_orb",
    ] {
        assert_eq!(picked(&mut game, kind, None), ItemStack::EMPTY, "{kind}");
    }
}

/// A frame gives a copy of its framed item with its components, or itself named like the
/// frame when empty.
#[test]
fn pick_entity_copies_a_framed_item_or_names_the_frame() {
    let mut game = loaded_game(GameMode::Creative);
    let mut framed = item("minecraft:diamond_sword");
    let name = ComponentValue::decode(
        ComponentType::CUSTOM_NAME,
        &plank_items::ops::NbtOps,
        &Tag::String("Edge".into()),
    )
    .unwrap();
    framed.set(ComponentType::CUSTOM_NAME, name.clone());
    let mut full = Compound::new();
    full.insert("Item", framed.to_nbt().unwrap());
    assert_eq!(
        picked(&mut game, "minecraft:item_frame", Some(&full)),
        framed
    );
    let mut empty = Compound::new();
    empty.insert("CustomName", Tag::String("Edge".into()));
    let mut named = item("minecraft:item_frame");
    named.set(ComponentType::CUSTOM_NAME, name);
    assert_eq!(
        picked(&mut game, "minecraft:item_frame", Some(&empty)),
        named
    );
}

/// The dragon's child hitboxes pick as the dragon.
#[test]
fn pick_entity_on_a_dragon_part_gives_the_dragon_egg() {
    let mut game = loaded_game(GameMode::Creative);
    let dragon = summon(&mut game, "minecraft:ender_dragon", 3.0, None);
    game.state.tick(Instant::now());
    let part = game.state.block_changes.context.entities.part_ids(dragon)[0];
    pick_entity(&mut game, part, false);
    assert_eq!(selected(&game), item("minecraft:ender_dragon_spawn_egg"));
}

/// Survival only selects an item already held; an entity out of reach is ignored.
#[test]
fn pick_entity_selects_in_survival_and_needs_reach() {
    let mut game = loaded_game(GameMode::Survival);
    let near = summon(&mut game, "minecraft:zombie", 2.0, None);
    pick_entity(&mut game, near, false);
    assert_eq!(selected(&game), ItemStack::EMPTY);
    let player = game.state.players.get_mut(&ALEX).unwrap();
    player
        .inventory_mut()
        .items
        .set_stack(3, item("minecraft:zombie_spawn_egg"));
    pick_entity(&mut game, near, false);
    assert_eq!(game.inv().selected(), 3);
    assert!(game.take().iter().any(|(id, _)| *id == cb::SET_HELD_SLOT));

    let far = summon(&mut game, "minecraft:cow", 9.0, None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    set_hand(&mut game, ItemStack::EMPTY);
    pick_entity(&mut game, far, false);
    assert_eq!(selected(&game), ItemStack::EMPTY);
}

/// A mannequin record as a chunk load leaves it (`/summon` refuses mannequins), beside
/// the player.
fn stored_mannequin(game: &mut Game) -> i32 {
    let feet = game.state.players[&ALEX].pos();
    let kind = plank_data::entities::entity_type_id("minecraft:mannequin").unwrap();
    let id = 999_001;
    let base = plank_game::entity::EntityBase::new(
        id,
        0x1234,
        i32::from(kind),
        plank_types::Vec3::new(feet.x, feet.y, feet.z + 2.0),
        0.6,
        1.8,
    );
    let raw = Compound::new().with("id", "minecraft:mannequin");
    game.state
        .block_changes
        .context
        .entities
        .add(plank_game::entity::Entity {
            base,
            kind: plank_game::entity::EntityKind::Static(
                plank_game::entity::static_entity::StaticEntity { raw },
            ),
        });
    game.state.tick(Instant::now());
    pump(&mut game.state, &game.storage, &game.channel);
    id
}

/// Ctrl pick on a player or mannequin prints their profile for a game master, and only for
/// one.
#[test]
fn pick_entity_with_data_prints_a_profile_for_game_masters() {
    let mut game = loaded_game(GameMode::Creative);
    let other = Recorder::default();
    game.state.handle(
        Inbound::Join(JoinRequest {
            connection: 2,
            profile: GameProfile::offline("Steve"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(other),
        }),
        Instant::now(),
    );
    pump(&mut game.state, &game.storage, &game.channel);
    let steve = game.state.players[&2].entity_id();
    let mannequin = stored_mannequin(&mut game);
    game.take();
    let profile_messages = |game: &Game| {
        game.take()
            .iter()
            .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
            .filter(|(_, body)| {
                String::from_utf8_lossy(body).contains("commands.fetchprofile.entity.success")
            })
            .count()
    };
    pick_entity(&mut game, steve, true);
    assert_eq!(profile_messages(&game), 0, "not an operator");
    assert!(
        game.state
            .admin
            .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")))
    );
    game.take();
    pick_entity(&mut game, steve, false);
    assert_eq!(profile_messages(&game), 0, "without the modifier");
    pick_entity(&mut game, steve, true);
    assert_eq!(profile_messages(&game), 1);
    pick_entity(&mut game, mannequin, true);
    assert_eq!(profile_messages(&game), 1);
    assert_eq!(selected(&game), ItemStack::EMPTY, "neither gives an item");
}

/// Picking a light block keeps its level on the item.
#[test]
fn pick_block_keeps_a_light_blocks_level() {
    let mut game = loaded_game(GameMode::Creative);
    let pos = BlockPos::new(2, -60, 0);
    let light = plank_data::blocks::block("minecraft:light")
        .unwrap()
        .state_with(&[("level", "7")])
        .unwrap();
    game.state
        .world
        .chunks
        .get_mut(pos.chunk())
        .expect("loaded")
        .set_block(2, -60, 0, light);
    let pick = play::Serverbound::PickItemFromBlock(PickItemFromBlock {
        pos,
        include_data: false,
    });
    game.packet(pick.clone());
    let stack = selected(&game);
    assert_eq!(stack.item().name(), "minecraft:light");
    let Some(ComponentValue::BlockState(state)) = stack.get(ComponentType::BLOCK_STATE) else {
        panic!("the light carries its level: {stack:?}");
    };
    assert_eq!(state.properties.get("level").map(String::as_str), Some("7"));
    // The same stack already held is selected, not added twice.
    set_hand(&mut game, ItemStack::EMPTY);
    let player = game.state.players.get_mut(&ALEX).unwrap();
    player.inventory_mut().items.set_stack(4, stack.clone());
    player.inventory_mut().items.set_selected(0);
    game.packet(pick);
    assert_eq!(game.inv().selected(), 4);
}

// ----- stacks that are too large for a frame -----

/// A stack of `name` whose custom data takes about `kib` KiB on the wire.
fn large(name: &str, kib: usize) -> ItemStack {
    let pieces: Vec<Tag> = (0..kib / 32)
        .map(|_| Tag::String("x".repeat(32 * 1024)))
        .collect();
    let stored = Compound::new().with("id", name).with("count", 1).with(
        "components",
        Compound::new().with(
            "minecraft:custom_data",
            Compound::new().with("pages", Tag::List(pieces)),
        ),
    );
    ItemStack::from_nbt(&stored).unwrap()
}

fn set_slot(game: &mut Game, index: usize, stack: ItemStack) {
    let player = game.state.players.get_mut(&ALEX).unwrap();
    player.inventory_mut().items.set_stack(index, stack);
}

/// How many of `stack` there are: in the inventory, on the cursor and on the ground.
fn copies(game: &mut Game, stack: &ItemStack) -> i32 {
    game.state.tick(Instant::now());
    pump(&mut game.state, &game.storage, &game.channel);
    let inventory = game.state.players[&ALEX].inventory();
    let slots: i32 = (0..36)
        .filter_map(|index| inventory.items.stack(index))
        .filter(|held| held.item() == stack.item())
        .map(|held| held.count())
        .sum();
    let carried = &inventory.menus.inventory.core.carried;
    let carried = if carried.item() == stack.item() {
        carried.count()
    } else {
        0
    };
    let dropped: i32 = game
        .state
        .item_snapshot()
        .iter()
        .filter(|(held, _, _)| held.item() == stack.item())
        .map(|(held, _, _)| held.count())
        .sum();
    slots + carried + dropped
}

#[test]
fn content_too_large_for_a_frame_goes_slot_by_slot() {
    crate::install_protocol_hooks();
    let mut game = Game::new(None);
    for index in 9..36 {
        set_slot(&mut game, index, large("minecraft:shulker_box", 128));
    }
    game.take();
    // A click with a stale state id resends the whole menu.
    game.packet(click(10, 1, &[], &ItemStack::EMPTY));
    let packets = game.take();
    assert!(
        packets
            .iter()
            .all(|(id, _)| *id != cb::CONTAINER_SET_CONTENT)
    );
    let slots = slots_of(&packets);
    let first: Vec<i16> = slots.iter().take(46).map(|slot| slot.slot).collect();
    assert_eq!(first, (0..46).collect::<Vec<i16>>());
    let state_id = slots[0].state_id;
    assert!(slots.iter().take(46).all(|slot| slot.state_id == state_id));
}

/// A client that was never shown a stack still moves it, throws it and closes the menu
/// around it: the server's one copy stays one.
#[test]
fn a_stack_the_client_cannot_be_shown_is_neither_lost_nor_doubled() {
    let huge = {
        plank_mojang::testing::install_registries().expect("official server jar");
        large("minecraft:shulker_box", 3 * 1024)
    };
    let mut game = Game::new(None);
    game.take();
    set_slot(&mut game, 9, huge.clone());
    assert_eq!(copies(&mut game, &huge), 1);
    // The client takes the slot for empty: its clicks predict nothing.
    for slot in [9, 9, 9, 10, 10, 11] {
        game.packet(click(slot, 1, &[], &ItemStack::EMPTY));
        assert_eq!(copies(&mut game, &huge), 1, "click on {slot}");
    }
    // Closing the inventory gives back what the cursor holds.
    game.packet(play::Serverbound::ContainerClose(
        play::ServerboundContainerClose {
            container_id: VarInt(0),
        },
    ));
    assert_eq!(copies(&mut game, &huge), 1, "close");
}

/// `stack` with its container emptied, as others see it.
fn emptied(stack: &ItemStack) -> ItemStack {
    let mut seen = stack.clone();
    seen.set(
        ComponentType::CONTAINER,
        ComponentValue::Container(Arc::new(
            plank_items::components::container::ContainerContents { items: Vec::new() },
        )),
    );
    seen
}

/// The ids of what goes out to a 26.3 client are 26.3's: in the player's own inventory with
/// all the stack holds, and in what others see, whose stand-ins (the paper of a bundle, the
/// projectile of a crossbow) are items of their own.
#[test]
fn a_26_3_client_gets_its_own_ids_in_whole_stacks_and_in_seen_ones() {
    use plank_items::components::container::BundleContents;
    use plank_protocol::version::VersionAdapter;

    crate::install_protocol_hooks();
    plank_mojang::testing::install_registries().expect("official server jar");
    let adapter = VersionAdapter::explicit(
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    );
    let translated = |packet: Vec<u8>| {
        let sent = adapter
            .clientbound(plank_protocol::State::Play, &packet)
            .unwrap();
        plank_protocol::frame::split_packet_id(&sent)
            .unwrap()
            .1
            .to_vec()
    };

    let shulker = nested_shulker();
    let mut whole = Vec::new();
    VarInt(cb::SET_PLAYER_INVENTORY).encode(&mut whole).unwrap();
    play::SetPlayerInventory {
        slot: VarInt(0),
        stack: super::encode_stack(&shulker),
    }
    .encode(&mut whole)
    .unwrap();
    let body = translated(whole);
    let sent = plank_protocol::types::with_stack_decode_version(
        Some(plank_data::GameVersion::V26_3),
        || play::SetPlayerInventory::decode(&mut &body[..]).unwrap(),
    );
    assert_eq!(sent.stack.as_bytes(), stack_26_3(&shulker));

    let holding = |name: &str, component: ComponentType, value: ComponentValue| {
        let mut stack = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
        stack.set(component, value);
        stack
    };
    let template = |name: &str| ItemStackTemplate::of(ItemId::from_name(name).unwrap());
    let bundle = |held: &str, count: i32| {
        let mut held = template(held);
        held.count = count;
        holding(
            "minecraft:bundle",
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(BundleContents::new(vec![held]))),
        )
    };
    let crossbow = |held: &[&str]| {
        holding(
            "minecraft:crossbow",
            ComponentType::CHARGED_PROJECTILES,
            ComponentValue::ChargedProjectiles(Arc::new(
                held.iter().map(|name| template(name)).collect(),
            )),
        )
    };
    for (held, seen) in [
        (bundle("minecraft:stone", 32), bundle("minecraft:paper", 32)),
        (
            crossbow(&["minecraft:spectral_arrow", "minecraft:arrow"]),
            crossbow(&["minecraft:arrow"]),
        ),
        (
            crossbow(&["minecraft:arrow", "minecraft:firework_rocket"]),
            crossbow(&["minecraft:firework_rocket"]),
        ),
        (nested_shulker(), emptied(&nested_shulker())),
    ] {
        let mut data = Vec::new();
        VarInt(cb::SET_ENTITY_DATA).encode(&mut data).unwrap();
        play::SetEntityData {
            entity_id: VarInt(7),
            items: vec![play::EntityDataItem {
                index: 8,
                value: play::EntityDataValue::ItemStack(super::equipment::sanitized(&held)),
            }],
        }
        .encode(&mut data)
        .unwrap();
        let body = translated(data);
        let sent = plank_protocol::types::with_stack_decode_version(
            Some(plank_data::GameVersion::V26_3),
            || play::SetEntityData::decode(&mut &body[..]).unwrap(),
        );
        let play::EntityDataValue::ItemStack(stack) = &sent.items[0].value else {
            panic!("{sent:?}");
        };
        assert_eq!(stack.as_bytes(), stack_26_3(&seen), "{held:?}");
    }
}

/// A stack over the protocol's packet limit is left out of every packet that would carry it;
/// the other slots go.
#[test]
fn a_stack_over_the_packet_limit_is_left_out_of_every_packet() {
    let huge = {
        plank_mojang::testing::install_registries().expect("official server jar");
        large("minecraft:shulker_box", 9 * 1024)
    };
    let mut game = Game::new(None);
    game.take();
    set_slot(&mut game, 9, huge.clone());
    set_slot(&mut game, 10, stone(1));
    // A click with a stale state id resends the whole menu.
    game.packet(click(20, 1, &[], &ItemStack::EMPTY));
    let packets = game.take();
    let largest = packets.iter().map(|(_, body)| body.len()).max().unwrap();
    assert!(largest <= MAX_UNCOMPRESSED_LEN, "{largest}");
    let slots: Vec<i16> = slots_of(&packets).iter().map(|slot| slot.slot).collect();
    assert!(slots.contains(&10) && !slots.contains(&9), "{slots:?}");
    let player = game.state.players.get_mut(&ALEX).unwrap();
    super::send_packets(
        player,
        vec![
            MenuPacket::SetSlot {
                container_id: 0,
                state_id: 1,
                slot: 9,
                stack: huge.clone(),
            },
            MenuPacket::SetCursor(huge.clone()),
            MenuPacket::SetPlayerInventory {
                slot: 9,
                stack: huge,
            },
        ],
    );
    assert_eq!(game.take().len(), 0);
}

/// The thirteenth of many very large boxes, taken as one the client was never shown: it is
/// picked up, put down, shift clicked and thrown by clicks that predict nothing, and stays
/// one.
#[test]
fn the_thirteenth_large_box_is_neither_lost_nor_doubled() {
    let (boxed, thirteenth) = {
        plank_mojang::testing::install_registries().expect("official server jar");
        (
            large("minecraft:shulker_box", 2100),
            large("minecraft:red_shulker_box", 2100),
        )
    };
    let mut game = Game::new(None);
    for index in 9..21 {
        set_slot(&mut game, index, boxed.clone());
    }
    set_slot(&mut game, 21, thirteenth.clone());
    game.take();
    // Pick up, put down, pick up again, put down elsewhere.
    for slot in [21, 21, 21, 30] {
        game.packet(click(slot, 1, &[], &ItemStack::EMPTY));
        game.take();
        assert_eq!(copies(&mut game, &thirteenth), 1);
        assert_eq!(copies(&mut game, &boxed), 12);
    }
    // Shift click it into the hotbar, then throw it from there.
    for (slot, button, input) in [(30, 0, ClickType::QuickMove), (36, 1, ClickType::Throw)] {
        let mut packet = click(slot, 1, &[], &ItemStack::EMPTY);
        let play::Serverbound::ContainerClick(sent) = &mut packet else {
            panic!("a container click");
        };
        sent.button = button;
        sent.input = input;
        game.packet(packet);
        game.take();
        assert_eq!(copies(&mut game, &thirteenth), 1);
        assert_eq!(copies(&mut game, &boxed), 12);
    }
    assert_eq!(game.inv().stack(30).unwrap(), ItemStack::EMPTY);
    assert_eq!(game.inv().stack(0).unwrap(), ItemStack::EMPTY);
}

/// What a sink that leaves large slot packets out holds for a reader that has stopped, and
/// the slots of the large ones it took.
#[derive(Debug, Default)]
struct Held {
    bytes: usize,
    large_slots: Vec<i16>,
}

/// The budget of the network's sink, for a reader that takes nothing until a test says so.
#[derive(Debug, Clone, Default)]
struct Budget(Arc<std::sync::Mutex<Held>>);

const BUDGET: usize = 64 * 1024 * 1024;

impl ClientSink for Budget {
    fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
        let Outbound::Packet(bytes) = message else {
            return Ok(());
        };
        if !self.has_room(bytes.len()) {
            return Ok(());
        }
        let mut held = self.0.lock().unwrap();
        held.bytes += bytes.len();
        let mut body: &[u8] = &bytes;
        if bytes.len() > MAX_FRAME_LEN
            && VarInt::decode(&mut body).unwrap().0 == cb::CONTAINER_SET_SLOT
        {
            VarInt::decode(&mut body).unwrap();
            VarInt::decode(&mut body).unwrap();
            held.large_slots
                .push(i16::from_be_bytes([body[0], body[1]]));
        }
        Ok(())
    }

    fn has_room(&self, packet_len: usize) -> bool {
        packet_len <= MAX_FRAME_LEN || self.0.lock().unwrap().bytes + packet_len <= BUDGET
    }
}

/// As many large boxes as given, each its own, in the inventory from slot `from`.
fn give_large(game: &mut Game, from: usize, count: usize, kib: usize) {
    for index in from..from + count {
        set_slot(game, index, large("minecraft:shulker_box", kib));
    }
}

/// A hundred stale clicks in one tick with a box of more than a frame in all 41 slots, to a
/// reader that has stopped: each box is built once at most beyond what is sent.
#[test]
fn resends_to_a_stopped_reader_do_not_build_what_will_not_be_sent() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let sink = Budget::default();
    let mut game = Game::with_sink(None, Box::new(sink.clone()));
    give_large(&mut game, 0, 41, 2100);
    let one = super::encode_stack(&large("minecraft:shulker_box", 2100))
        .as_bytes()
        .len();
    super::BUILT.set((0, 0));
    for click_number in 0..100 {
        // An empty crafting slot: nothing moves, the menu is resent.
        game.packet(click(1, -1, &[], &ItemStack::EMPTY));
        let (_, built) = super::BUILT.get();
        assert!(
            built <= 41 * one + BUDGET,
            "{built} bytes after {click_number} clicks"
        );
    }
    // A box that replaces one is built anew and shown once there is room.
    *sink.0.lock().unwrap() = Held::default();
    super::BUILT.set((0, 0));
    set_slot(&mut game, 9, large("minecraft:red_shulker_box", 2100));
    game.state.tick(Instant::now());
    pump(&mut game.state, &game.storage, &game.channel);
    assert_eq!(super::BUILT.get().0, 1);
    assert_eq!(sink.0.lock().unwrap().large_slots, vec![9]);
}

/// A box over the packet limit is tried once, however often the menu is resent.
#[test]
fn a_box_no_packet_can_carry_is_tried_once() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut game = Game::with_sink(None, Box::new(Budget::default()));
    give_large(&mut game, 9, 5, 9 * 1024);
    super::BUILT.set((0, 0));
    for click_number in 0..100 {
        game.packet(click(1, -1, &[], &ItemStack::EMPTY));
        let (tried, _) = super::BUILT.get();
        assert!(tried <= 5, "{tried} tries after {click_number} clicks");
    }
}

// ----- slots the client was not shown -----

/// A creative player whose packets go to `sink`, with the chunk around it loaded.
fn creative(sink: &Budget) -> Game {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut game = Game::with_sink(None, Box::new(sink.clone()));
    for _ in 0..3 {
        next_tick(&mut game);
    }
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game
}

fn next_tick(game: &mut Game) {
    game.state.tick(Instant::now());
    pump(&mut game.state, &game.storage, &game.channel);
}

/// A large box put in inventory slot 9 while the connection has no room, so the client is
/// not shown it.
fn hidden_box(game: &mut Game, sink: &Budget) -> ItemStack {
    let boxed = large("minecraft:shulker_box", 2100);
    sink.0.lock().unwrap().bytes = BUDGET;
    set_slot(game, 9, boxed.clone());
    next_tick(game);
    boxed
}

fn creative_empty(slot: i16) -> play::Serverbound {
    play::Serverbound::SetCreativeModeSlot(SetCreativeModeSlot {
        slot,
        stack: DelimitedStack::Empty,
    })
}

#[test]
fn a_creative_click_on_a_slot_not_shown_throws_what_was_there() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (click, left) in [
        (creative_stone(9, 1), stone(1)),
        (creative_empty(9), ItemStack::EMPTY),
    ] {
        let sink = Budget::default();
        let mut game = creative(&sink);
        let boxed = hidden_box(&mut game, &sink);
        game.packet(click);
        assert_eq!(game.inv().stack(9).unwrap(), left);
        assert_eq!(copies(&mut game, &boxed), 1);
        assert!(
            game.state
                .item_snapshot()
                .iter()
                .any(|(held, _, _)| *held == boxed),
            "the box is on the ground"
        );
    }
}

/// After its click the client knows the slot, for it filled it: the next click there replaces
/// what it put in and throws nothing.
#[test]
fn a_second_creative_click_throws_nothing() {
    for next in [creative_stone(9, 2), creative_empty(9)] {
        let sink = Budget::default();
        let mut game = creative(&sink);
        let boxed = hidden_box(&mut game, &sink);
        game.packet(creative_stone(9, 1));
        game.packet(next);
        let ground: Vec<ItemStack> = game
            .state
            .item_snapshot()
            .iter()
            .map(|(held, _, _)| held.clone())
            .collect();
        assert_eq!(ground, vec![boxed]);
    }
}

/// A slot the client was shown is replaced as ever: one that was sent at once, and one that
/// was left out first and sent later.
#[test]
fn a_creative_click_on_a_shown_slot_replaces_it() {
    for first_left_out in [false, true] {
        let sink = Budget::default();
        let mut game = creative(&sink);
        let boxed = if first_left_out {
            let boxed = hidden_box(&mut game, &sink);
            sink.0.lock().unwrap().bytes = 0;
            // A stale click: the menu is sent again, now with room.
            game.packet(click(1, -1, &[], &ItemStack::EMPTY));
            boxed
        } else {
            let boxed = large("minecraft:shulker_box", 2100);
            set_slot(&mut game, 9, boxed.clone());
            next_tick(&mut game);
            boxed
        };
        assert!(sink.0.lock().unwrap().large_slots.contains(&9));
        game.packet(creative_stone(9, 1));
        assert_eq!(game.inv().stack(9).unwrap(), stone(1));
        assert_eq!(copies(&mut game, &boxed), 0);
    }
}

#[derive(Clone, Default)]
struct Logs(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for Logs {
    type Writer = Logs;

    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

#[test]
fn what_is_not_shown_is_logged_once_with_the_first_slot() {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    with_subscriber(subscriber, || {
        let sink = Budget::default();
        let mut game = creative(&sink);
        sink.0.lock().unwrap().bytes = BUDGET;
        set_slot(&mut game, 9, large("minecraft:shulker_box", 2100));
        set_slot(&mut game, 10, large("minecraft:shulker_box", 2100));
        next_tick(&mut game);
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("not shown"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    for part in [
        "Alex",
        "container 0 slot 9",
        "shulker_box",
        "very large contents",
    ] {
        assert!(lines[0].contains(part), "{part}: {}", lines[0]);
    }
}

/// A creative player with an empty bar sends one stick with the component `ty` holding `snbt`
/// for the first slot, written by a client that checks nothing. Whether the player was thrown
/// out, and what the slot holds then.
fn creative_component(ty: ComponentType, snbt: &str) -> (bool, ItemStack) {
    use plank_items::ops::NbtOps;
    let tag = plank_nbt::snbt::parse(snbt).unwrap();
    let value = ComponentValue::decode(ty, &NbtOps, &tag)
        .unwrap_or_else(|e| panic!("{} {snbt}: {e}", ty.name()));
    let mut bytes = Vec::new();
    value
        .write_wire(ty, &mut plank_items::wire::Writer::new(&mut bytes))
        .unwrap();
    let mut game = Game::new(None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(play::Serverbound::SetCreativeModeSlot(
        SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: i32::from(ItemId::from_name("minecraft:stick").unwrap().raw()),
                count: 1,
                added: vec![DelimitedComponent {
                    component_type: i32::from(ty.raw()),
                    value: Bytes::from(bytes),
                }],
                removed: Vec::new(),
            }),
        },
    ));
    let slot = game.inv().stack(0).unwrap().clone();
    let thrown_out = game.state.players[&ALEX].is_disconnected();
    if !thrown_out && slot.is_empty() {
        // The client shows the stack it sent: it is told what the slot holds.
        assert!(
            game.take()
                .iter()
                .any(|(id, _)| *id == cb::CONTAINER_SET_CONTENT),
            "{} {snbt}",
            ty.name()
        );
    }
    (thrown_out, slot)
}

fn in_both_versions(test: impl Fn()) {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, &test);
    }
}

/// The creative packet runs the official codecs: what they cannot read closes the connection of
/// the sender, at every depth of the stack.
#[test]
fn a_creative_stack_the_official_codecs_refuse_is_refused() {
    use ComponentType as T;
    let bad_text = "{selector:\"@@\"}";
    let bad_item = format!(
        "{{id:\"minecraft:stone\",count:1,components:{{\"minecraft:custom_name\":{bad_text}}}}}"
    );
    let cases = [
        (T::CUSTOM_NAME, bad_text.to_owned()),
        (T::CUSTOM_NAME, "{nbt:\"a[\",storage:\"x:y\"}".to_owned()),
        (T::CUSTOM_NAME, "{nbt:\"a\",entity:\"@@\"}".to_owned()),
        (T::CUSTOM_NAME, "{nbt:\"a\",block:\"here\"}".to_owned()),
        (
            T::CUSTOM_NAME,
            "{nbt:\"a\",storage:\"x:y\",interpret:1b,plain:1b}".to_owned(),
        ),
        (T::CUSTOM_NAME, format!("{{text:\"a\",extra:[{bad_text}]}}")),
        (
            T::CUSTOM_NAME,
            format!("{{translate:\"a\",with:[{bad_text}]}}"),
        ),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",click_event:{action:\"open_url\",url:\"ftp://a.b\"}}".to_owned(),
        ),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",click_event:{action:\"open_url\",url:\"https://a b\"}}".to_owned(),
        ),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",click_event:{action:\"run_command\",command:\"/a \u{A7}b\"}}".to_owned(),
        ),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",hover_event:{action:\"show_item\",id:\"minecraft:stone\",\
             components:{\"minecraft:repairable\":{items:\"#x:none\"}}}}"
                .to_owned(),
        ),
        (T::ITEM_NAME, bad_text.to_owned()),
        (T::LORE, format!("[{bad_text}]")),
        (
            T::WRITTEN_BOOK_CONTENT,
            format!("{{title:\"a\",author:\"b\",pages:[{bad_text}]}}"),
        ),
        (
            T::SIGN_TEXT_FRONT,
            format!("{{messages:[{bad_text},\"\",\"\",\"\"]}}"),
        ),
        (T::REPAIRABLE, "{items:\"#x:none\"}".to_owned()),
        (T::DAMAGE_RESISTANT, "{types:\"#x:none\"}".to_owned()),
        (T::CONTAINER, format!("[{{slot:0,item:{bad_item}}}]")),
        (T::BUNDLE_CONTENTS, format!("[{bad_item}]")),
        (T::LOCK, "5".to_owned()),
        (T::LOCK, "{items:\"#x:none\"}".to_owned()),
        (T::LOCK, "{count:\"many\"}".to_owned()),
    ];
    in_both_versions(|| {
        for (ty, snbt) in &cases {
            let (thrown_out, slot) = creative_component(*ty, snbt);
            assert!(thrown_out, "{} {snbt}", ty.name());
            assert!(slot.is_empty(), "{} {snbt}", ty.name());
        }
    });
}

/// A selector may only name a type of entity that the running version has.
#[test]
fn a_creative_selector_of_a_newer_entity_type_is_refused() {
    let snbt = "{selector:\"@e[type=frostbite]\"}";
    for (version, refused) in [
        (plank_data::GameVersion::V26_3, true),
        (plank_data::GameVersion::V26_4, false),
    ] {
        plank_data::game_data::with_version(version, || {
            let (thrown_out, slot) = creative_component(ComponentType::CUSTOM_NAME, snbt);
            assert_eq!(
                (thrown_out, slot.is_empty()),
                (refused, refused),
                "{version:?}"
            );
        });
    }
}

/// Ordinary items with rich texts, tags and locks are taken as they are.
#[test]
fn a_creative_stack_the_official_codecs_read_is_taken_as_it_is() {
    use ComponentType as T;
    let cases = [
        (T::CUSTOM_NAME, "\"plain\""),
        (T::CUSTOM_NAME, "{selector:\"@a[distance=..5]\"}"),
        (T::CUSTOM_NAME, "{selector:\"Alex\"}"),
        (
            T::CUSTOM_NAME,
            "{nbt:\"Items[0].id\",block:\"~ ~1 ~\",interpret:1b}",
        ),
        (T::CUSTOM_NAME, "{nbt:\"a.b\",entity:\"@s\"}"),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",click_event:{action:\"open_url\",\
             url:\"https://example.com:8080/a/b%20c?d=e&f[0]=g#h\"}}",
        ),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",click_event:{action:\"run_command\",command:\"/say hi, \u{E9}\"}}",
        ),
        (
            T::CUSTOM_NAME,
            "{text:\"a\",click_event:{action:\"show_dialog\",dialog:\"minecraft:server_links\"}}",
        ),
        (
            T::WRITTEN_BOOK_CONTENT,
            "{title:\"a\",author:\"b\",pages:[\"one\",{translate:\"two\",with:[\"c\"]}]}",
        ),
        (
            T::SIGN_TEXT_FRONT,
            "{messages:[\"a\",{text:\"b\",color:\"red\"},\"\",\"\"]}",
        ),
        (T::REPAIRABLE, "{items:\"#minecraft:planks\"}"),
        (T::DAMAGE_RESISTANT, "{types:\"#minecraft:is_fire\"}"),
        (
            T::CONTAINER,
            "[{slot:0,item:{id:\"minecraft:stone\",count:1,\
             components:{\"minecraft:custom_name\":{selector:\"@p\"}}}}]",
        ),
        (
            T::LOCK,
            "{items:\"#minecraft:planks\",count:{min:1},\
             components:{\"minecraft:custom_name\":\"key\"}}",
        ),
    ];
    in_both_versions(|| {
        for (ty, snbt) in cases {
            let (thrown_out, slot) = creative_component(ty, snbt);
            assert!(!thrown_out, "{} {snbt}", ty.name());
            let tag = plank_nbt::snbt::parse(snbt).unwrap();
            let sent = ComponentValue::decode(ty, &plank_items::ops::NbtOps, &tag).unwrap();
            assert_eq!(slot.get(ty), Some(&sent), "{} {snbt}", ty.name());
        }
    });
}

/// What the official server reads and Plank does not is left out, without closing the
/// connection.
#[test]
fn a_creative_stack_plank_cannot_read_leaves_the_slot_as_it_was() {
    use ComponentType as T;
    in_both_versions(|| {
        for (ty, snbt) in [
            (
                T::CUSTOM_NAME,
                "{text:\"a\",hover_event:{action:\"show_item\",id:\"minecraft:stone\",\
                 components:{\"minecraft:can_break\":{predicates:{\"minecraft:damage\":{}}}}}}",
            ),
            (
                T::LOCK,
                "{predicates:{\"minecraft:enchantments\":[{levels:1}]}}",
            ),
            (
                T::CUSTOM_NAME,
                "{text:\"a\",click_event:{action:\"show_dialog\",\
                 dialog:{type:\"minecraft:notice\",title:\"b\"}}}",
            ),
        ] {
            let (thrown_out, slot) = creative_component(ty, snbt);
            assert!(!thrown_out, "{} {snbt}", ty.name());
            assert!(slot.is_empty(), "{} {snbt}", ty.name());
        }
    });
}

/// Entity and block entity data are plain data for the packet; the names and stacks in them
/// that cannot be read are left out, as the official server does when the item is used.
#[test]
fn unreadable_names_and_stacks_are_left_out_of_an_items_data() {
    use ComponentType as T;
    let good = "{Slot:1b,id:\"minecraft:dirt\",count:2}";
    let bad = "{Slot:0b,id:\"minecraft:stone\",count:1,\
               components:{\"minecraft:lore\":[{selector:\"@@\"}]}}";
    in_both_versions(|| {
        for name in ["5", "{selector:\"@@\"}"] {
            let chest = format!(
                "{{id:\"minecraft:chest\",CustomName:{name},lock:{{items:\"#x:none\"}},Items:[{bad},{good}]}}"
            );
            let (thrown_out, slot) = creative_component(T::BLOCK_ENTITY_DATA, &chest);
            assert!(!thrown_out);
            let Some(ComponentValue::BlockEntityData(data)) = slot.get(T::BLOCK_ENTITY_DATA) else {
                panic!("the stack has its data: {slot:?}");
            };
            let left = plank_nbt::snbt::parse(&format!("{{Items:[{good}]}}")).unwrap();
            assert_eq!(Tag::Compound(data.tag.clone()), left, "{name}");

            let pig = format!(
                "{{id:\"minecraft:pig\",CustomName:{name},Age:5,\
                 equipment:{{head:{bad},feet:{{id:\"minecraft:dirt\",count:1}}}}}}"
            );
            let (thrown_out, slot) = creative_component(T::ENTITY_DATA, &pig);
            assert!(!thrown_out);
            let Some(ComponentValue::EntityData(data)) = slot.get(T::ENTITY_DATA) else {
                panic!("the stack has its data: {slot:?}");
            };
            let left =
                plank_nbt::snbt::parse("{Age:5,equipment:{feet:{id:\"minecraft:dirt\",count:1}}}")
                    .unwrap();
            assert_eq!(Tag::Compound(data.tag.clone()), left, "{name}");
        }
        // A name that reads as one kind of text and could be taken for another is written as
        // it was read.
        let (_, slot) = creative_component(
            T::BLOCK_ENTITY_DATA,
            "{id:\"minecraft:chest\",\
             CustomName:{selector:\"@@\",nbt:\"a\",storage:\"x:y\"}}",
        );
        let Some(ComponentValue::BlockEntityData(data)) = slot.get(T::BLOCK_ENTITY_DATA) else {
            panic!("the stack has its data: {slot:?}");
        };
        let left = plank_nbt::snbt::parse("{CustomName:{nbt:\"a\",storage:\"x:y\"}}").unwrap();
        assert_eq!(Tag::Compound(data.tag.clone()), left);
        // The mobs of a spawner stand deeper in its data.
        let (_, slot) = creative_component(
            T::BLOCK_ENTITY_DATA,
            "{id:\"minecraft:mob_spawner\",SpawnPotentials:[{weight:1,\
             data:{entity:{id:\"minecraft:pig\",CustomName:5}}}]}",
        );
        let Some(ComponentValue::BlockEntityData(data)) = slot.get(T::BLOCK_ENTITY_DATA) else {
            panic!("the stack has its data: {slot:?}");
        };
        let left = plank_nbt::snbt::parse(
            "{SpawnPotentials:[{weight:1,data:{entity:{id:\"minecraft:pig\"}}}]}",
        )
        .unwrap();
        assert_eq!(Tag::Compound(data.tag.clone()), left);
        // Readable names stay.
        let (_, slot) = creative_component(
            T::ENTITY_DATA,
            "{id:\"minecraft:pig\",CustomName:{text:\"Piggy\",color:\"red\"}}",
        );
        let Some(ComponentValue::EntityData(data)) = slot.get(T::ENTITY_DATA) else {
            panic!("the stack has its data: {slot:?}");
        };
        assert!(data.tag.contains_key("CustomName"));
        let (_, slot) = creative_component(
            T::BLOCK_ENTITY_DATA,
            "{id:\"minecraft:chest\",lock:{items:\"minecraft:stick\"}}",
        );
        let Some(ComponentValue::BlockEntityData(data)) = slot.get(T::BLOCK_ENTITY_DATA) else {
            panic!("the stack has its data: {slot:?}");
        };
        assert!(data.tag.contains_key("lock"));
    });
}

/// An egg's `custom_name` and the name in its entity data merge key by key; a merged name that
/// is no text component is left out.
#[test]
fn a_merged_egg_name_that_cannot_be_read_is_left_out() {
    use plank_game::entity::mob::egg_config::{Egg, apply_stack_config};
    use plank_items::ops::NbtOps;
    in_both_versions(|| {
        for (second, stays) in [("plain", false), ("interpret", true)] {
            let mut game = Game::new(None);
            let pig = game
                .state
                .summon_entity(
                    "minecraft:pig",
                    plank_types::Vec3::new(1.5, -60.0, 1.5),
                    None,
                )
                .unwrap();
            let mut egg = ItemStack::of(ItemId::from_name("minecraft:pig_spawn_egg").unwrap(), 1);
            for (ty, snbt) in [
                (
                    ComponentType::CUSTOM_NAME,
                    "{nbt:\"a\",storage:\"x:y\",interpret:1b}".to_owned(),
                ),
                (
                    ComponentType::ENTITY_DATA,
                    format!(
                        "{{id:\"minecraft:pig\",\
                         CustomName:{{nbt:\"a\",storage:\"x:y\",{second}:1b}}}}"
                    ),
                ),
            ] {
                let tag = plank_nbt::snbt::parse(&snbt).unwrap();
                egg.set(ty, ComponentValue::decode(ty, &NbtOps, &tag).unwrap());
            }
            let entities = &mut game.state.block_changes.context.entities;
            let entity = entities.get_mut(pig).unwrap();
            apply_stack_config(
                entity,
                Egg {
                    stack: &egg,
                    may_place_nbt: false,
                },
            );
            let saved = plank_game::entity::nbt::encode(entity).unwrap();
            assert_eq!(saved.contains_key("CustomName"), stays, "{second}");
        }
    });
}

/// The custom name `text` in a stack from a creative client, sent as it is. Whether the player
/// was thrown out, and what the slot holds then.
fn creative_name(text: &Tag) -> (bool, ItemStack) {
    let mut bytes = Vec::new();
    plank_items::wire::Writer::new(&mut bytes)
        .nbt(text)
        .unwrap();
    let mut game = Game::new(None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.packet(play::Serverbound::SetCreativeModeSlot(
        SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: i32::from(ItemId::from_name("minecraft:stick").unwrap().raw()),
                count: 1,
                added: vec![DelimitedComponent {
                    component_type: i32::from(ComponentType::CUSTOM_NAME.raw()),
                    value: Bytes::from(bytes),
                }],
                removed: Vec::new(),
            }),
        },
    ));
    (
        game.state.players[&ALEX].is_disconnected(),
        game.inv().stack(0).unwrap().clone(),
    )
}

/// `inner` in `levels` texts, each made by `around` from the one inside it.
fn nested_text(inner: Tag, levels: usize, around: impl Fn(Tag) -> Compound) -> Tag {
    (0..levels).fold(inner, |text, _| Tag::Compound(around(text)))
}

/// A text of no declared kind is tried as a selector and as an NBT text, at every depth: a
/// client's stack that would take for ever is refused, a long selector at each level too.
#[test]
fn a_creative_text_that_takes_too_long_is_refused() {
    for selector in ["@a".to_owned(), format!("@a[tag={}]", "x".repeat(8_000))] {
        let bad = Tag::Compound(Compound::new().with("selector", "@@"));
        let text = nested_text(bad, 60, |inner| {
            Compound::new()
                .with("selector", selector.as_str())
                .with("nbt", "a")
                .with("separator", inner)
        });
        let started = Instant::now();
        let (_, slot) = creative_name(&text);
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
        assert!(slot.is_empty());
    }
}

/// Reading texts and stacks recurses: one nested deeper than any item is left out before the
/// stack of the thread ends, and one just within the limit is read to its end.
#[test]
fn a_creative_stack_nested_too_deeply_is_left_out() {
    let list = |inner: Tag| {
        Compound::new()
            .with("text", "a")
            .with("extra", Tag::List(vec![inner]))
    };
    // A text that shows an item with a text as its name.
    let hover = |inner: Tag| {
        Compound::new().with("text", "a").with(
            "hover_event",
            Compound::new()
                .with("action", "show_item")
                .with("id", "minecraft:stone")
                .with(
                    "components",
                    Compound::new().with("minecraft:custom_name", inner),
                ),
        )
    };
    let end = || Tag::String("end".to_owned());
    // Each level is two of the 512 that the NBT of a packet may have.
    for (levels, taken) in [(60, true), (200, false)] {
        let (thrown_out, slot) = creative_name(&nested_text(end(), levels, list));
        assert_eq!((thrown_out, slot.is_empty()), (false, !taken), "{levels}");
    }
    // Written and read anew at each level, the first one would take for ever.
    let started = Instant::now();
    for (levels, taken) in [(30, true), (120, false)] {
        let (thrown_out, slot) = creative_name(&nested_text(end(), levels, hover));
        assert_eq!((thrown_out, slot.is_empty()), (false, !taken), "{levels}");
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    // A chest in the data of a chest, and so on: the data is plain, what is too deep is not.
    for levels in [60, 120] {
        let item = (0..levels).fold(
            Compound::new()
                .with("id", "minecraft:stone")
                .with("count", 1),
            |inner, _| {
                Compound::new()
                    .with("id", "minecraft:chest")
                    .with("count", 1)
                    .with(
                        "components",
                        Compound::new().with(
                            "minecraft:block_entity_data",
                            Compound::new()
                                .with("id", "minecraft:chest")
                                .with("Items", Tag::List(vec![Tag::Compound(inner)])),
                        ),
                    )
            },
        );
        let data = item
            .compound("components")
            .unwrap()
            .get("minecraft:block_entity_data")
            .unwrap();
        let (thrown_out, slot) = creative_component(
            ComponentType::BLOCK_ENTITY_DATA,
            &plank_nbt::snbt::tag_to_string(data),
        );
        assert!(!thrown_out && !slot.is_empty(), "{levels}");
    }
}

// ----- stacks over what a client may send -----

/// A stack with more `custom_model_data` floats than a client may send.
fn over_cap() -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    let stored = Compound::new()
        .with("id", "minecraft:stone")
        .with("count", 1)
        .with(
            "components",
            Compound::new().with(
                "minecraft:custom_model_data",
                Compound::new().with("floats", Tag::List(vec![Tag::Float(1.0); 2000])),
            ),
        );
    ItemStack::from_nbt(&stored).unwrap()
}

fn set_creative(slot: i16, stack: DelimitedStack) -> play::Serverbound {
    play::Serverbound::SetCreativeModeSlot(SetCreativeModeSlot { slot, stack })
}

fn creative_game() -> Game {
    let mut game = Game::new(None);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game
}

#[test]
fn a_creative_stack_over_a_limit_leaves_the_slot_and_resends() {
    let mut game = creative_game();
    game.packet(creative_stone(36, 1));
    game.take();
    game.packet(set_creative(36, delimited(&over_cap())));
    assert!(!game.state.players[&ALEX].is_disconnected());
    assert_eq!(game.inv().stack(0).unwrap(), stone(1));
    assert!(
        game.take()
            .iter()
            .any(|(id, _)| *id == cb::CONTAINER_SET_CONTENT)
    );
}

#[test]
fn a_held_stack_over_a_limit_can_be_moved() {
    let mut game = creative_game();
    let held = over_cap();
    set_slot(&mut game, 0, held.clone());
    // The source is cleared first, then the destination set.
    game.packet(set_creative(36, DelimitedStack::Empty));
    game.packet(set_creative(37, delimited(&held)));
    assert!(!game.state.players[&ALEX].is_disconnected());
    assert!(game.inv().stack(0).unwrap().is_empty());
    assert_eq!(game.inv().stack(1).unwrap(), held);
}
