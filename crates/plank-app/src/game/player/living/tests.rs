//! The player living tick in the application (M10 design D22, D25, D33): the join's
//! `set_health`, Paper's lone `max_health` snapshot, the synched living values, the fall
//! distance from move packets and the saved keys.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::sync::Arc;
use std::time::Instant;

use crate::Inbound;
use plank_game::attribute::definitions::names;
use plank_game::attribute::{AttributeModifier, Operation};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{
    JoinRequest, Outbound, PlayerData, PlayerLoadResult, SpawnPoint, StoredPlayer, WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::packets::play::entity::player_data;
use plank_protocol::packets::play::{
    self, EntityDataValue, SetEntityData, SetHealth, UpdateAttributes,
};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Difficulty, GameProfile};

use super::super::super::tests::{Channel, Recorder, pump, state_with};
use super::*;

fn world() -> WorldInfo {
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
    name: &str,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline(name),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    assert!(state.players.contains_key(&1));
    recorder
}

fn packets<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    recorder
        .0
        .lock()
        .unwrap()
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

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn send(state: &mut ServerState, packet: play::Serverbound) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet,
        },
        Instant::now(),
    );
}

#[test]
fn join_sends_health_food_attributes() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let client = join(&mut state, &storage, &channel, "Alex");
    state.tick(Instant::now());
    state.tick(Instant::now());
    // One `set_health 20/20/5` from the sentinels, then nothing while unchanged.
    let healths: Vec<SetHealth> = packets(&client);
    assert_eq!(
        healths,
        [SetHealth {
            health: 20.0,
            food: VarInt(20),
            saturation: 5.0
        }]
    );
    // The health data (index 9) reaches the player with the first data sync.
    let data: Vec<SetEntityData> = packets(&client);
    assert!(data.iter().any(|d| {
        d.items
            .iter()
            .any(|i| i.index == player_data::HEALTH && i.value == EntityDataValue::Float(20.0))
    }));
}

#[test]
fn paper_update_attributes_on_health_change() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let client = join(&mut state, &storage, &channel, "Alex");
    state.tick(Instant::now());
    clear(&client);
    state.apply_living_events(1, vec![LivingEvent::HealthChanged]);
    let snapshots: Vec<UpdateAttributes> = packets(&client);
    assert_eq!(snapshots.len(), 1);
    let attributes = &snapshots[0].attributes;
    assert_eq!(attributes.len(), 1);
    assert_eq!(
        attributes[0].attribute.0,
        attribute_id("minecraft:max_health").unwrap()
    );
    assert_eq!(attributes[0].base, 20.0);
    assert!(attributes[0].modifiers.is_empty());
    // A +4 modifier is folded into the base (`base 24 []`).
    state
        .players
        .get_mut(&1)
        .unwrap()
        .living
        .attributes
        .add_modifier(
            names::MAX_HEALTH,
            AttributeModifier::new("minecraft:effect.health_boost", 4.0, Operation::AddValue),
            false,
        );
    clear(&client);
    state.apply_living_events(1, vec![LivingEvent::HealthChanged]);
    let snapshots: Vec<UpdateAttributes> = packets(&client);
    assert_eq!(snapshots[0].attributes[0].base, 24.0);
    assert!(snapshots[0].attributes[0].modifiers.is_empty());
}

