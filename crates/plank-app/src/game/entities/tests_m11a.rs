//! The application side of M11a's mobs (design §5 TK): the pairing bundle of a zombie and a
//! cow, `/summon` and its disk round trip, a spawn egg's spawn, a player's hit on a cow
//! (`damage_event`, health), the equipment sync and `rotate_head`.

use std::time::Instant;

use plank_data::entities::entity_type_id;
use plank_game::entity::nbt::{self, Decoded};
use plank_game::entity::{EntityKind, EntityRef, RemovalReason, mob};
use plank_game::living::damage::DamageSource;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, DamageEvent, EntityDataValue, RotateHead, SetEntityData, pack_degrees,
};
use plank_types::{BlockPos, Vec3};

use super::super::ServerState;
use super::super::tests::Recorder;
use super::tests::{decode, packets, ready};

fn type_of(name: &str) -> i32 {
    i32::from(entity_type_id(name).unwrap())
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn kinds(sent: &[(i32, Vec<u8>)]) -> Vec<i32> {
    sent.iter().map(|(k, _)| *k).collect()
}

/// The player's feet.
fn feet(state: &ServerState) -> Vec3 {
    state.players[&1].pos()
}

fn summon(state: &mut ServerState, name: &str, pos: Vec3) -> i32 {
    state.summon_entity(name, pos, None).unwrap()
}

/// A zombie summoned with NBT, though empty: it rolls no weapon and no chicken to ride.
fn plain_zombie(state: &mut ServerState, pos: Vec3) -> i32 {
    state
        .summon_entity("minecraft:zombie", pos, Some(&plank_nbt::Compound::new()))
        .unwrap()
}

/// Design §5 TK, research M2.11: a summoned zombie pairs at once with `add_entity` (its head
/// yaw), its non-default data (the health, never the default mob flags), its syncable
/// attributes, and no `set_equipment` while it holds nothing.
#[test]
fn zombie_pairing_bundle() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    let id = plain_zombie(&mut state, Vec3::new(at.x + 4.0, at.y, at.z));
    let sent = packets(&recorder);
    let ks = kinds(&sent);
    let first = ks.iter().position(|k| *k == cb::BUNDLE_DELIMITER).unwrap();
    let last = ks.iter().rposition(|k| *k == cb::BUNDLE_DELIMITER).unwrap();
    assert_eq!(ks[first + 1], cb::ADD_ENTITY, "{ks:?}");
    assert_eq!(ks[first + 2], cb::SET_ENTITY_DATA, "{ks:?}");
    // Paper pairs `update_attributes` too (movement speed, spike X0); a fresh mob's map has
    // no created syncable instance yet, so the bundle ends after the data (MB's gap).
    assert!(
        last == first + 3 || ks[first + 3] == cb::UPDATE_ATTRIBUTES,
        "{ks:?}"
    );
    let add: AddEntity = decode(&sent[first + 1].1);
    assert_eq!(add.entity_id.0, id);
    assert_eq!(add.entity_type.0, type_of("minecraft:zombie"));
    let entity = state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert_eq!(add.head_yaw, pack_degrees(mob.mob.body.head_yaw));
    assert_eq!(add.yaw, pack_degrees(entity.base.yaw));
    let data: SetEntityData = decode(&sent[first + 2].1);
    let indices: Vec<u8> = data.items.iter().map(|i| i.index).collect();
    assert!(indices.contains(&9), "the health: {indices:?}");
    // The mob flags go only when they differ from the default (being left-handed is one).
    let default_flags = !mob.mob.no_ai && !mob.mob.left_handed && !mob.mob.aggressive;
    assert_eq!(
        indices.contains(&15),
        !default_flags,
        "mob flags (left-handed {}): {indices:?}",
        mob.mob.left_handed
    );
    // Spike X0: the first update repeats the data and the attributes behind a position sync.
    clear(&recorder);
    state.tick(Instant::now());
    let ks: Vec<i32> = kinds(&packets(&recorder))
        .into_iter()
        .filter(|k| [cb::ENTITY_POSITION_SYNC, cb::SET_ENTITY_DATA].contains(k))
        .collect();
    assert_eq!(ks[..2], [cb::ENTITY_POSITION_SYNC, cb::SET_ENTITY_DATA]);
}

/// A cow pairs the same way; equipment given later goes to the viewer in one
/// `set_equipment` after the entity phase, and a turned head sends `rotate_head` with its next
/// update.
#[test]
fn cow_pairing_equipment_and_head() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    let id = summon(
        &mut state,
        "minecraft:cow",
        Vec3::new(at.x + 4.0, at.y, at.z),
    );
    let ks = kinds(&packets(&recorder));
    assert!(
        ks.contains(&cb::ADD_ENTITY) && !ks.contains(&cb::SET_EQUIPMENT),
        "{ks:?}"
    );
    {
        let entity = state.block_changes.context.entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        let helmet = ItemStack::of(ItemId::from_name("minecraft:iron_helmet").unwrap(), 1);
        mob.mob.equipment.set(EquipmentSlot::Head, helmet);
        mob.mob.body.head_yaw += 45.0;
    }
    clear(&recorder);
    for _ in 0..4 {
        state.tick(Instant::now());
    }
    let sent = packets(&recorder);
    let ks = kinds(&sent);
    assert_eq!(
        ks.iter().filter(|k| **k == cb::SET_EQUIPMENT).count(),
        1,
        "{ks:?}"
    );
    let head = sent
        .iter()
        .find(|(k, _)| *k == cb::ROTATE_HEAD)
        .map(|(_, body)| decode::<RotateHead>(body))
        .expect("rotate_head");
    assert_eq!(head.entity_id.0, id);
}

