//! Item use through the game loop (M10 design D29, D30; S15): an eater and an observer.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::sync::Arc;
use std::time::Instant;

use plank_game::world::BlockWorld;
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::packets::play::{
    self, ContainerSetSlot, PlayerActionKind, PlayerPosition, SetEntityData, Sound, SoundEventRef,
};
use plank_types::{Difficulty, GameProfile};

use super::super::super::Inbound;
use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::*;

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

fn join_as(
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
    send(
        state,
        connection,
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    );
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    recorder
}

fn send(state: &mut ServerState, connection: ConnectionId, packet: play::Serverbound) {
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    eater: Recorder,
    observer: Recorder,
    sequence: i32,
}

impl Scene {
    /// Alpha (1) holding `count` of `item` in slot 0 with food 10 and no saturation, Bravo (2)
    /// beside; recordings cleared.
    fn new(item: &str, count: i32) -> Self {
        let (mut state, storage, channel) =
            state_full(2, |_| {}, world_info(), |_| {}, test_ports());
        let eater = join_as(&mut state, &storage, &channel, 1, "Alpha");
        let observer = join_as(&mut state, &storage, &channel, 2, "Bravo");
        let player = state.players.get_mut(&1).unwrap();
        player
            .inventory_mut()
            .items
            .set_stack(0, stack(item, count));
        player.living.food.food_level = 10;
        player.living.food.saturation = 0.0;
        let mut scene = Self {
            state,
            storage,
            channel,
            eater,
            observer,
            sequence: 0,
        };
        scene.ticks(4);
        scene.clear();
        scene
    }

    fn clear(&self) {
        self.eater.0.lock().unwrap().clear();
        self.observer.0.lock().unwrap().clear();
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    fn use_item(&mut self) {
        self.sequence += 1;
        send(
            &mut self.state,
            1,
            play::Serverbound::UseItem(play::UseItem {
                hand: play::InteractionHand::MainHand,
                sequence: VarInt(self.sequence),
                yaw: 0.0,
                pitch: 0.0,
            }),
        );
    }

    fn action(&mut self, action: PlayerActionKind) {
        send(
            &mut self.state,
            1,
            play::Serverbound::PlayerAction(play::PlayerAction {
                action,
                pos: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: VarInt(0),
            }),
        );
    }

    fn using(&self) -> bool {
        self.state.players[&1].living.use_state.is_using()
    }

    fn held(&self) -> ItemStack {
        self.state.players[&1]
            .inventory()
            .items
            .stack(0)
            .unwrap_or(ItemStack::EMPTY)
    }

    /// One tick: what Alpha and Bravo received.
    fn step(&mut self) -> (Vec<Outbound>, Vec<Outbound>) {
        self.ticks(1);
        let eater = std::mem::take(&mut *self.eater.0.lock().unwrap());
        let observer = std::mem::take(&mut *self.observer.0.lock().unwrap());
        (eater, observer)
    }
}

fn stack(item: &str, count: i32) -> ItemStack {
    ItemStack::of(
        plank_items::ItemId::from_name(&format!("minecraft:{item}")).unwrap(),
        count,
    )
}

fn decoded<P: plank_protocol::Packet + Decode>(messages: &[Outbound]) -> Vec<P> {
    messages
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?;
                (id.0 == P::ID)
                    .then(|| plank_protocol::decode_exact::<P>(body).ok())
                    .flatten()
            }
            _ => None,
        })
        .collect()
}

/// The living flags values (index 8) in the messages.
fn flags(messages: &[Outbound]) -> Vec<u8> {
    decoded::<SetEntityData>(messages)
        .into_iter()
        .flat_map(|data| data.items)
        .filter(|item| item.index == LIVING_FLAGS)
        .filter_map(|item| match item.value {
            EntityDataValue::Byte(flags) => Some(flags),
            _ => None,
        })
        .collect()
}

/// The sounds as (name, source).
fn sounds(messages: &[Outbound]) -> Vec<(String, i32)> {
    let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
    decoded::<Sound>(messages)
        .into_iter()
        .filter_map(|sound| match sound.sound {
            SoundEventRef::Registry(id) => Some((
                registry
                    .entry(u32::try_from(id).ok()?)?
                    .trim_start_matches("minecraft:")
                    .to_owned(),
                sound.source.0,
            )),
            SoundEventRef::Direct { .. } => None,
        })
        .collect()
}

fn entity_events(messages: &[Outbound]) -> Vec<i8> {
    decoded::<EntityEvent>(messages)
        .into_iter()
        .map(|e| e.event)
        .collect()
}