#[test]
fn synched_health_absorption_air() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let client = join(&mut state, &storage, &channel, "Alex");
    state.tick(Instant::now());
    state.tick(Instant::now());
    {
        let player = state.players.get_mut(&1).unwrap();
        player.living.health = 17.0;
        player.living.absorption = 4.0;
        player.living.air = 100;
        player.living.fire_ticks = 30;
    }
    clear(&client);
    // The living tick copies the values; the next tracker pass sends them to self.
    state.tick(Instant::now());
    let healths: Vec<SetHealth> = packets(&client);
    assert_eq!(healths.len(), 1);
    assert_eq!(healths[0].health, 17.0);
    state.tick(Instant::now());
    let data: Vec<SetEntityData> = packets(&client);
    let items: Vec<_> = data.iter().flat_map(|d| d.items.iter()).collect();
    let value = |index: u8| {
        items
            .iter()
            .rev()
            .find(|i| i.index == index)
            .map(|i| i.value.clone())
    };
    assert_eq!(
        value(player_data::HEALTH),
        Some(EntityDataValue::Float(17.0))
    );
    assert_eq!(
        value(player_data::ABSORPTION),
        Some(EntityDataValue::Float(4.0))
    );
    // The air recovers 4 per tick out of water before it is sent.
    assert!(matches!(value(player_data::AIR_SUPPLY), Some(EntityDataValue::Int(air)) if air > 100));
    assert!(
        matches!(value(player_data::SHARED_FLAGS), Some(EntityDataValue::Byte(flags)) if flags & 1 == 1)
    );
}

#[test]
fn fall_distance_from_moves() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    join(&mut state, &storage, &channel, "Alex");
    // Load the chunks around the spawn (a fall in an unloaded chunk is not checked).
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    let spawn = state.players[&1].pos();
    send(
        &mut state,
        play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
            teleport_id: VarInt(1),
            x: spawn.x,
            y: spawn.y,
            z: spawn.z,
            yaw: 0.0,
            pitch: 0.0,
        }),
    );
    send(
        &mut state,
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    );
    let mut y = spawn.y + 3.0;
    let move_to = |state: &mut ServerState, y: f64, flags: u8| {
        send(
            state,
            play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                x: spawn.x,
                y,
                z: spawn.z,
                flags,
            }),
        );
        send(state, play::Serverbound::ClientTickEnd(play::ClientTickEnd));
    };
    move_to(&mut state, y, 0);
    for _ in 0..2 {
        y -= 1.0;
        move_to(&mut state, y, 0);
    }
    assert_eq!(state.players[&1].living.fall_distance, 2.0);
    // The landing move's own delta counts, then the distance resets.
    move_to(&mut state, y - 1.0, play::move_flags::ON_GROUND);
    assert_eq!(state.players[&1].living.fall_distance, 0.0);
}

