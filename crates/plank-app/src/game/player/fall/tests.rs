//! The impulse context in the fall checks (M10b design B29): the impact caps a landing's fall,
//! the landing and the on-ground moves reset the context by the grace rules.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::time::Instant;

use plank_game::living::impulse::IMPACT_GRACE;
use plank_ports::{JoinRequest, SpawnPoint, WorldInfo};
use plank_protocol::packets::play;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Difficulty, GameProfile, Vec3};

use super::super::super::ServerState;
use super::super::super::tests::{Recorder, pump, state_with};
use crate::Inbound;

fn world() -> WorldInfo {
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

fn send(state: &mut ServerState, packet: play::Serverbound) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet,
        },
        Instant::now(),
    );
}

/// A joined player standing at the spawn, its chunks loaded; returns the spawn position.
fn joined() -> (ServerState, Vec3) {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            address: None,
            sink: Box::new(Recorder::default()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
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
    (state, spawn)
}

fn move_to(state: &mut ServerState, spawn: Vec3, y: f64, on_ground: bool) {
    let flags = if on_ground {
        play::move_flags::ON_GROUND
    } else {
        0
    };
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
}

/// Climbs 10 blocks in the air (2 per move), then falls back to the spawn one block per move,
/// landing on the last.
fn fall_ten(state: &mut ServerState, spawn: Vec3, before_falling: impl FnOnce(&mut ServerState)) {
    for step in 1..=5 {
        move_to(state, spawn, spawn.y + 2.0 * f64::from(step), false);
    }
    before_falling(state);
    for step in (0..10).rev() {
        move_to(state, spawn, spawn.y + f64::from(step), step == 0);
    }
}

fn set_impulse(state: &mut ServerState, impact: Vec3, grace: i32) {
    state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .impulse
        .set(impact, grace);
}

/// B29: without an impulse a 10-block fall deals 7; with an impact 6 blocks above the landing
/// the fall counts 6 (3 damage), and the damage resets the context.
#[test]
fn impulse_caps_fall_to_impact_y() {
    let (mut state, spawn) = joined();
    fall_ten(&mut state, spawn, |_| {});
    assert_eq!(state.players[&1].living().health, 13.0);

    let (mut state, spawn) = joined();
    let impact = Vec3::new(spawn.x, spawn.y + 6.0, spawn.z);
    fall_ten(&mut state, spawn, |state| {
        set_impulse(state, impact, IMPACT_GRACE);
    });
    assert_eq!(state.players[&1].living().health, 17.0);
    assert_eq!(state.players[&1].living().impulse.impact, None);
}

/// B29: landing at or above the impact resets the context without damage; landing below it
/// keeps the context while the grace lasts (no damage within the cap) and an on-ground move
/// resets it once the grace is 0.
#[test]
fn impulse_grace_and_reset() {
    // Landing at the impact's height.
    let (mut state, spawn) = joined();
    fall_ten(&mut state, spawn, |state| {
        set_impulse(state, spawn, IMPACT_GRACE);
    });
    assert_eq!(state.players[&1].living().health, 20.0);
    assert_eq!(state.players[&1].living().impulse.impact, None);

    // Landing 2 below the impact with grace: the fall counts 2 (harmless), the context stays.
    let (mut state, spawn) = joined();
    let impact = Vec3::new(spawn.x, spawn.y + 2.0, spawn.z);
    fall_ten(&mut state, spawn, |state| {
        set_impulse(state, impact, IMPACT_GRACE);
    });
    assert_eq!(state.players[&1].living().health, 20.0);
    assert_eq!(state.players[&1].living().impulse.impact, Some(impact));
    // Standing moves keep it while the grace lasts, then reset it.
    move_to(&mut state, spawn, spawn.y, true);
    assert_eq!(state.players[&1].living().impulse.impact, Some(impact));
    state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .impulse
        .grace = 0;
    move_to(&mut state, spawn, spawn.y, true);
    assert_eq!(state.players[&1].living().impulse.impact, None);

    // The same landing with the grace spent resets at once (and still counts the cap).
    let (mut state, spawn) = joined();
    fall_ten(&mut state, spawn, |state| {
        set_impulse(state, impact, 0);
    });
    assert_eq!(state.players[&1].living().health, 20.0);
    assert_eq!(state.players[&1].living().impulse.impact, None);
}

/// `handleMovePlayer`: an upward move resets the fall distance (the climb of a vine): five
/// blocks of fall, a step up, then six more blocks deal 3, not the 7 of the 11 in all.
#[test]
fn an_upward_move_resets_the_fall_distance() {
    let (mut state, spawn) = joined();
    for step in 1..=6 {
        move_to(&mut state, spawn, spawn.y + f64::from(step), false);
    }
    // Falls 5 (6 -> 1) in the air, climbs back to 6 and falls 6 onto the floor.
    move_to(&mut state, spawn, spawn.y + 1.0, false);
    move_to(&mut state, spawn, spawn.y + 6.0, false);
    for step in (0..6).rev() {
        move_to(&mut state, spawn, spawn.y + f64::from(step), step == 0);
    }
    assert_eq!(state.players[&1].living().health, 17.0);
}

/// 26.4 keeps the touched-water mark across the packets of one tick: the first packet falls
/// through water (the fall zeroes even though it ends below it) and the second lands beside it
/// without damage; the next base tick clears the mark. 26.3 has no mark and the fall hurts.
#[test]
fn a_water_mark_lasts_until_the_next_base_tick_in_26_4() {
    use plank_data::GameVersion;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let (mut state, spawn) = joined();
            state.handle(
                Inbound::Console {
                    line: "setblock 0 -58 0 minecraft:water".to_owned(),
                },
                Instant::now(),
            );
            for step in 1..=11 {
                move_to(&mut state, spawn, spawn.y + f64::from(step) * 0.5, false);
            }
            // Packet 1: a 5.4-block fall through the water, ending below it (not in it).
            move_to(&mut state, spawn, spawn.y + 0.1, false);
            assert_eq!(
                state.players[&1].living().touched_water,
                version == GameVersion::V26_4
            );
            // Packet 2: lands.
            move_to(&mut state, spawn, spawn.y, true);
            assert_eq!(
                state.players[&1].living().health,
                if version == GameVersion::V26_4 {
                    20.0
                } else {
                    18.0
                },
                "{version:?}"
            );
            if version == GameVersion::V26_4 {
                // The water would flow onto the player; remove it before the base tick.
                state.handle(
                    Inbound::Console {
                        line: "setblock 0 -58 0 minecraft:air".to_owned(),
                    },
                    Instant::now(),
                );
                state.tick(Instant::now());
                assert!(!state.players[&1].living().touched_water);
            }
        });
    }
}