/// S15 item 1: bread from food 10, Bravo three blocks away. The flags at the use (both);
/// eat sounds to Bravo only (player source) from use tick 8 every 4 ticks, one more at the
/// completion; the completion tick (use tick 31): entity event 9, the neutral consume sound
/// and the burp to both, two identical `set_health 20 / 15 / 6` to Alpha; the next tick the
/// cleared flags to both and the slot with 3 bread.
#[test]
fn eating_matches_s15() {
    let mut scene = Scene::new("bread", 4);
    scene.use_item();
    let mut bravo_eats = Vec::new();
    let mut ticks = Vec::new();
    for t in 0..=32 {
        let (alpha, bravo) = scene.step();
        for (name, source) in sounds(&bravo) {
            if name == "entity.generic.eat" && source == SoundSource::Players as i32 {
                bravo_eats.push(t);
            }
        }
        ticks.push((alpha, bravo));
    }
    let (alpha0, bravo0) = &ticks[0];
    assert_eq!(flags(alpha0), [1]);
    assert_eq!(flags(bravo0), [1]);
    assert_eq!(bravo_eats, [8, 12, 16, 20, 24, 28, 31]);
    for (t, (alpha, _)) in ticks.iter().enumerate() {
        let own: Vec<_> = sounds(alpha);
        if t == 31 {
            assert_eq!(
                own,
                [
                    ("entity.generic.eat".to_owned(), SoundSource::Neutral as i32),
                    ("entity.player.burp".to_owned(), SoundSource::Players as i32),
                ]
            );
        } else {
            assert!(own.is_empty(), "tick {t}: {own:?}");
        }
    }
    let (alpha31, bravo31) = &ticks[31];
    assert_eq!(entity_events(alpha31), [9]);
    assert!(!entity_events(bravo31).contains(&9));
    let healths: Vec<SetHealth> = decoded(alpha31);
    let fed = SetHealth {
        health: 20.0,
        food: VarInt(15),
        saturation: 6.0,
    };
    assert_eq!(healths, [fed, fed]);
    assert!(
        sounds(bravo31).contains(&("entity.player.burp".to_owned(), SoundSource::Players as i32))
    );
    // The viewers get the stack in use and, in the same tick, the shrunk one.
    let shown: Vec<_> = decoded::<SetEquipment>(bravo31)
        .into_iter()
        .flat_map(|packet| packet.entries)
        .map(|entry| entry.stack)
        .collect();
    let visible = crate::game::inventory::equipment::sanitized;
    assert_eq!(
        shown,
        [visible(&stack("bread", 4)), visible(&stack("bread", 3))]
    );
    assert!(decoded::<ContainerSetSlot>(alpha31).is_empty());
    let (alpha32, bravo32) = &ticks[32];
    assert!(decoded::<SetEquipment>(bravo32).is_empty());
    assert_eq!(flags(alpha32), [0]);
    assert_eq!(flags(bravo32), [0]);
    assert!(!decoded::<ContainerSetSlot>(alpha32).is_empty());
    assert_eq!(scene.held(), stack("bread", 3));
}

/// D29, S15 item 2: `player_action` `RELEASE_USE_ITEM` (status 6 on the wire) stops the use:
/// the flags clear, nothing is eaten, no entity event 9.
#[test]
fn release_status_5() {
    let mut scene = Scene::new("bread", 4);
    scene.use_item();
    scene.ticks(10);
    assert!(scene.using());
    scene.clear();
    scene.action(PlayerActionKind::ReleaseUseItem);
    assert!(!scene.using());
    let mut all = Vec::new();
    for _ in 0..40 {
        let (alpha, bravo) = scene.step();
        all.extend(alpha);
        all.extend(bravo);
    }
    assert_eq!(flags(&all), [0, 0]);
    assert!(!entity_events(&all).contains(&9));
    assert_eq!(scene.held(), stack("bread", 4));
    assert_eq!(scene.state.players[&1].living.food.food_level, 10);
}

/// D29: a hand swap and a hotbar change away from the used main hand stop the use.
#[test]
fn swap_and_hotbar_change_stop_use() {
    let mut scene = Scene::new("bread", 4);
    scene.use_item();
    scene.ticks(3);
    scene.action(PlayerActionKind::SwapItemWithOffhand);
    assert!(!scene.using());

    let mut scene = Scene::new("bread", 4);
    scene.use_item();
    scene.ticks(3);
    send(
        &mut scene.state,
        1,
        play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 1 }),
    );
    assert!(!scene.using());
}