/// `ServerPlayer.handleShoulderEntities` reads `isInPowderSnow` from the player's body flag,
/// not the block at its feet: powder snow in the feet block alone keeps the parrot, the
/// inside pass's flag drops it after the grace.
#[test]
fn shoulder_release_reads_the_powder_snow_flag() {
    use plank_game::world::flags::UpdateFlags;

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let _client = join(&mut state, &storage, &channel, "Alex");
    let pos = state.players.get(&1).unwrap().pos();
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    let feet = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    state
        .level_blocks()
        .set_block_default(feet, snow, UpdateFlags::ALL);
    let tag = Compound::new().with("id", "minecraft:parrot");
    let now = state.game_time();
    let player = state.players.get_mut(&1).unwrap();
    player.set_shoulders(plank_game::entity::mob::shoulder::ShoulderData {
        left: tag,
        right: Compound::new(),
    });
    player.set_shoulder_time(now - 100);
    player.vitals_mut().body.is_in_powder_snow = false;
    state.handle_player_shoulders(1);
    assert!(
        !state.players.get(&1).unwrap().shoulders().is_empty(),
        "the feet block alone does not drop them"
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .vitals_mut()
        .body
        .is_in_powder_snow = true;
    state.handle_player_shoulders(1);
    assert!(
        state.players.get(&1).unwrap().shoulders().is_empty(),
        "the inside pass's flag drops them"
    );
}

/// The one block the shoulders read is the block at the player's feet, loaded or not:
/// water in the feet block of a loaded chunk drops the parrots after the grace, and air
/// (a dry loaded chunk, an unloaded chunk, a position outside the dimension's height)
/// keeps them.
#[test]
fn shoulder_release_reads_the_feet_block() {
    use plank_types::Vec3;

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let _client = join(&mut state, &storage, &channel, "Alex");
    // Let the spawn chunks finish loading, so the feet block is in a ready chunk.
    for _ in 0..20 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    let feet = {
        let pos = state.players.get(&1).unwrap().pos();
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
        BlockPos::new(
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        )
    };
    let home = state.players.get(&1).unwrap().pos();
    let arm = |state: &mut ServerState| {
        let now = state.game_time();
        let player = state.players.get_mut(&1).unwrap();
        let tag = Compound::new().with("id", "minecraft:parrot");
        player.set_shoulders(plank_game::entity::mob::shoulder::ShoulderData {
            left: tag,
            right: Compound::new(),
        });
        player.set_shoulder_time(now - 100);
        player.vitals_mut().body.is_in_powder_snow = false;
        player.living.fall_distance = 0.0;
    };
    let kept = |state: &ServerState| !state.players.get(&1).unwrap().shoulders().is_empty();
    // Dry feet: the parrots stay.
    arm(&mut state);
    state.handle_player_shoulders(1);
    assert!(kept(&state), "dry feet keep the shoulders");
    // Water in the feet block of the loaded chunk: they drop.
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    state
        .level_blocks()
        .set_block_default(feet, water, plank_game::world::flags::UpdateFlags::ALL);
    assert_eq!(
        state.level_blocks().state(feet),
        water,
        "the feet chunk is loaded and holds the water"
    );
    arm(&mut state);
    state.handle_player_shoulders(1);
    assert!(!kept(&state), "water at the feet drops the shoulders");
    // An unloaded chunk: no water there, the parrots stay.
    state.players.get_mut(&1).unwrap().pos = Vec3::new(10_000.0, 64.0, 10_000.0);
    arm(&mut state);
    state.handle_player_shoulders(1);
    assert!(kept(&state), "an unloaded feet chunk keeps the shoulders");
    // Outside the dimension's height over a loaded chunk (above it and below it): the
    // block above or below the world is air, the parrots stay.
    for y in [400.0, -1_000.0] {
        state.players.get_mut(&1).unwrap().pos = Vec3::new(home.x, y, home.z);
        arm(&mut state);
        state.handle_player_shoulders(1);
        assert!(kept(&state), "feet at y={y} keep the shoulders");
    }
}

/// The direct one-block read answers exactly like the snapshot path's `state`, over
/// loaded positions (with blocks written there), unloaded ones and positions outside
/// the dimension's height.
#[test]
fn block_state_at_matches_the_snapshot_state() {
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let _client = join(&mut state, &storage, &channel, "Alex");
    for _ in 0..20 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    let home = state.players.get(&1).unwrap().pos();
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    let feet = BlockPos::new(
        home.x.floor() as i32,
        home.y.floor() as i32,
        home.z.floor() as i32,
    );
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    state
        .level_blocks()
        .set_block_default(feet, water, UpdateFlags::ALL);
    let above = BlockPos::new(feet.x, feet.y + 1, feet.z);
    let below = BlockPos::new(feet.x, feet.y - 1, feet.z);
    state
        .level_blocks()
        .set_block_default(above, stone, UpdateFlags::ALL);
    let mut positions = vec![
        feet,
        above,
        below,
        BlockPos::new(feet.x, 400, feet.z),
        BlockPos::new(feet.x, -1_000, feet.z),
        BlockPos::new(10_000, 64, 10_000),
        BlockPos::new(-10_000, -60, -10_000),
    ];
    // A deterministic spread across loaded, unloaded and out-of-height positions.
    let mut next = 0x2545_F491_4F6C_DD1Du64;
    let mut random = move || {
        next ^= next << 13;
        next ^= next >> 7;
        next ^= next << 17;
        next
    };
    for _ in 0..200 {
        let x = (random() % 401) as i32 - 200;
        let y = (random() % 701) as i32 - 200;
        let z = (random() % 401) as i32 - 200;
        positions.push(BlockPos::new(x, y, z));
    }
    for pos in positions {
        assert_eq!(
            state.block_state_at(pos),
            state.level_blocks().state(pos),
            "block state at {pos:?}"
        );
    }
}

/// The spawn protections a snapshot carries equal the fresh computation after an op, a
/// deop, a world-spawn change and a player level change, in 26.4 (where brittle ice
/// reads them) and in 26.3 (where there are none).
#[test]
fn spawn_protections_match_fresh_after_op_spawn_and_level_changes() {
    use plank_data::{GameVersion, game_data};
    use plank_game::interaction::rules::SpawnProtection;
    use plank_ports::LevelId;
    use plank_types::Vec3;

    for version in [GameVersion::V26_4, GameVersion::V26_3] {
        game_data::with_version(version, || {
            let (mut state, storage, channel) = state_with(2, |_| {}, world());
            let _client = join(&mut state, &storage, &channel, "Alex");
            let uuid = state.players.get(&1).unwrap().uuid();
            let fresh = |state: &ServerState| SpawnProtection {
                spawn: state.world.level_state.spawn().pos,
                radius: state.settings.spawn_protection,
                any_ops: state.admin.snapshot().ops().next().is_some(),
                is_op: state.is_op(uuid),
                in_spawn_dimension: state.players.get(&1).unwrap().level()
                    == state.world.level_state.spawn().level,
            };
            let check = |state: &mut ServerState, what: &str| {
                // Both versions carry the protections (26.4's brittle ice, and farmland
                // trampling and turtle eggs in either).
                let expected = fresh(state);
                assert_eq!(
                    state.spawn_protections().get(&1).copied(),
                    Some(expected),
                    "{what}, {version:?}"
                );
                let facts = state.player_facts();
                assert_eq!(
                    facts
                        .iter()
                        .find(|f| f.uuid == uuid.as_u128())
                        .unwrap()
                        .spawn_protection,
                    Some(expected),
                    "{what} in the facts, {version:?}"
                );
            };
            check(&mut state, "at join");
            state.console_command("op Alex");
            check(&mut state, "after op");
            state.console_command("deop Alex");
            check(&mut state, "after deop");
            // The world spawn moves, first inside the player's level, then in another.
            state.set_world_spawn(LevelId::OVERWORLD, BlockPos::new(16, -60, 16), 0.0, 0.0);
            check(&mut state, "after the spawn moved");
            state.set_world_spawn(LevelId::NETHER, BlockPos::new(-8, 64, -8), 0.0, 0.0);
            check(&mut state, "after the spawn moved to the nether");
            // The player changes level and changes back: the facts follow.
            state.players.get_mut(&1).unwrap().level = LevelId::NETHER;
            if version == GameVersion::V26_4 {
                assert_eq!(
                    state.spawn_protections().get(&1).copied(),
                    Some(fresh(&state)),
                    "after the player changed level, {version:?}"
                );
            }
            state.players.get_mut(&1).unwrap().pos = Vec3::new(0.5, -60.0, 0.5);
            state.players.get_mut(&1).unwrap().level = LevelId::OVERWORLD;
            check(&mut state, "after the player changed back");
        });
    }
}

#[test]
fn player_nbt_keys_owned_round_trip() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let mut raw = Compound::new();
    raw.insert("Marker", Tag::Int(42));
    raw.insert("Air", Tag::Short(150));
    raw.insert("Fire", Tag::Short(-20));
    raw.insert("TicksFrozen", Tag::Int(0));
    let mut speed = Compound::new();
    speed.insert("id", "minecraft:movement_speed");
    speed.insert("base", 0.1f64);
    raw.insert("attributes", Tag::List(vec![Tag::Compound(speed)]));
    raw.insert("Tail", Tag::Int(1));
    let uuid = GameProfile::offline("Alex").id;
    storage.script_player(
        uuid,
        PlayerLoadResult::Loaded(Box::new(PlayerData {
            stored: StoredPlayer {
                pos: Some([0.5, -60.0, 0.5]),
                ..StoredPlayer::default()
            },
            raw: Arc::new(raw),
        })),
    );
    join(&mut state, &storage, &channel, "Alex");
    {
        let player = &state.players[&1];
        // Loaded into the body and the attribute map (no shim instances).
        assert_eq!(player.living.air, 150);
        let names: Vec<&str> = player
            .living
            .attributes
            .instances()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["minecraft:movement_speed"]);
    }
    state.players.get_mut(&1).unwrap().living.air = 77;
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    storage.complete_all();
    let saved = storage.player(uuid).unwrap();
    let raw = saved.raw.unwrap();
    assert_eq!(raw.int("Marker"), Some(42));
    assert_eq!(raw.get("Air"), Some(&Tag::Short(77)));
    assert!(raw.get("attributes").is_some());
    // The owned keys keep their place in the document.
    let keys: Vec<&str> = raw.iter().map(|(k, _)| k).collect();
    let air = keys.iter().position(|k| *k == "Air").unwrap();
    let tail = keys.iter().position(|k| *k == "Tail").unwrap();
    assert!(air < tail);
}