/// A helmet put on a watched mob in the tick a second player comes into range reaches both,
/// with the game running and frozen (there the first viewer gets it at the thaw). A pairing
/// that records the stacks as sent must send them to every viewer.
#[test]
fn equipment_changed_as_a_second_player_comes_into_range_reaches_both() {
    use plank_protocol::packets::play;
    use plank_protocol::packets::play::entity::SetEquipment;
    use plank_types::GameProfile;

    use super::super::tests::pump;
    use super::super::{Inbound, JoinRequest};

    for frozen in [false, true] {
        let (mut state, storage, channel, alex) = ready(|_| {});
        let bob = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 2,
                profile: GameProfile::offline("Bob"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(bob.clone()),
            }),
            Instant::now(),
        );
        for _ in 0..3 {
            pump(&mut state, &storage, &channel);
            state.tick(Instant::now());
        }
        state.handle_packet(2, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
        let at = feet(&state);
        let pos = Vec3::new(at.x + 2.0, at.y, at.z);
        // A husk: the sun would wear the helmet out at random, and nothing reads a stack's
        // components in this test.
        let id = state
            .summon_entity(
                "minecraft:husk",
                pos,
                Some(&plank_nbt::Compound::new().with("NoAI", true)),
            )
            .unwrap();
        state.tick(Instant::now());
        // Out of the tracking range of the view distance, in chunks that stay sent.
        let far = format!("tp Bob {} {} {}", pos.x + 140.0, pos.y, pos.z);
        state.console_command(&far);
        for _ in 0..5 {
            pump(&mut state, &storage, &channel);
            state.tick(Instant::now());
        }
        assert!(
            packets(&bob).iter().any(|(k, _)| *k == cb::REMOVE_ENTITIES),
            "Bob lost the husk"
        );
        state.tick_rate.freeze_command(frozen);
        clear(&alex);
        clear(&bob);
        {
            let entity = state.block_changes.context.entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("not a mob");
            };
            let helmet = ItemStack::of(ItemId::from_name("minecraft:iron_helmet").unwrap(), 1);
            mob.mob.equipment.set(EquipmentSlot::Head, helmet);
        }
        state.console_command(&format!("tp Bob {} {} {}", at.x, at.y, at.z));
        state.tick(Instant::now());
        state.tick_rate.freeze_command(false);
        state.tick(Instant::now());
        for (name, recorder) in [("Alex", &alex), ("Bob", &bob)] {
            let equipment = packets(recorder)
                .iter()
                .filter(|(k, _)| *k == cb::SET_EQUIPMENT)
                .any(|(_, body)| decode::<SetEquipment>(body).entity_id.0 == id);
            assert!(equipment, "{name} sees the helmet (frozen: {frozen})");
        }
    }
}

/// `/summon` without NBT finalizes the mob and its disk form decodes back into a mob of the
/// same type and UUID.
#[test]
fn summon_round_trip() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    let id = summon(
        &mut state,
        "minecraft:skeleton",
        Vec3::new(at.x + 3.0, at.y, at.z),
    );
    let entity = state.block_changes.context.entities.get(id).unwrap();
    assert_ne!(entity.base.uuid, 0);
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    // A skeleton's `finalizeSpawn` gives it its bow.
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item(),
        ItemId::from_name("minecraft:bow").unwrap()
    );
    let disk = nbt::encode(entity).expect("a mob saves");
    let Decoded::Record(back) = nbt::decode(&disk) else {
        panic!("a mob loads back");
    };
    assert_eq!(back.base.uuid, entity.base.uuid);
    assert_eq!(back.base.type_id, type_of("minecraft:skeleton"));
    assert!(matches!(back.kind, EntityKind::Mob(_)));
}

/// A summon with NBT loads the entity at the origin and snaps it to the command position:
/// a turtle's `home_pos` falls back to the load-time block position (the origin), like
/// vanilla's `readAdditionalSaveData` before `snapTo`.
#[test]
fn summon_with_nbt_loads_at_the_origin() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    let pos = Vec3::new(at.x + 3.0, at.y, at.z);
    let nbt = plank_nbt::Compound::new().with("InLove", 600_i32);
    let id = state
        .summon_entity("minecraft:turtle", pos, Some(&nbt))
        .unwrap();
    let entity = state.block_changes.context.entities.get(id).unwrap();
    assert_eq!(entity.base.pos, pos, "snapped to the command position");
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    let plank_game::entity::mob::species::Species::Turtle(turtle) = &mob.species else {
        panic!("not a turtle");
    };
    assert_eq!(turtle.home_pos, BlockPos::new(0, 0, 0));
}

/// A spawn egg's spawn above the ground stands the mob on it, its yaw from the level random.
#[test]
fn spawn_egg_spawns_on_the_ground() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    #[allow(clippy::cast_possible_truncation, reason = "a test position")]
    let ground = BlockPos::new(
        at.x.floor() as i32 + 3,
        at.y.floor() as i32,
        at.z.floor() as i32,
    );
    {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let below = BlockPos::new(ground.x, ground.y - 1, ground.z);
        let mut world = state.level_blocks();
        world.set_block_default(below, stone, UpdateFlags::CLIENTS);
        world.set_block_default(ground, 0, UpdateFlags::CLIENTS);
    }
    let id = state
        .spawn_from_egg_with_stack(
            type_of("minecraft:cow"),
            ground,
            true,
            true,
            plank_game::entity::mob::egg_config::Egg {
                stack: &plank_items::ItemStack::EMPTY,
                may_place_nbt: false,
            },
        )
        .expect("a cow");
    let entity = state.block_changes.context.entities.get(id).unwrap();
    assert!(
        (entity.base.pos.y - at.y.floor()).abs() < 1e-9,
        "{:?}",
        entity.base.pos
    );
    assert!(kinds(&packets(&recorder)).contains(&cb::ADD_ENTITY));
}

/// A player's hit on a cow hurts it through its stored living state: `damage_event` goes to
/// the viewers, the health drops, and the cow remembers the player with its UUID.
#[test]
fn hit_on_a_cow() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    // The test level has no ground and the cow ticks (falls) now: give it a floor.
    {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        #[allow(clippy::cast_possible_truncation, reason = "a test position")]
        let below = BlockPos::new(
            (at.x + 1.5).floor() as i32,
            at.y.floor() as i32 - 1,
            at.z.floor() as i32,
        );
        state
            .level_blocks()
            .set_block_default(below, stone, UpdateFlags::CLIENTS);
    }
    let id = summon(
        &mut state,
        "minecraft:cow",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    for _ in 0..20 {
        state.tick(Instant::now());
    }
    clear(&recorder);
    state.handle_attack(1, id);
    let sent = packets(&recorder);
    let damage = sent
        .iter()
        .find(|(k, _)| *k == cb::DAMAGE_EVENT)
        .map(|(_, body)| decode::<DamageEvent>(body))
        .expect("damage_event");
    assert_eq!(damage.entity_id.0, id);
    let entity = state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert!(mob.living.health < 10.0, "{}", mob.living.health);
    let uuid = state.players[&1].uuid().as_u128();
    assert!(matches!(mob.mob.last_hurt_by_player, Some((u, 1.., _)) if u == uuid));
}