/// D29: chorus fruit at full food; in the tick of the completion the teleport
/// (`player_position`, entity event 46), then `cooldown chorus_fruit 20`; a use during the
/// cooldown is refused silently; `cooldown chorus_fruit 0` 19 ticks later, because the
/// completion's tick counts already (`LivingEntity.tick` updates the use before `Player.tick`
/// counts the cooldowns).
#[test]
fn cooldown_packets_and_pass() {
    let mut scene = Scene::new("chorus_fruit", 2);
    scene
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living
        .food
        .food_level = 20;
    // A floor to land on (the test chunks are empty).
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -10..=10 {
        for z in -10..=10 {
            scene.state.level_blocks().set_block_default(
                BlockPos::new(x, -61, z),
                stone,
                plank_game::world::flags::UpdateFlags::ALL,
            );
        }
    }
    let origin = scene.state.players[&1].pos();
    scene.use_item();
    let mut cooldowns = Vec::new();
    let mut teleports = 0;
    let mut level_events = Vec::new();
    for t in 0..60 {
        if t == 33 {
            scene.use_item();
            assert!(!scene.using(), "refused while cooling down");
        }
        let (alpha, _) = scene.step();
        teleports += decoded::<PlayerPosition>(&alpha).len();
        for event in decoded::<play::LevelEvent>(&alpha) {
            level_events.push((t, event));
        }
        for cooldown in decoded::<Cooldown>(&alpha) {
            cooldowns.push((t, cooldown.group.to_string(), cooldown.duration.0));
            if cooldown.duration.0 == 20 {
                assert_eq!(entity_events(&alpha), [9, TELEPORT_EVENT]);
            }
        }
    }
    assert_eq!(
        cooldowns,
        [
            (31, "minecraft:chorus_fruit".to_owned(), 20),
            (50, "minecraft:chorus_fruit".to_owned(), 0),
        ]
    );
    assert_eq!(teleports, 1);
    let moved = scene.state.players[&1].pos();
    assert!((moved.x - origin.x).abs() <= 8.0 && (moved.z - origin.z).abs() <= 8.0);
    assert_eq!(scene.held(), stack("chorus_fruit", 1));
    // One origin event, in the teleport's tick, with the packed direction to the destination.
    let (origin_block, data) = teleport_origin_event(origin, moved, true).unwrap();
    assert_eq!(level_events.len(), 1);
    let (t, event) = &level_events[0];
    assert_eq!(*t, 31);
    assert_eq!(
        (event.event, event.pos, event.data, event.global),
        (2017, origin_block, data, false)
    );
}

/// `TeleportRandomlyConsumeEffect.apply` posts `teleport` where the eater left from.
#[test]
fn chorus_fruit_posts_teleport_where_the_eater_left() {
    use plank_game::entity::EntityRef;
    use plank_game::world::game_event::GameEvent;

    let mut scene = Scene::new("chorus_fruit", 2);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -10..=10 {
        for z in -10..=10 {
            scene.state.level_blocks().set_block_default(
                BlockPos::new(x, -61, z),
                stone,
                plank_game::world::flags::UpdateFlags::ALL,
            );
        }
    }
    let origin = scene.state.players[&1].pos();
    scene.state.capture_game_events(origin);
    scene.use_item();
    scene.ticks(40);
    assert_ne!(scene.state.players[&1].pos(), origin);
    let posts: Vec<_> = scene
        .state
        .take_captured_game_events()
        .into_iter()
        .filter(|post| post.event == GameEvent::TELEPORT)
        .collect();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].origin, origin);
    let eater = scene.state.players[&1].entity_id();
    assert_eq!(posts[0].context.source, Some(EntityRef::Player(eater)));
}

/// `BlockUtil.clampedPackDifferenceInPosition` with radii 127: the byte layout and the clamp.
#[test]
fn packed_teleport_difference() {
    let origin = BlockPos::new(0, 0, 0);
    assert_eq!(
        pack_difference_in_position(origin, BlockPos::new(0, 0, 0)),
        0x7F_7F_7F
    );
    assert_eq!(
        pack_difference_in_position(origin, BlockPos::new(1, -2, 3)),
        (0x80 << 16) | (0x7d << 8) | 0x82
    );
    assert_eq!(
        pack_difference_in_position(origin, BlockPos::new(1000, -1000, 200)),
        (0xfe << 16) | 0xfe
    );
    // The flag gates the event; the packed data uses the blocks of both positions.
    assert_eq!(teleport_origin_event(Vec3::ZERO, Vec3::ZERO, false), None);
    assert_eq!(
        teleport_origin_event(Vec3::new(0.9, 4.2, -0.1), Vec3::new(2.0, 4.0, 1.5), true),
        Some((BlockPos::new(0, 4, -1), (0x81 << 16) | (0x7f << 8) | 0x81))
    );
}

/// A rider gets off before the search: `teleport` is where the dismount left the eater.
#[test]
fn chorus_fruit_dismounts_a_rider_before_teleporting() {
    use plank_game::world::game_event::GameEvent;

    let mut scene = Scene::new("chorus_fruit", 2);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -10..=10 {
        for z in -10..=10 {
            scene.state.level_blocks().set_block_default(
                BlockPos::new(x, -61, z),
                stone,
                plank_game::world::flags::UpdateFlags::ALL,
            );
        }
    }
    let at = scene.state.players[&1].pos();
    let boat = scene
        .state
        .summon_entity("minecraft:oak_boat", at, None)
        .unwrap();
    let player_id = scene.state.players[&1].entity_id();
    {
        let (mut world, mut players) = scene.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            boat
        ));
    }
    scene.ticks(2);
    let seat = scene.state.players[&1].pos();
    scene.state.capture_game_events(seat);
    scene.use_item();
    scene.ticks(40);
    assert_eq!(scene.state.players[&1].vehicle(), None);
    let posts: Vec<_> = scene
        .state
        .take_captured_game_events()
        .into_iter()
        .filter(|post| post.event == GameEvent::TELEPORT)
        .collect();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_ne!(posts[0].origin, seat, "where the dismount put the eater");
}