/// Soul Speed's `change_item_damage` (the tick report's item damage) wears the boots through
/// the inventory; boots that break are removed with the feet break event (52) to the player.
#[test]
fn soul_speed_item_damage_wears_the_boots() {
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let client = join(&mut state, &storage, &channel, "Alex");
    let boots = ItemStack::of(ItemId::from_name("minecraft:iron_boots").unwrap(), 1);
    let max = boots.max_damage().unwrap();
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(36, boots);
    state.damage_equipment(1, EquipmentSlot::Feet, 1);
    let worn = state.players[&1].inventory().items.stack(36).unwrap();
    assert_eq!(worn.damage(), 1);
    let mut almost = worn;
    almost.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(36, almost);
    clear(&client);
    state.damage_equipment(1, EquipmentSlot::Feet, 1);
    assert!(
        state.players[&1]
            .inventory()
            .items
            .stack(36)
            .unwrap()
            .is_empty()
    );
    let events: Vec<play::command::EntityEvent> = packets(&client);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, 52);
    // `onEquippedItemBroken` awards the broken item's statistic.
    assert_eq!(
        state.players[&1]
            .stats()
            .get(&plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Broken,
                "minecraft:iron_boots"
            )),
        1
    );
}

/// A worn piece that breaks under a hurt awards the `broken` statistic for it:
/// `ItemStack.hurtAndBreak` calls `onEquippedItemBroken`, and the server player counts the
/// broken item.
#[test]
fn a_broken_armour_piece_awards_the_broken_statistic() {
    use plank_game::stat::{StatKey, StatKind};
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let _client = join(&mut state, &storage, &channel, "Alex");
    // The join window refuses hurts until the client says it is loaded.
    send(
        &mut state,
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    );
    let boots = ItemStack::of(ItemId::from_name("minecraft:iron_boots").unwrap(), 1);
    let max = boots.max_damage().unwrap();
    let mut almost = boots;
    almost.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(36, almost);
    let id = state.players[&1].entity_id();
    // The join's invulnerability window would refuse the hurt (as the combat tests reset).
    let living = state.players.get_mut(&1).unwrap().living_mut();
    living.invulnerable_time = 0;
    living.damage_cooldown = 0;
    // A melee hurt: `generic` bypasses armour, so it would spare the boots.
    state.hurt_player(id, &DamageSource::of("minecraft:mob_attack"), 1.0);
    state.flush_awards();
    assert!(
        state.players[&1]
            .inventory()
            .items
            .stack(36)
            .unwrap()
            .is_empty()
    );
    let broken = StatKey::new(StatKind::Broken, "minecraft:iron_boots");
    assert_eq!(state.players[&1].stats().get(&broken), 1);
}
/// A player's tick can change another player (a spear charge, a hurt drained from the
/// entity events, a command block running `tp`, `gamemode`, `clear` or `effect`), and the
/// facts a later player's tick reads are the ones taken before that change - exactly what
/// the old build-and-override path gave it (the caller's list replaced the fresh one).
#[test]
fn facts_taken_before_another_player_changed_stay_the_old_ones() {
    use plank_game::world::BlockWorld;
    use plank_types::Vec3;

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    for connection in 1..=3u64 {
        let recorder = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(&format!("Bot{connection}")),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(recorder),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
    }
    let b = state.players[&2].entity_id();
    let facts = state.player_facts();
    let b_before = facts.iter().find(|f| f.entity_id == b).copied().unwrap();
    // A's tick changes B, as a spear, a drained hurt or a command block can.
    let moved = Vec3::new(
        b_before.feet.x + 8.0,
        b_before.feet.y + 1.0,
        b_before.feet.z - 3.0,
    );
    state.players.get_mut(&2).unwrap().pos = moved;
    assert_ne!(
        state
            .player_facts()
            .iter()
            .find(|f| f.entity_id == b)
            .unwrap()
            .feet,
        b_before.feet
    );
    // C's tick reads B: the list is the one from before the change, like the old path's.
    let seen = state
        .with_player_living(3, &facts, |_, _, ctx| ctx.world().players().to_vec())
        .unwrap()
        .0;
    let old = state
        .level_blocks()
        .with_players(facts.clone())
        .players()
        .to_vec();
    assert_eq!(seen, old);
    assert_eq!(
        seen.iter().find(|f| f.entity_id == b).unwrap().feet,
        b_before.feet
    );
}
/// The cheap build of the players' facts answers exactly like the stack-building path it
/// replaces, over randomized player state: presence, connection order, position, ground,
/// game mode, flying, effects, equipment and level. The old path is the oracle.
#[test]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "one randomized scenario; the casts only pick random test positions"
)]
fn player_snapshot_matches_the_stack_building_path() {
    use crate::game::block_world::player_snapshot_full;
    use plank_game::living::effects::{MobEffectInstance, effect_id};
    use plank_game::scoreboard::{Scoreboard, Team, TeamRules};
    use plank_items::{ItemId, ItemStack};
    use plank_ports::LevelId;
    use plank_types::{GameMode, Vec3};

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    for connection in 1..=3u64 {
        let recorder = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(&format!("Bot{connection}")),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(recorder),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        assert!(state.players.contains_key(&connection));
    }
    let mut board = Scoreboard::new();
    let mut team = Team::new("red");
    team.players.insert("Bot2".to_owned());
    board.add_team(team);
    state.block_changes.context.teams = TeamRules::from_scoreboard(&board);
    let mut next = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = move || {
        next ^= next << 13;
        next ^= next >> 7;
        next ^= next << 17;
        next
    };
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    let sword = ItemId::from_name("minecraft:iron_sword").unwrap();
    let invisibility = effect_id("minecraft:invisibility");
    let bad_omen = effect_id("minecraft:bad_omen");
    let trial_omen = effect_id("minecraft:trial_omen");
    let overworld = state.world.level;
    let mut parked: Vec<(u64, _)> = Vec::new();
    for round in 0..128_u32 {
        for connection in 1..=3u64 {
            let present = state.players.contains_key(&connection);
            if present && random() % 8 == 0 {
                if let Some(player) = state.players.remove(&connection) {
                    parked.push((connection, player));
                }
                continue;
            }
            if !present && let Some(index) = parked.iter().position(|(id, _)| *id == connection) {
                let (_, player) = parked.swap_remove(index);
                state.players.insert(connection, player);
            }
            let Some(player) = state.players.get_mut(&connection) else {
                continue;
            };
            player.pos = Vec3::new(
                (random() % 64) as f64 - 32.0,
                (random() % 200) as f64 - 60.0,
                (random() % 64) as f64 - 32.0,
            );
            player.on_ground = random() % 2 == 0;
            player.game_mode = match round % 4 {
                0 => GameMode::Spectator,
                1 => GameMode::Creative,
                _ => GameMode::Survival,
            };
            player.abilities.flying = random() % 2 == 0;
            player.level = if round % 5 == 0 {
                LevelId::NETHER
            } else {
                overworld
            };
            player.living.effects.active.clear();
            for effect in [invisibility, bad_omen, trial_omen] {
                if random() % 3 != 0 {
                    player.living.effects.active.insert(
                        effect,
                        MobEffectInstance::new(
                            effect,
                            1 + (random() % 200) as i32,
                            (random() % 3) as i32,
                        ),
                    );
                }
            }
            let items = &mut player.inventory_mut().items;
            items.set_stack(0, ItemStack::of(stone, 1));
            items.set_stack(36, ItemStack::of(sword, 1));
            items.set_stack(
                40,
                if random() % 2 == 0 {
                    ItemStack::of(stone, 1)
                } else {
                    ItemStack::EMPTY
                },
            );
        }
        let protections = state.spawn_protections();
        let old = player_snapshot_full(
            &state.players,
            &state.tracking,
            state.world.level,
            &state.block_changes.context.teams,
            &protections,
        );
        let new = state.player_facts();
        assert_eq!(old, new, "round {round}");
    }
}