/// `Player.attack`'s `setLastHurtMob`: a player who hits a zombie remembers it, and the
/// owner's tamed wolf takes that zombie as its target (`OwnerHurtTargetGoal`).
#[allow(clippy::cast_possible_truncation, reason = "a UUID's four ints")]
#[test]
fn owner_attacked_target_is_remembered_and_the_wolf_engages() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    let uuid = state.players[&1].uuid().as_u128();
    let mut owner_nbt = plank_nbt::Compound::new();
    owner_nbt.insert(
        "Owner",
        plank_nbt::Tag::IntArray(vec![
            (uuid >> 96) as i32,
            (uuid >> 64) as i32,
            (uuid >> 32) as i32,
            uuid as i32,
        ]),
    );
    owner_nbt.insert("Tame", plank_nbt::Tag::Byte(1));
    owner_nbt.insert("PersistenceRequired", plank_nbt::Tag::Byte(1));
    // A floor under the three of them (the test level has no ground).
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    #[allow(clippy::cast_possible_truncation, reason = "a test position")]
    for dx in -2..=2 {
        state.level_blocks().set_block_default(
            BlockPos::new(
                (at.x + f64::from(dx)).floor() as i32,
                at.y.floor() as i32 - 1,
                at.z.floor() as i32,
            ),
            stone,
            UpdateFlags::CLIENTS,
        );
    }
    let wolf = state
        .summon_entity(
            "minecraft:wolf",
            Vec3::new(at.x - 1.5, at.y, at.z),
            Some(&owner_nbt),
        )
        .unwrap();
    let zombie = summon(
        &mut state,
        "minecraft:zombie",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    // Attack at once, while the zombie stands where it was summoned (it would
    // otherwise walk out of the attack's reach during the settle ticks).
    state.handle_attack(1, zombie);
    assert_eq!(
        state.players[&1]
            .living()
            .last_hurt_mob
            .map(|(target, _)| target),
        Some(EntityRef::Stored(zombie))
    );
    for _ in 0..20 {
        state.tick(Instant::now());
    }
    let entity = state.block_changes.context.entities.get(wolf).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert_eq!(mob.mob.target, Some(EntityRef::Stored(zombie)));
}

#[test]
fn hurt_credit_retries_without_dirtying_records() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    let id = summon(&mut state, "minecraft:cow", at);
    let player_id = state.players[&1].entity_id();
    let uuid = state.players[&1].uuid().as_u128();
    let mut source = DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(player_id));
    assert!(mob::living::hurt_stored(&mut state.level_blocks(), id, &source, 1.0).hurt);
    assert!(
        state
            .block_changes
            .context
            .pending_hurt_by_player
            .contains(&id)
    );

    let player = state.players.remove(&1).unwrap();
    let stamp = state.block_changes.context.entities.records_stamp();
    state.fill_last_hurt_by_player();
    assert_eq!(state.block_changes.context.entities.records_stamp(), stamp);

    let EntityKind::Mob(cow) = &mut state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .unwrap()
        .kind
    else {
        panic!("not a mob");
    };
    assert_eq!(cow.mob.last_hurt_by_player, Some((0, player_id, 100)));
    // The countdown can reach zero one tick before the tuple is cleared.
    cow.mob.last_hurt_by_player = Some((0, player_id, 0));
    state.players.insert(1, player);
    state.fill_last_hurt_by_player();
    let record = state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Mob(cow) = &record.kind else {
        panic!("not a mob");
    };
    assert_eq!(cow.mob.last_hurt_by_player, Some((uuid, player_id, 0)));
    assert!(
        state
            .block_changes
            .context
            .pending_hurt_by_player
            .is_empty()
    );
    let stamp = state.block_changes.context.entities.records_stamp();
    state.fill_last_hurt_by_player();
    assert_eq!(state.block_changes.context.entities.records_stamp(), stamp);
}

#[test]
fn hurt_credit_keeps_latest_attacker_and_round_trips() {
    let (mut state, storage, channel, _recorder) = ready(|_| {});
    let _bravo = super::projectile_view::tests::second_player(&mut state, &storage, &channel);
    let at = feet(&state);
    let id = summon(&mut state, "minecraft:cow", at);
    let alice = state.players[&1].entity_id();
    let bravo = state.players[&2].entity_id();
    let uuid = state.players[&2].uuid().as_u128();
    let mut source = DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(alice));
    assert!(mob::living::hurt_stored(&mut state.level_blocks(), id, &source, 1.0).hurt);
    source.causing = Some(EntityRef::Player(bravo));
    assert!(mob::living::hurt_stored(&mut state.level_blocks(), id, &source, 2.0).hurt);
    assert_eq!(state.block_changes.context.pending_hurt_by_player.len(), 1);

    state.fill_last_hurt_by_player();
    let record = state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Mob(cow) = &record.kind else {
        panic!("not a mob");
    };
    assert_eq!(cow.mob.last_hurt_by_player, Some((uuid, bravo, 100)));
    let saved = nbt::encode(record).unwrap();
    let Decoded::Record(decoded) = nbt::decode(&saved) else {
        panic!("not a stored record");
    };
    let EntityKind::Mob(cow) = &decoded.kind else {
        panic!("not a stored mob");
    };
    assert_eq!(cow.mob.last_hurt_by_player, Some((uuid, -1, 100)));
}

#[test]
fn hurt_credit_drops_removed_and_expired_records() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    let removed = summon(&mut state, "minecraft:cow", at);
    let expired = summon(&mut state, "minecraft:cow", at);
    let mut source = DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(state.players[&1].entity_id()));
    for id in [removed, expired] {
        assert!(mob::living::hurt_stored(&mut state.level_blocks(), id, &source, 1.0).hurt);
    }
    let context = &mut state.block_changes.context;
    context.entities.remove(removed, RemovalReason::Discarded);
    let EntityKind::Mob(cow) = &mut context.entities.get_mut(expired).unwrap().kind else {
        panic!("not a mob");
    };
    // The tick clears the tuple on expiry. A present tuple with time 0 is still resolved.
    cow.mob.last_hurt_by_player = None;
    let stamp = context.entities.records_stamp();

    state.fill_last_hurt_by_player();
    let context = &state.block_changes.context;
    assert!(context.pending_hurt_by_player.is_empty());
    assert_eq!(context.entities.records_stamp(), stamp);
}

