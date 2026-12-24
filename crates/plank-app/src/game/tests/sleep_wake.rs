//! What wakes a sleeping player and where it then stands.

use plank_game::entity::players::{HitKnockback, PlayerHit, PlayerPort};
use plank_game::living::damage::DamageSource;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::SystemChat;
use plank_types::Vec3;

use super::dimension::{all, clear};
use super::*;

/// Joins `names` at night, all at the spawn, loaded.
fn night(names: &[&str]) -> (ServerState, Arc<MemoryStorage>, Channel, Vec<Recorder>) {
    let (mut state, storage, rx) = state(2);
    let recorders = names
        .iter()
        .zip(1..)
        .map(|(name, connection)| join(&mut state, &storage, &rx, connection, name))
        .collect();
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    for (_, connection) in names.iter().zip(1..) {
        let spawn = state.players[&connection].pos();
        walk(&mut state, connection, spawn.x, spawn.y, spawn.z);
    }
    // A floor under everyone, for the stand-up spots.
    let at = feet(&state, 1);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -5..=5 {
        for z in -5..=5 {
            put(
                &mut state,
                BlockPos::new(at.x + x, at.y - 1, at.z + z),
                stone,
            );
        }
    }
    let _ = state
        .world
        .level_state
        .set_clock_total_ticks("minecraft:overworld", 18_000);
    state.tick(Instant::now());
    (state, storage, rx, recorders)
}

fn feet(state: &ServerState, connection: ConnectionId) -> BlockPos {
    let pos = state.players[&connection].pos();
    #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
    let block = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    block
}

fn put(state: &mut ServerState, pos: BlockPos, block: u16) {
    state
        .level_blocks()
        .set_block_default(pos, block, UpdateFlags::ALL);
}

fn bed(name: &str, part: &str) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(&[("facing", "north"), ("part", part), ("occupied", "false")])
        .unwrap()
}

/// The foot of a bed whose head at `head` faces north.
fn foot_of(head: BlockPos) -> BlockPos {
    BlockPos::new(head.x, head.y, head.z + 1)
}

/// Puts `connection` to sleep in a bed `dx` blocks east of where it stands.
fn sleep(state: &mut ServerState, connection: ConnectionId, dx: i32) -> BlockPos {
    let at = feet(state, connection);
    let head = BlockPos::new(at.x + dx, at.y, at.z);
    put(state, foot_of(head), bed("minecraft:red_bed", "foot"));
    put(state, head, bed("minecraft:red_bed", "head"));
    state.start_sleep(connection, head);
    assert!(state.players[&connection].sleeping().is_some());
    head
}

fn asleep(state: &ServerState, connection: ConnectionId) -> bool {
    state.players[&connection].sleeping().is_some()
}

#[test]
fn a_hit_from_another_player_wakes_the_sleeper() {
    let (mut state, _storage, _rx, _) = night(&["Alex", "Bravo"]);
    sleep(&mut state, 1, 0);
    let source = DamageSource::of("minecraft:player_attack");
    assert!(state.hurt_with_outcome(1, &source, 1.0).hurt);
    assert!(!asleep(&state, 1));
}

#[test]
fn poison_and_an_instant_effect_wake_the_sleeper() {
    let (mut state, storage, rx, _) = night(&["Alex"]);
    sleep(&mut state, 1, 0);
    state.console_command("effect give Alex minecraft:instant_damage");
    state.tick(Instant::now());
    assert!(!asleep(&state, 1), "instant damage");

    state.console_command("effect give Alex minecraft:poison 30 1");
    sleep(&mut state, 1, 0);
    for _ in 0..40 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(!asleep(&state, 1), "poison");
}

/// `Player.hurtServer` refuses before `LivingEntity.hurtServer` wakes.
#[test]
fn a_refused_hit_wakes_no_player() {
    let (mut state, _storage, _rx, _) = night(&["Alex"]);
    state.console_command("gamemode creative Alex");
    sleep(&mut state, 1, 0);
    let id = state.players[&1].entity_id();
    state.hurt_player(id, &DamageSource::of("minecraft:explosion"), 4.0);
    assert!(asleep(&state, 1));
}

/// Paper does not filter a zero-damage hit before the wake, and still refuses it after
/// (measured on the Paper 26.3 and 26.4 servers).
#[test]
fn a_zero_damage_hit_wakes_and_hurts_nobody() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, _storage, _rx, _) = night(&["Alex"]);
            sleep(&mut state, 1, 0);
            assert!(asleep(&state, 1), "{version:?}");
            let id = state.players[&1].entity_id();
            state.hurt_player(id, &DamageSource::of("minecraft:thrown"), 0.0);
            assert!(!asleep(&state, 1), "{version:?}");
            assert_eq!(state.players[&1].living().health, 20.0, "{version:?}");
        });
    }
}