/// `playShoulderEntityAmbientSound`: one draw in 200 per non-silent shoulder entity; a
/// parrot then plays its ambient at the player, a silent one draws and plays nothing.
#[test]
fn shoulder_parrots_play_their_ambient() {
    use plank_game::entity::mob::shoulder::ShoulderData;
    use plank_game::util::java_random::JavaRandom;
    use plank_protocol::packets::play::block::SoundEventRef;

    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let client = join(&mut state, &storage, &channel, "Alex");
    clear(&client);
    // No nearby mob: the imitation finds an empty list and the ambient follows.
    let ids: Vec<i32> = state
        .level_blocks()
        .context_ref()
        .entities
        .iter()
        .map(|entity| entity.base.id)
        .collect();
    for id in ids {
        plank_game::entity::remove_entity(
            &mut state.level_blocks(),
            id,
            plank_game::entity::RemovalReason::Discarded,
        );
    }
    let seed = (0..100_000)
        .find(|seed| {
            let mut random = JavaRandom::new(*seed);
            random.next_int(200) == 0 && {
                random.next_int(2);
                random.next_int(1000) != 0
            }
        })
        .unwrap();
    let now = state.game_time();
    let player = state.players.get_mut(&1).unwrap();
    player.set_shoulders(ShoulderData {
        left: Compound::new().with("id", "minecraft:parrot"),
        right: Compound::new(),
    });
    player.set_shoulder_time(now);
    state.block_changes.context.entity_random = JavaRandom::new(seed);
    state.handle_player_shoulders(1);
    let sounds: Vec<play::Sound> = packets(&client);
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    let ambient = plank_game::blocks::sign::sound_id("minecraft:entity.parrot.ambient").unwrap();
    assert_eq!(
        sounds[0].sound,
        SoundEventRef::Registry(ambient.cast_signed())
    );
    assert_eq!(sounds[0].volume, 1.0);
    assert!((0.8..1.2).contains(&sounds[0].pitch));
    // A silent parrot draws nothing and plays nothing.
    clear(&client);
    let silent = Compound::new()
        .with("id", "minecraft:parrot")
        .with("Silent", Tag::Byte(1));
    state
        .players
        .get_mut(&1)
        .unwrap()
        .set_shoulders(ShoulderData {
            left: silent,
            right: Compound::new(),
        });
    let reference = JavaRandom::new(seed);
    state.block_changes.context.entity_random = JavaRandom::new(seed);
    state.handle_player_shoulders(1);
    assert!(packets::<play::Sound>(&client).is_empty());
    assert_eq!(
        state.block_changes.context.entity_random.state(),
        reference.state(),
        "no draw for a silent shoulder entity"
    );
    // Empty shoulders cost no draw either.
    state
        .players
        .get_mut(&1)
        .unwrap()
        .set_shoulders(ShoulderData::default());
    let reference = JavaRandom::new(seed);
    state.block_changes.context.entity_random = JavaRandom::new(seed);
    state.handle_player_shoulders(1);
    assert_eq!(
        state.block_changes.context.entity_random.state(),
        reference.state(),
        "no draw for empty shoulders"
    );
}