/// A conversion's queued team move lands on the board (the new UUID joins the captured
/// team, the old one leaves it), broadcasts the ADD and REMOVE team packets like
/// `ServerScoreboard`, marks the board dirty so the saved state carries the move, and
/// empties the queue.
#[test]
fn conversion_team_transfers_land_on_the_board() {
    use plank_protocol::Decode;
    use plank_protocol::packets::play::{SetPlayerTeam, TeamMode};

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    let id = summon(&mut state, "minecraft:cow", at);
    let holder = plank_game::lockstep::java_uuid(
        state
            .block_changes
            .context
            .entities
            .get(id)
            .unwrap()
            .base
            .uuid,
    );
    state
        .scoreboard_change()
        .add_team(plank_game::scoreboard::Team::new("red"));
    state.scoreboard_change().join_team(&holder, "red");
    // The setup itself dirties the board; clear that so only the drain's marks show.
    assert!(state.scoreboard.take_changes().is_some(), "the setup saved");
    assert!(
        state.scoreboard.take_changes().is_none(),
        "clean before the drain"
    );
    let replacement = "00000000-0000-0000-0000-000000000001".to_owned();
    state
        .block_changes
        .context
        .pending_team_transfers
        .push(plank_game::scoreboard::TeamTransfer {
            from: holder.clone(),
            to: replacement.clone(),
            team: "red".to_owned(),
        });
    clear(&recorder);
    state.drain_team_transfers();
    let board = &state.scoreboard.board;
    assert_eq!(
        board
            .player_team(&replacement)
            .map(|team| team.name.as_str()),
        Some("red"),
        "the replacement joined red"
    );
    assert!(
        board.player_team(&holder).is_none(),
        "the old UUID left red"
    );
    assert!(
        state
            .block_changes
            .context
            .pending_team_transfers
            .is_empty(),
        "the queue drained"
    );
    // The saved state (what the next save writes) carries the move.
    let saved = state
        .scoreboard
        .take_changes()
        .expect("the drain dirtied the board");
    let restored = crate::game::scoreboard::read_board(&saved);
    assert_eq!(
        restored
            .player_team(&replacement)
            .map(|team| team.name.as_str()),
        Some("red"),
        "the saved board has the replacement on red"
    );
    assert!(
        restored.player_team(&holder).is_none(),
        "the saved board dropped the old UUID"
    );
    assert!(
        state.scoreboard.take_changes().is_none(),
        "clean after the save"
    );
    // Every client got ADD for the replacement and REMOVE for the old UUID, in that order.
    let sent: Vec<(TeamMode, String, Vec<String>)> = packets(&recorder)
        .into_iter()
        .filter(|(packet_id, _)| *packet_id == cb::SET_PLAYER_TEAM)
        .map(|(_, body)| {
            let mut input: &[u8] = &body;
            let packet = SetPlayerTeam::decode(&mut input).expect("a team packet");
            (
                packet.mode,
                packet.team,
                packet.players.expect("the player list"),
            )
        })
        .collect();
    assert_eq!(
        sent,
        vec![
            (TeamMode::Join, "red".to_owned(), vec![replacement.clone()]),
            (TeamMode::Leave, "red".to_owned(), vec![holder.clone()]),
        ],
        "the ADD and REMOVE broadcasts"
    );
}

/// Paper's tracker order (Moonrise's `trackerEntities`): the tracker pass updates the store's
/// entities in the order they were paired, not by id (a bred baby, paired after the orb whose
/// id is higher, sends its data after the orb's).
#[test]
fn tracker_pass_follows_the_pairing_order() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    let a = summon(
        &mut state,
        "minecraft:cow",
        Vec3::new(at.x + 2.0, at.y, at.z),
    );
    let b = summon(
        &mut state,
        "minecraft:cow",
        Vec3::new(at.x + 4.0, at.y, at.z),
    );
    assert!(a < b);
    // `a` leaves the tracker list and joins again at its end: `b` first now.
    state.entities.store_tracked.swap_remove(&a);
    state.entities.store_tracked.insert(a);
    let slot = plank_game::entity::data::index(type_of("minecraft:cow"), "DATA_HEALTH_ID")
        .expect("the health slot");
    for id in [a, b] {
        let entity = state.block_changes.context.entities.get_mut(id).unwrap();
        entity
            .base
            .data
            .set(slot, plank_game::entity::data::DataValue::Float(3.0));
    }
    clear(&recorder);
    state.tick_entity_trackers();
    let order: Vec<i32> = packets(&recorder)
        .iter()
        .filter(|(k, _)| *k == cb::SET_ENTITY_DATA)
        .map(|(_, body)| decode::<SetEntityData>(body).entity_id.0)
        .collect();
    assert_eq!(order, [b, a]);
}