/// The wake's packets come before the hurt's: animation, position, damage event.
#[test]
fn the_wake_is_sent_before_the_damage() {
    let (mut state, _storage, _rx, recorders) = night(&["Alex"]);
    sleep(&mut state, 1, 0);
    let id = state.players[&1].entity_id();
    clear(&recorders[0]);
    state.hurt_player(id, &DamageSource::of("minecraft:generic"), 1.0);
    let ids = recorders[0].packet_ids();
    let at = |wanted: i32| ids.iter().position(|id| *id == wanted).unwrap();
    assert!(at(cb::ANIMATE) < at(cb::PLAYER_POSITION), "{ids:?}");
    assert!(at(cb::PLAYER_POSITION) < at(cb::DAMAGE_EVENT), "{ids:?}");
    assert_eq!(ids.iter().filter(|id| **id == cb::ANIMATE).count(), 1);
}

/// A hurt in the entity phase announces the sleep counts at once.
#[test]
fn a_projectile_s_wake_announces_the_sleep_status() {
    let (mut state, _storage, _rx, recorders) = night(&["Alex", "Bravo", "Carl"]);
    sleep(&mut state, 1, 2);
    sleep(&mut state, 2, -2);
    let id = state.players[&2].entity_id();
    clear(&recorders[0]);
    let (mut world, mut players) = state.entity_phase_parts();
    let hit = PlayerHit {
        source: DamageSource::of("minecraft:arrow"),
        amount: 1.0,
        knockback: HitKnockback::None,
    };
    players.hurt(&mut world, id, &hit);
    drop(players);
    drop(world);
    assert!(!asleep(&state, 2));
    let status = all::<SystemChat>(&recorders[0])
        .into_iter()
        .map(|chat| format!("{:?}", chat.content))
        .find(|text| text.contains("sleep.players_sleeping"))
        .expect("announced");
    assert!(
        status.contains("\"1\"") && status.contains("\"3\""),
        "{status}"
    );
}

/// `ServerPlayer.teleportTo` wakes a sleeper before it moves it.
#[test]
fn a_teleport_command_wakes_the_sleeper() {
    let (mut state, _storage, _rx, _) = night(&["Alex"]);
    let head = sleep(&mut state, 1, 0);
    state.console_command("execute at Alex run tp Alex ~1 ~ ~");
    assert!(!asleep(&state, 1));
    assert!(!plank_game::blocks::families::state::get_bool(
        state.level_blocks().state(head),
        "occupied"
    ));
    assert_eq!(state.players[&1].pos().y, f64::from(head.y));
}

/// The stand-up yaw with the official float pi.
#[test]
fn a_woken_player_looks_back_at_the_bed_with_the_official_yaw() {
    let (mut state, _storage, _rx, _) = night(&["Alex"]);
    let head = sleep(&mut state, 1, 0);
    state.wake_player(1, true, true);
    let player = &state.players[&1];
    assert_eq!(
        player.pos(),
        Vec3::new(
            f64::from(head.x) + 1.5,
            f64::from(head.y),
            f64::from(head.z) + 0.5
        )
    );
    #[allow(clippy::excessive_precision, reason = "the official value as printed")]
    let official = 89.999_992_f32;
    assert_eq!(player.yaw(), official);
}

/// With no free spot the player stands above the bed, looking straight down it.
#[test]
fn a_wake_with_no_free_spot_stands_the_player_above_the_bed() {
    let (mut state, _storage, _rx, _) = night(&["Alex"]);
    let head = sleep(&mut state, 1, 0);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=3 {
            for y in 0..=2 {
                let at = BlockPos::new(head.x + x, head.y + y, head.z + z);
                if at != head && at != foot_of(head) {
                    put(&mut state, at, stone);
                }
            }
        }
    }
    state.wake_player(1, true, true);
    let player = &state.players[&1];
    assert_eq!(
        player.pos(),
        Vec3::new(
            f64::from(head.x) + 0.5,
            f64::from(head.y + 1) + 0.1,
            f64::from(head.z) + 0.5
        )
    );
    assert_eq!(player.yaw(), -90.0);
}

/// A straw bed breaks before the stand-up spot is searched: with nothing else around, the
/// player cannot stand on it.
#[test]
fn a_straw_bed_is_gone_before_the_player_stands_up() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut state, _storage, _rx, _) = night(&["Alex"]);
        let at = feet(&state, 1);
        let head = BlockPos::new(at.x, at.y + 10, at.z);
        put(
            &mut state,
            BlockPos::new(head.x, head.y, head.z + 1),
            bed("minecraft:straw_bed", "foot"),
        );
        put(&mut state, head, bed("minecraft:straw_bed", "head"));
        state.start_sleep(1, head);
        assert!(asleep(&state, 1));
        state.wake_player(1, true, true);
        assert_eq!(state.players[&1].pos().y, f64::from(head.y + 1) + 0.1);
    });
}
