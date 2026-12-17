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

/// 26.4 `EntityFluidInteraction`: a fast fall through one block of water costs no damage even
/// when the player leaves it (the mark, not the end state); lava's multiplier is 0.5, so it
/// does not zero the fall. 26.3 keeps the fall.
#[test]
fn a_fast_fall_through_water_is_soft_only_in_26_4() {
    use plank_data::GameVersion;

    let health = |fluid: &str, version: GameVersion| {
        plank_data::game_data::with_version(version, || {
            let (mut state, spawn) = joined();
            state.handle(
                Inbound::Console {
                    line: format!("setblock 0 -58 0 minecraft:{fluid}"),
                },
                Instant::now(),
            );
            for step in 1..=11 {
                move_to(&mut state, spawn, spawn.y + f64::from(step) * 0.5, false);
            }
            move_to(&mut state, spawn, spawn.y, true);
            state.players[&1].living().health
        })
    };
    // 5.5 blocks of fall: 2 damage; the water touched on the way zeroes it in 26.4.
    assert_eq!(health("water", GameVersion::V26_3), 18.0);
    assert_eq!(health("water", GameVersion::V26_4), 20.0);
    // Lava is not 0: the player ends outside it, so both keep the 2 damage.
    assert_eq!(health("lava", GameVersion::V26_3), 18.0);
    assert_eq!(health("lava", GameVersion::V26_4), 18.0);
}

/// The official reads the player's box at the end of EACH move of a batch, not at the batch's
/// last position: the first move's walk sees a ladder the final box would miss.
#[test]
fn each_move_uses_its_own_end_box() {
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
            for step in 1..=9 {
                move_to(&mut state, spawn, spawn.y + f64::from(step) * 0.5, false);
            }
            // 2.5 blocks of fall before the batch.
            move_to(&mut state, spawn, spawn.y + 2.0, false);
            // Two moves in one batch: the first ends at -59, its box (1.8 tall) overlapping
            // the ladder at -58; the batch's final box at -60 does not.
            {
                let moves = &mut state
                    .players
                    .get_mut(&1)
                    .unwrap()
                    .movement
                    .vitals
                    .fall_moves;
                moves.push((
                    Vec3::new(spawn.x, spawn.y + 2.0, spawn.z),
                    Vec3::new(spawn.x, spawn.y + 1.0, spawn.z),
                    false,
                    false,
                    false,
                ));
                moves.push((
                    Vec3::new(spawn.x, spawn.y + 1.0, spawn.z),
                    Vec3::new(spawn.x, spawn.y, spawn.z),
                    false,
                    true,
                    false,
                ));
            }
            state.after_move_packet(1);
            // 4.5 blocks in all: one damage, none when the ladder reset at the first move.
            let health = state.players[&1].living().health;
            assert_eq!(
                health,
                if version == GameVersion::V26_4 {
                    20.0
                } else {
                    19.0
                },
                "{version:?}"
            );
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