/// The hand item after a mob's use (TK): a survival player's bucket becomes a milk bucket on
/// a cow, and the cow's food is used up when it falls in love.
#[test]
fn mob_use_changes_the_hand_item() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let cow = summon(
        &mut state,
        "minecraft:cow",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    let hold = |state: &mut ServerState, item: &str, count: i32| {
        let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        let player = state.players.get_mut(&1).unwrap();
        assert!(player.inventory_mut().items.set_main_hand(stack));
    };
    hold(&mut state, "minecraft:bucket", 1);
    state.handle_interact(1, cow, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        state.players[&1].main_hand_stack().item().name(),
        "minecraft:milk_bucket"
    );
    hold(&mut state, "minecraft:wheat", 3);
    state.handle_interact(1, cow, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(state.players[&1].main_hand_stack().count(), 2);
}

/// The sitting toggle of an owned, full-health wolf on its breeding cooldown does not
/// use up the beef in hand (`SUCCESS.withoutItem`); the wolf sits.
#[test]
fn sitting_toggle_with_food_keeps_the_hand_item() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let wolf = summon(
        &mut state,
        "minecraft:wolf",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    let owner = state.players[&1].uuid().as_u128();
    {
        let entity = state.block_changes.context.entities.get_mut(wolf).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        if let mob::species::Species::Wolf(data) = &mut mob.species {
            data.tame.set_owner(Some(owner));
            data.tame.tame = true;
        }
        if let Some(ageable) = &mut mob.mob.ageable {
            ageable.age = 6000;
        }
    }
    assert!(
        state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_main_hand(ItemStack::of(
                ItemId::from_name("minecraft:beef").unwrap(),
                3
            ))
    );
    state.handle_interact(1, wolf, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        3,
        "the toggle kept the beef"
    );
    let entity = state.block_changes.context.entities.get(wolf).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert!(
        matches!(&mob.species, mob::species::Species::Wolf(data) if data.tame.sitting),
        "the wolf sat"
    );
}

/// A survival player's bucket on a goat becomes a milk bucket, as on a cow.
#[test]
fn goat_milking_fills_the_bucket() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let goat = summon(
        &mut state,
        "minecraft:goat",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    assert!(
        state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_main_hand(ItemStack::of(
                ItemId::from_name("minecraft:bucket").unwrap(),
                1
            ))
    );
    state.handle_interact(1, goat, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        state.players[&1].main_hand_stack().item().name(),
        "minecraft:milk_bucket",
        "the goat filled the bucket"
    );
}

/// A survival player's hand items on a mooshroom: a bowl becomes mushroom stew
/// (suspicious stew with the stored effect for a brown mooshroom fed a flower,
/// the flower used up), a bucket becomes a milk bucket, and shears take a point
/// of damage when they shear it.
#[test]
fn mooshroom_hand_items_stew_milk_shears_flower() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let hold = |state: &mut ServerState, item: &str, count: i32| {
        let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        let player = state.players.get_mut(&1).unwrap();
        assert!(player.inventory_mut().items.set_main_hand(stack));
    };
    let hand = |state: &ServerState| state.players[&1].main_hand_stack();

    // Bowl -> mushroom stew; bucket -> milk bucket; shears take damage.
    let mooshroom = summon(
        &mut state,
        "minecraft:mooshroom",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    hold(&mut state, "minecraft:bowl", 1);
    state.handle_interact(1, mooshroom, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(hand(&state).item().name(), "minecraft:mushroom_stew");
    hold(&mut state, "minecraft:bucket", 1);
    state.handle_interact(1, mooshroom, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(hand(&state).item().name(), "minecraft:milk_bucket");
    hold(&mut state, "minecraft:shears", 1);
    state.handle_interact(1, mooshroom, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(hand(&state).damage(), 1, "the shears took one damage");

    // Brown: the flower is used up storing its effect; the next bowl gives the
    // suspicious stew carrying it; the one after is plain again.
    let brown = summon(
        &mut state,
        "minecraft:mooshroom",
        Vec3::new(at.x + 2.5, at.y, at.z),
    );
    {
        let entity = state.block_changes.context.entities.get_mut(brown).unwrap();
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let mob::species::Species::Mooshroom(data) = &mut mob.species
        {
            data.variant = mob::kinds::mooshroom::MooshroomVariant::Brown;
        }
    }
    hold(&mut state, "minecraft:dandelion", 2);
    state.handle_interact(1, brown, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(hand(&state).count(), 1, "the flower was used up");
    hold(&mut state, "minecraft:bowl", 1);
    state.handle_interact(1, brown, 0, Vec3::new(0.0, 0.5, 0.0), false);
    let stew = hand(&state);
    assert_eq!(stew.item().name(), "minecraft:suspicious_stew");
    assert!(
        stew.get(plank_items::ComponentType::SUSPICIOUS_STEW_EFFECTS)
            .is_some(),
        "the suspicious stew carries the flower's effect"
    );
    hold(&mut state, "minecraft:bowl", 1);
    state.handle_interact(1, brown, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        hand(&state).item().name(),
        "minecraft:mushroom_stew",
        "the stored effects were taken by the first bowl"
    );
}

/// A survival player's parrot seeds and cookie are used up by the parrot's interaction
/// (`usePlayerItem` on both paths); a tame parrot's sitting toggle keeps its seeds.
#[test]
fn parrot_seeds_and_cookie_are_used_up() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let hold = |state: &mut ServerState, item: &str, count: i32| {
        let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        let player = state.players.get_mut(&1).unwrap();
        assert!(player.inventory_mut().items.set_main_hand(stack));
    };
    let parrot = summon(
        &mut state,
        "minecraft:parrot",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    hold(&mut state, "minecraft:wheat_seeds", 3);
    state.handle_interact(1, parrot, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        2,
        "a taming try uses one seed stack item"
    );
    let cookie_parrot = summon(
        &mut state,
        "minecraft:parrot",
        Vec3::new(at.x + 2.5, at.y, at.z),
    );
    hold(&mut state, "minecraft:cookie", 2);
    state.handle_interact(1, cookie_parrot, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        1,
        "the poisonous cookie is used up"
    );
}

/// A survival player's flower is used up when a bee takes its effect
/// (`Bee.mobInteract`'s `usePlayerItem` before the effect); in creative the
/// flower is kept.
#[test]
fn bee_flower_use_changes_the_hand_item() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let bee = summon(
        &mut state,
        "minecraft:bee",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    let hold = |state: &mut ServerState, item: &str, count: i32| {
        let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        let player = state.players.get_mut(&1).unwrap();
        assert!(player.inventory_mut().items.set_main_hand(stack));
    };
    let has_effect = |state: &ServerState, bee: i32, effect: &str| {
        let effect = plank_game::living::effects::effect_id(effect);
        match &state
            .block_changes
            .context
            .entities
            .get(bee)
            .expect("the bee")
            .kind
        {
            EntityKind::Mob(mob) => mob.living.effects.amplifier(effect).is_some(),
            _ => panic!("not a mob"),
        }
    };
    hold(&mut state, "minecraft:wither_rose", 3);
    state.handle_interact(1, bee, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(
        has_effect(&state, bee, "minecraft:wither"),
        "the bee took the wither"
    );
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        2,
        "the wither rose was used up"
    );

    hold(&mut state, "minecraft:open_eyeblossom", 2);
    state.handle_interact(1, bee, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(
        has_effect(&state, bee, "minecraft:poison"),
        "the bee took the poison"
    );
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        1,
        "the eyeblossom was used up"
    );

    // A closed eyeblossom is not `#minecraft:bee_food`, so it neither effects nor
    // is used up: it falls through to the shared path like any other item.
    let other = summon(
        &mut state,
        "minecraft:bee",
        Vec3::new(at.x - 1.5, at.y, at.z),
    );
    hold(&mut state, "minecraft:closed_eyeblossom", 2);
    state.handle_interact(1, other, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(
        !has_effect(&state, other, "minecraft:poison"),
        "a closed eyeblossom does nothing to a bee"
    );
    assert_eq!(state.players[&1].main_hand_stack().count(), 2);

    // In creative `usePlayerItem` keeps the flower.
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Creative);
    hold(&mut state, "minecraft:wither_rose", 1);
    state.handle_interact(1, bee, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);
    assert_eq!(
        state.players[&1].main_hand_stack().item().name(),
        "minecraft:wither_rose"
    );
}

/// M11b WPS: shearing a sheep damages a survival player's shears by one and shears it; a dye
/// on another sheep is used up and colours it; a pig's carrot is used up.
#[test]
fn sheep_and_pig_uses_change_the_hand_item() {
    use plank_game::entity::mob::species::Species;
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let hold = |state: &mut ServerState, item: &str, count: i32| {
        let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        let player = state.players.get_mut(&1).unwrap();
        assert!(player.inventory_mut().items.set_main_hand(stack));
    };
    let sheep_of = |state: &ServerState, id: i32| match &state
        .block_changes
        .context
        .entities
        .get(id)
        .unwrap()
        .kind
    {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Sheep(sheep) => *sheep,
            _ => panic!("not a sheep"),
        },
        _ => panic!("not a mob"),
    };
    let sheep = summon(
        &mut state,
        "minecraft:sheep",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    hold(&mut state, "minecraft:shears", 1);
    state.handle_interact(1, sheep, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(sheep_of(&state, sheep).sheared);
    let shears = state.players[&1].main_hand_stack();
    assert_eq!(shears.item().name(), "minecraft:shears");
    assert_eq!(shears.damage(), 1);
    // A second use on the sheared sheep leaves the shears alone.
    state.handle_interact(1, sheep, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(state.players[&1].main_hand_stack().damage(), 1);

    let other = summon(
        &mut state,
        "minecraft:sheep",
        Vec3::new(at.x - 1.5, at.y, at.z),
    );
    hold(&mut state, "minecraft:red_dye", 2);
    state.handle_interact(1, other, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(sheep_of(&state, other).color, 14);
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);

    let pig = summon(
        &mut state,
        "minecraft:pig",
        Vec3::new(at.x, at.y, at.z + 1.5),
    );
    hold(&mut state, "minecraft:carrot", 3);
    state.handle_interact(1, pig, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(state.players[&1].main_hand_stack().count(), 2);
}

/// Shearing a worn item (here a pig's saddle) off a mob damages the shears by one; a second
/// use with nothing to shear leaves them alone.
#[test]
fn shearing_equipment_damages_the_shears() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = feet(&state);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Survival);
    let hold = |state: &mut ServerState, item: &str, count: i32| {
        let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        let player = state.players.get_mut(&1).unwrap();
        assert!(player.inventory_mut().items.set_main_hand(stack));
    };
    let pig = summon(
        &mut state,
        "minecraft:pig",
        Vec3::new(at.x + 1.5, at.y, at.z),
    );
    let saddled = |state: &ServerState| {
        let entity = state.block_changes.context.entities.get(pig).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob");
        };
        mob::saddle::is_saddled(mob)
    };
    hold(&mut state, "minecraft:saddle", 1);
    state.handle_interact(1, pig, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(saddled(&state), "the saddle equipped");
    hold(&mut state, "minecraft:shears", 1);
    state.handle_interact(1, pig, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(!saddled(&state), "the shears took the saddle off");
    let shears = state.players[&1].main_hand_stack();
    assert_eq!(shears.item().name(), "minecraft:shears");
    assert_eq!(shears.damage(), 1);
    // Nothing left to shear: the shears take no further damage.
    state.handle_interact(1, pig, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(state.players[&1].main_hand_stack().damage(), 1);
}

/// A glowing effect added to a stored mob reaches the client in its next `entity_data`:
/// the particle list (index 10) and the glowing bit (6) of the shared flags (index 0).
#[test]
fn mob_effect_data_syncs() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    let id = summon(
        &mut state,
        "minecraft:pillager",
        Vec3::new(at.x + 4.0, at.y, at.z),
    );
    clear(&recorder);
    {
        let mut world = state.level_blocks();
        plank_game::entity::mob::living::with_living(&mut world, id, |living, ctx| {
            let effect = plank_game::living::effects::MobEffectInstance::new(
                plank_game::living::effects::effect_id("minecraft:glowing"),
                60,
                0,
            );
            plank_game::living::effects::add_effect(living, ctx, effect);
        });
    }
    state.tick(Instant::now());
    let sent = packets(&recorder);
    let items: Vec<(u8, EntityDataValue)> = sent
        .iter()
        .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
        .flat_map(|(_, body)| decode::<SetEntityData>(body).items)
        .map(|item| (item.index, item.value))
        .collect();
    assert!(
        items.iter().any(|(index, _)| *index == 10),
        "the effect particles: {items:?}"
    );
    assert!(
        items.iter().any(|(index, value)| *index == 0
            && matches!(value, EntityDataValue::Byte(flags) if flags & 64 != 0)),
        "the glowing flag: {items:?}"
    );
}

/// A raider loaded from disk with a saved `RaidId` rejoins that raid's wave, leading it
/// again when it was its patrol leader (`Raider.readAdditionalSaveData`).
#[test]
fn m11e_a_loaded_raider_rejoins_its_saved_raid() {
    use plank_game::village::raid::RaidData;
    use plank_game::village::raid_store::RaidLevel;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.world.raids = crate::game::village::RaidsLevel::from_saved(None);
    RaidLevel::raids_mut(&mut state.world.raids)
        .unwrap()
        .put(RaidData::create(2, BlockPos::new(0, -60, 0), 2));
    let stored = plank_nbt::Compound::new()
        .with("id", "minecraft:pillager")
        .with(
            "Pos",
            plank_nbt::Tag::List(vec![
                plank_nbt::Tag::Double(0.5),
                plank_nbt::Tag::Double(-60.0),
                plank_nbt::Tag::Double(0.5),
            ]),
        )
        .with("UUID", plank_nbt::Tag::IntArray(vec![0, 0, 0, 7]))
        .with("Health", 24.0_f32)
        .with("RaidId", 2_i32)
        .with("Wave", 3_i32)
        .with("CanJoinRaid", true)
        .with("PatrolLeader", true);
    let Decoded::Record(record) = nbt::decode(&stored) else {
        panic!("the raider decodes into a record");
    };
    let uuid = record.base.uuid;
    state.world.chunks.items.adopt_records(vec![*record]);
    state.entity_lifecycle();
    let runtime = state
        .block_changes
        .context
        .raids
        .get(2)
        .expect("the raid's runtime");
    assert!(runtime.membership().contains(uuid), "the raider rejoined");
    assert_eq!(
        runtime.membership().wave_of(uuid),
        Some(3),
        "its saved wave"
    );
    assert_eq!(
        runtime.membership().leader_of_wave(3),
        Some(uuid),
        "it leads again"
    );
}

/// `Raider.readAdditionalSaveData` runs for every raider loaded, a rider too: a ravager and
/// the pillager on it both rejoin, the bar takes their health, and a patrol leader gets its
/// banner back.
#[test]
fn raiders_loaded_riding_rejoin_their_raid() {
    use plank_game::village::raid::RaidData;
    use plank_game::village::raid_store::RaidLevel;
    use plank_items::components::equippable::EquipmentSlot as Slot;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.world.raids = crate::game::village::RaidsLevel::from_saved(None);
    let mut raid = RaidData::create(2, BlockPos::new(0, -60, 0), 2);
    raid.total_health = 248.0;
    RaidLevel::raids_mut(&mut state.world.raids)
        .unwrap()
        .put(raid);
    let pos = || {
        plank_nbt::Tag::List(vec![
            plank_nbt::Tag::Double(0.5),
            plank_nbt::Tag::Double(-60.0),
            plank_nbt::Tag::Double(0.5),
        ])
    };
    let raider = |id: &str, uuid: i32, health: f32| {
        plank_nbt::Compound::new()
            .with("id", id)
            .with("Pos", pos())
            .with("UUID", plank_nbt::Tag::IntArray(vec![0, 0, 0, uuid]))
            .with("Health", health)
            .with("RaidId", 2_i32)
            .with("Wave", 5_i32)
            .with("CanJoinRaid", true)
    };
    let rider = raider("minecraft:pillager", 8, 24.0).with("PatrolLeader", true);
    let stored = raider("minecraft:ravager", 7, 100.0).with(
        "Passengers",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(rider)]),
    );
    let Decoded::Record(record) = nbt::decode(&stored) else {
        panic!("the ravager decodes into a record");
    };
    state.world.chunks.items.adopt_records(vec![*record]);
    state.entity_lifecycle();
    let runtime = state
        .block_changes
        .context
        .raids
        .get(2)
        .expect("the raid's runtime");
    assert_eq!(runtime.membership().len(), 2, "the rider rejoined too");
    let progress = runtime.boss_bar().progress();
    assert!((progress - 0.5).abs() < 1e-6, "124 of 248: {progress}");
    let entities = &state.block_changes.context.entities;
    let leader = entities
        .iter()
        .find(|entity| {
            matches!(&entity.kind, EntityKind::Mob(mob) if mob.species.raider().is_some_and(|r| r.patrol_leader))
        })
        .expect("the leader");
    let EntityKind::Mob(mob) = &leader.kind else {
        panic!("a mob");
    };
    assert_eq!(
        mob.mob.equipment.get(Slot::Head).item().name(),
        "minecraft:white_banner"
    );
}

/// A raider loaded with the `RaidId` of a raid that is gone has no raid (`raids.get` gives
/// none), so it may join another.
#[test]
fn a_loaded_raider_forgets_a_raid_that_is_gone() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.world.raids = crate::game::village::RaidsLevel::from_saved(None);
    let stored = plank_nbt::Compound::new()
        .with("id", "minecraft:pillager")
        .with(
            "Pos",
            plank_nbt::Tag::List(vec![
                plank_nbt::Tag::Double(0.5),
                plank_nbt::Tag::Double(-60.0),
                plank_nbt::Tag::Double(0.5),
            ]),
        )
        .with("UUID", plank_nbt::Tag::IntArray(vec![0, 0, 0, 7]))
        .with("Health", 24.0_f32)
        .with("RaidId", 9_i32)
        .with("CanJoinRaid", true);
    let Decoded::Record(record) = nbt::decode(&stored) else {
        panic!("the raider decodes into a record");
    };
    let uuid = record.base.uuid;
    state.world.chunks.items.adopt_records(vec![*record]);
    state.entity_lifecycle();
    let entities = &state.block_changes.context.entities;
    let entity = entities
        .id_of_uuid(uuid)
        .and_then(|id| entities.get(id))
        .expect("the raider");
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a mob");
    };
    assert_eq!(mob.species.raider().and_then(|raider| raider.raid), None);
    assert!(state.block_changes.context.raids.get(9).is_none());
}

/// A raid on a village spawns its first wave of live raiders (M11e): the raid's cooldown runs
/// out, the horn sounds and the raiders stand in the level.
#[test]
fn m11e_a_raid_spawns_its_first_wave_of_live_raiders() {
    use plank_game::village::raid_store::RaidLevel;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.world.raids = crate::game::village::RaidsLevel::from_saved(None);
    let bell = BlockPos::new(0, -60, -2);
    {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let mut world = state.level_blocks();
        for x in -30..30 {
            for z in -30..30 {
                world.set_block_default(BlockPos::new(x, -61, z), stone, UpdateFlags::CLIENTS);
            }
        }
    }
    {
        let state_id = plank_data::blocks::default_state("minecraft:bell").unwrap();
        let mut world = state.level_blocks();
        world.set_block_default(bell, state_id, UpdateFlags::CLIENTS);
    }
    assert!(state.world.chunks.poi.acquire_meeting(bell, 8, 1).is_some());
    assert!(state.set_difficulty(plank_types::Difficulty::Hard, true));
    for i in 0..6 {
        let at = Vec3::new(f64::from(i) - 2.5, -60.0, 1.5);
        state.summon_entity("minecraft:villager", at, None).unwrap();
    }
    state
        .with_living(1, |living, ctx| {
            let instance = plank_game::living::effects::MobEffectInstance::new(
                plank_game::living::effects::effect_id("minecraft:bad_omen"),
                1_000_000,
                0,
            );
            plank_game::living::effects::add_effect(living, ctx, instance)
        })
        .unwrap();
    for _ in 0..1500 {
        state.tick(Instant::now());
    }
    let raid = RaidLevel::raids(&state.world.raids)
        .unwrap()
        .get(1)
        .cloned();
    let raiders = state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|entity| {
            matches!(
                plank_game::entity::types::type_name(entity.base.type_id),
                Some("minecraft:pillager" | "minecraft:vindicator" | "minecraft:witch")
            )
        })
        .count();
    assert!(raiders > 0, "no raiders; the raid is {raid:?}");
}

/// At night an idle zombie walks into a village, to an occupied point of interest
/// (`MoveThroughVillageGoal`).
#[test]
fn an_idle_zombie_walks_to_a_village_at_night() {
    use plank_game::village::poi::PoiKind;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Spectator);
    state.console_command("time set midnight");
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    {
        let mut world = state.level_blocks();
        for x in -20..=20 {
            for z in -8..=8 {
                world.set_block_default(BlockPos::new(x, -61, z), stone, UpdateFlags::ALL);
            }
        }
    }
    let poi = BlockPos::new(12, -60, 0);
    let manager = state.world.chunks.poi.manager_mut();
    manager.add(poi, PoiKind::Home);
    manager.take(|_| true, |_, _| true, poi, 1, 0);
    // 16 blocks west: further than one stroll (10) reaches from the point of interest, near
    // enough that the goal's ten random land positions (15 around) hold one within 10 of it.
    let id = plain_zombie(&mut state, Vec3::new(-3.5, -60.0, 0.5));
    let mut closest = f64::MAX;
    for _ in 0..600 {
        state.tick(Instant::now());
        let pos = state
            .block_changes
            .context
            .entities
            .get(id)
            .unwrap()
            .base
            .pos;
        closest = closest.min((pos.x - 12.5).hypot(pos.z - 0.5));
    }
    assert!(closest < 6.0, "the zombie came no closer than {closest}");
}

/// A level looks for a fed dolphin's treasure with the generator: the nearest structure of
/// `#minecraft:dolphin_located` within 50 chunks, without claiming it.
#[test]
fn the_dolphin_treasure_is_the_nearest_dolphin_located_structure() {
    struct Treasure;

    impl plank_ports::ChunkGenerator for Treasure {
        fn generate(
            &self,
            _pos: plank_types::ChunkPos,
            _dimension: &'static plank_data::dimension::DimensionType,
        ) -> plank_world::Chunk {
            panic!("the search generates no chunks")
        }

        fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
            64
        }

        fn sea_level(&self) -> i32 {
            63
        }

        fn locate_map_structure(
            &self,
            structures: &[plank_types::Identifier],
            origin: BlockPos,
            radius: i32,
            create_reference: bool,
        ) -> Option<BlockPos> {
            let names: Vec<String> = structures.iter().map(ToString::to_string).collect();
            assert!(
                names.iter().any(|name| name == "minecraft:shipwreck"),
                "{names:?}"
            );
            assert!(
                names
                    .iter()
                    .all(|name| name.contains("shipwreck") || name.contains("ocean_ruin")),
                "{names:?}"
            );
            assert_eq!((radius, create_reference), (50, false));
            Some(BlockPos::new(origin.x + 400, 0, origin.z))
        }
    }

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.world.generator = std::sync::Arc::new(Treasure);
    let found = state
        .level_blocks()
        .find_nearest_dolphin_structure(BlockPos::new(1, 2, 3));
    assert_eq!(found, Some(BlockPos::new(401, 0, 3)));
}