/// Lava's fall multiplier is 0.5, not 0: a fall through a lava block that ends outside it
/// hurts the same in both versions (no zeroing).
#[test]
fn a_fast_fall_through_lava_keeps_the_fall() {
    use plank_data::GameVersion;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let (mut state, spawn) = joined();
            state.handle(
                Inbound::Console {
                    line: "setblock 0 -58 0 minecraft:lava".to_owned(),
                },
                Instant::now(),
            );
            for step in 1..=11 {
                move_to(&mut state, spawn, spawn.y + f64::from(step) * 0.5, false);
            }
            move_to(&mut state, spawn, spawn.y + 0.1, false);
            move_to(&mut state, spawn, spawn.y, true);
            assert_eq!(state.players[&1].living().health, 18.0, "{version:?}");
            assert!(!state.players[&1].living().touched_water, "{version:?}");
        });
    }
}

/// 26.4 `ServerPlayer.fallDamageResettingHack`: a descending client move whose path crosses a
/// `#fall_damage_resetting` block resets the fall distance; 26.3 keeps the whole fall.
#[test]
fn a_fall_path_through_a_resetting_block_resets_only_in_26_4() {
    use plank_data::GameVersion;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let (mut state, spawn) = joined();
            state.handle(
                Inbound::Console {
                    line: "setblock 0 -58 0 minecraft:ladder".to_owned(),
                },
                Instant::now(),
            );
            for step in 1..=11 {
                move_to(&mut state, spawn, spawn.y + f64::from(step) * 0.5, false);
            }
            // Falls from -54.5: the -56.5 -> -57.5 move enters the ladder's block (-58..-57).
            let mut y = spawn.y + 5.5;
            while y > spawn.y {
                let next = (y - 1.0).max(spawn.y);
                move_to(&mut state, spawn, next, next <= spawn.y);
                y = next;
            }
            // 5.5 blocks of fall: 2 damage, none when the ladder reset it at -57.5.
            let health = state.players[&1].living().health;
            assert_eq!(
                health,
                if version == GameVersion::V26_4 {
                    20.0
                } else {
                    18.0
                },
                "{version:?}"
            );
        });
    }
}