/// A warden that a shrieker calls up pairs as emerging: the `add_entity` data is 1 and the
/// pose is in its synched values. Once it stands, a later pairing says 0.
#[test]
fn an_emerging_warden_pairs_as_emerging() {
    use plank_game::entity::data::DataValue;
    use plank_game::entity::mob::kinds::warden::{self, WardenPose};
    use plank_game::entity::mob::spawn::{self, SpawnGroupData};
    use plank_game::hooks::SpawnReason;

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = feet(&state);
    clear(&recorder);
    let warden_type = type_of("minecraft:warden");
    let id = {
        let mut world = state.level_blocks();
        let pos = Vec3::new(at.x + 4.0, at.y, at.z);
        let mut entity = spawn::create(&mut world, warden_type, pos);
        entity.base.id = world.context().entity_ids.next();
        spawn::finalize_spawn(
            &mut world,
            &mut entity,
            SpawnReason::Triggered,
            &mut SpawnGroupData::default(),
        );
        spawn::add_mob(&mut world, entity, SpawnReason::Triggered).unwrap()
    };
    state.push_chunk_levels();
    state.drain_entity_events();
    let added: AddEntity = packets(&recorder)
        .iter()
        .find(|(kind, _)| *kind == cb::ADD_ENTITY)
        .map(|(_, body)| decode(body))
        .expect("the warden pairs");
    assert_eq!(added.data.0, 1, "emerging");
    let pose = plank_game::entity::data::index(warden_type, "DATA_POSE").unwrap();
    let spawn_data = |state: &ServerState| {
        let entity = state.block_changes.context.entities.get(id).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob");
        };
        let view = super::mob_view::view(entity, mob, 16).unwrap();
        (view.pairing.spawn_data, entity.base.data.get(pose).cloned())
    };
    assert_eq!(spawn_data(&state), (Some(1), Some(DataValue::Int(13))));
    // A dying warden's pose has changed: `hasPose(EMERGING)` is false by then.
    {
        let entity = state.block_changes.context.entities.get_mut(id).unwrap();
        entity.base.data.set(pose, DataValue::Int(7));
    }
    assert_eq!(spawn_data(&state).0, Some(0), "dying");
    {
        let entity = state.block_changes.context.entities.get_mut(id).unwrap();
        entity.base.data.set(pose, DataValue::Int(13));
    }
    {
        let mut world = state.level_blocks();
        let mut players = plank_game::entity::players::NoPlayers;
        let mut cx = plank_game::entity::mob::MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        warden::set_pose(&mut cx, WardenPose::Standing);
    }
    assert_eq!(spawn_data(&state), (Some(0), None));
}
