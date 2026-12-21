//! The impulse context in the fall checks (M10b design B29): the impact caps a landing's fall,
//! the landing and the on-ground moves reset the context by the grace rules.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "exact values in tests; test positions are small"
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
            latency_ms: 0,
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

/// Sneaking onto slime calls no fall damage at all (26.3 and 26.4 `SlimeBlock.fallOn` only
/// calls `causeFallDamage` when not suppressing bounce): no damage, no fall statistic and
/// the impulse context untouched. Powder snow's `fallOn` likewise calls nothing (only its
/// landing sound), so neither counts the statistic nor touches the impulse cap.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the spawn point is near the origin"
)]
fn sneaking_on_slime_and_powder_snow_do_not_count_the_fall() {
    for (block, sneak) in [
        ("minecraft:slime_block", true),
        ("minecraft:powder_snow", false),
    ] {
        let (mut state, spawn) = joined();
        state.handle(
            Inbound::Console {
                line: format!(
                    "setblock {} {} {} {block}",
                    spawn.x.floor() as i32,
                    spawn.y.floor() as i32 - 1,
                    spawn.z.floor() as i32
                ),
            },
            Instant::now(),
        );
        if sneak {
            state.tracking.set_shift_key(1, true);
            state.tick(Instant::now());
        }
        // The grace is live, so the on-ground try-reset after the move cannot clear
        // the context either: only a `causeFallDamage` call could touch it here.
        fall_ten(&mut state, spawn, |state| {
            set_impulse(state, spawn, IMPACT_GRACE);
        });
        assert_eq!(
            state.players[&1].living().health,
            20.0,
            "{block}: no fall damage"
        );
        assert_eq!(fall_stat(&state), 0, "{block}: no fall statistic");
        assert_eq!(
            state.players[&1].living().impulse.impact,
            Some(spawn),
            "{block}: the impulse context is untouched"
        );
    }
}

/// The lava halving of the fall runs on the previous tick's fluid state, not on the landing
/// move's end position: a fall that enters one-deep lava and lands in the same move counts
/// whole in both versions (26.3's per-tick halving is the tick's, not the move's; 26.4's
/// multiplier reads the last fluid update). One-deep water likewise only saves the fall in
/// 26.4 (touched while moving); in 26.3 the previous tick's water state decides.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the spawn point is near the origin"
)]
fn lava_entered_by_the_landing_move_does_not_halve_the_fall() {
    use plank_data::GameVersion;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let (mut state, spawn) = joined();
            state.handle(
                Inbound::Console {
                    line: format!(
                        "setblock {} {} {} minecraft:lava",
                        spawn.x.floor() as i32,
                        spawn.y.floor() as i32,
                        spawn.z.floor() as i32
                    ),
                },
                Instant::now(),
            );
            fall_ten(&mut state, spawn, |_| {});
            assert_eq!(
                state.players[&1].living().health,
                13.0,
                "{version:?}: the whole 10-block fall counts"
            );

            let (mut state, spawn) = joined();
            state.handle(
                Inbound::Console {
                    line: format!(
                        "setblock {} {} {} minecraft:water",
                        spawn.x.floor() as i32,
                        spawn.y.floor() as i32,
                        spawn.z.floor() as i32
                    ),
                },
                Instant::now(),
            );
            fall_ten(&mut state, spawn, |_| {});
            assert_eq!(
                state.players[&1].living().health,
                if version == GameVersion::V26_4 {
                    20.0
                } else {
                    13.0
                },
                "{version:?}: one-deep water on the landing move"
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

/// The health of the stored mob `id`.
fn mob_health(state: &ServerState, id: i32) -> f32 {
    match &state.block_changes.context.entities.get(id).unwrap().kind {
        plank_game::entity::EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    }
}

/// A ridden vehicle's fall runs once: 26.3 inside the packet move, 26.4 in
/// `handleMoveVehicle` (the block effects pass skips a client-controlled entity). The horse
/// takes its fall damage and the rider theirs (`causeFallDamage` propagates to passengers);
/// a 5-block fall is 2 damage, a doubled step would be 4.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the spawn point is near the origin"
)]
fn a_ridden_vehicle_landing_hurts_the_horse_and_the_rider_once() {
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let (mut state, spawn) = joined();
            // A stone floor under the horse (the spawn point need not have one).
            state.handle(
                Inbound::Console {
                    line: format!(
                        "setblock {} {} {} minecraft:stone",
                        spawn.x.floor() as i32,
                        spawn.y.floor() as i32 - 1,
                        spawn.z.floor() as i32
                    ),
                },
                Instant::now(),
            );
            // The horse 9 blocks above the ground under the player; the client moves it down
            // onto it (a horse's safe fall distance is 6).
            let at = Vec3::new(spawn.x, spawn.y + 9.0, spawn.z);
            let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
            // A saddle makes the player its controller (getControllingPassenger).
            if let plank_game::entity::EntityKind::Mob(mob) = &mut state
                .block_changes
                .context
                .entities
                .get_mut(horse)
                .unwrap()
                .kind
            {
                mob.mob.equipment.set(
                    plank_items::components::equippable::EquipmentSlot::Saddle,
                    plank_items::ItemStack::of(
                        plank_items::ItemId::from_name("minecraft:saddle").unwrap(),
                        1,
                    ),
                );
            }
            {
                // Mount without the teleport side effects of the full mount path.
                let player = state.players[&1].entity_id();
                state
                    .block_changes
                    .context
                    .entities
                    .get_mut(horse)
                    .unwrap()
                    .base
                    .passenger_ids
                    .push(player);
                state.players.get_mut(&1).unwrap().set_vehicle(Some(horse));
            }
            let horse_before = mob_health(&state, horse);
            let player_before = state.players[&1].living().health;
            send(
                &mut state,
                play::Serverbound::MoveVehicle(play::MoveVehicle {
                    x: at.x,
                    y: at.y - 9.0,
                    z: at.z,
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: true,
                }),
            );
            // 26.3's packet move ends exactly on the floor (no vertical collision): its tick
            // lands it. 26.4 lands it on the packet (the pass skips the vehicle).
            for _ in 0..3 {
                state.tick(std::time::Instant::now());
            }
            let horse_after = mob_health(&state, horse);
            let player_after = state.players[&1].living().health;
            assert!(
                horse_after < horse_before,
                "{version:?}: {horse_before} -> {horse_after}"
            );
            assert!(
                player_after < player_before,
                "{version:?}: {player_before} -> {player_after}"
            );
            assert_eq!(player_before - player_after, 6.0, "{version:?}");
        });
    }
}

/// A saddled horse nine blocks above the ground under the player, the player riding it.
/// Returns the horse and its position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the spawn point is near the origin"
)]
fn ridden_horse(state: &mut ServerState, spawn: Vec3) -> (i32, Vec3) {
    state.handle(
        Inbound::Console {
            line: format!(
                "setblock {} {} {} minecraft:stone",
                spawn.x.floor() as i32,
                spawn.y.floor() as i32 - 1,
                spawn.z.floor() as i32
            ),
        },
        Instant::now(),
    );
    let at = Vec3::new(spawn.x, spawn.y + 9.0, spawn.z);
    let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
    if let plank_game::entity::EntityKind::Mob(mob) = &mut state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap()
        .kind
    {
        mob.mob.equipment.set(
            plank_items::components::equippable::EquipmentSlot::Saddle,
            plank_items::ItemStack::of(
                plank_items::ItemId::from_name("minecraft:saddle").unwrap(),
                1,
            ),
        );
    }
    let player = state.players[&1].entity_id();
    state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap()
        .base
        .passenger_ids
        .push(player);
    state.players.get_mut(&1).unwrap().set_vehicle(Some(horse));
    (horse, at)
}

/// The client moves the horse down onto the floor.
fn move_horse_down(state: &mut ServerState, at: Vec3) {
    send(
        state,
        play::Serverbound::MoveVehicle(play::MoveVehicle {
            x: at.x,
            y: at.y - 9.0,
            z: at.z,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        }),
    );
}

/// The fall statistic of the player on connection 1.
fn fall_stat(state: &ServerState) -> i32 {
    let key = plank_game::stat::StatKey::custom(plank_game::award::stat::FALL_ONE_CM);
    state.players[&1].stats().get(&key)
}

/// P6: the rider's fall is the player's own rule - a 9-block fall is 6 damage and 900
/// centimetres of statistic.
#[test]
fn a_rider_fall_uses_the_player_rule() {
    let (mut state, spawn) = joined();
    let (_, at) = ridden_horse(&mut state, spawn);
    let before = state.players[&1].living().health;
    move_horse_down(&mut state, at);
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(before - state.players[&1].living().health, 6.0);
    assert_eq!(fall_stat(&state), 900);
}

/// P6: `Player.causeFallDamage`'s mayfly refusal - a creative rider takes nothing and
/// counts no statistic.
#[test]
fn a_creative_rider_takes_no_fall_damage() {
    let (mut state, spawn) = joined();
    state.players.get_mut(&1).unwrap().abilities.may_fly = true;
    let (_, at) = ridden_horse(&mut state, spawn);
    let before = state.players[&1].living().health;
    move_horse_down(&mut state, at);
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(state.players[&1].living().health, before);
    assert_eq!(fall_stat(&state), 0);
}

/// P6: the rider's fall goes through the player's impulse context - an impact 6 above the
/// landing caps 9 to 6 (3 damage) and the damage resets the context.
#[test]
fn a_rider_fall_is_capped_by_the_impulse() {
    let (mut state, spawn) = joined();
    let (_, at) = ridden_horse(&mut state, spawn);
    let impact = Vec3::new(spawn.x, spawn.y + 6.0, spawn.z);
    set_impulse(&mut state, impact, IMPACT_GRACE);
    let before = state.players[&1].living().health;
    move_horse_down(&mut state, at);
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(before - state.players[&1].living().health, 3.0);
    assert_eq!(state.players[&1].living().impulse.impact, None);
}

/// A landing runs the location-based enchantment effects (`checkFallDamage`'s
/// `onChangedBlock`), even inside the same block: a Frost Walker player who jumps in
/// place refreezes the water beside the landing spot.
#[test]
fn landing_refreezes_frost_walker_water() {
    use std::collections::BTreeMap;

    use plank_game::world::BlockWorld;
    use plank_items::components::records::Enchantments;
    use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let (mut state, spawn) = joined();
    let bx = spawn.x.floor() as i32;
    let by = spawn.y.floor() as i32;
    let bz = spawn.z.floor() as i32;
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    let pond = BlockPos::new(bx + 2, by - 1, bz);
    state
        .level_blocks()
        .set_block_default(pond, water, plank_game::world::flags::UpdateFlags::ALL);
    // Frost Walker II boots on the feet.
    let mut boots = ItemStack::of(ItemId::from_name("minecraft:diamond_boots").unwrap(), 1);
    let levels: BTreeMap<Ref<EnchantmentRegistry>, i32> =
        [(Ref::from_name("minecraft:frost_walker").unwrap(), 2)]
            .into_iter()
            .collect();
    boots.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(std::sync::Arc::new(Enchantments { levels })),
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(36, boots);
    // Jump in place and land in the same block.
    move_to(&mut state, spawn, spawn.y + 1.0, false);
    move_to(&mut state, spawn, spawn.y, true);
    let frosted = plank_data::blocks::default_state("minecraft:frosted_ice").unwrap();
    assert_eq!(
        state.level_blocks().state(pond),
        frosted,
        "the landing froze the pond beside the player"
    );
}

/// 26.4 `updateFallDistanceAndCheckFallDamage` reads the fluid interaction of the last base
/// tick, not the fluid at the move's end: the lava a move ends in does not halve that move's
/// fall yet, the stored lava does, and stored water resets it.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the spawn point is near the origin"
)]
fn the_fall_check_reads_the_stored_fluid_state_in_26_4() {
    use plank_data::GameVersion;
    use plank_game::entity::physics::fluid::FluidHeights;

    plank_data::game_data::with_version(GameVersion::V26_4, || {
        let (mut state, spawn) = joined();
        state.handle(
            Inbound::Console {
                line: format!(
                    "setblock {} {} {} minecraft:lava",
                    spawn.x.floor() as i32,
                    spawn.y.floor() as i32,
                    spawn.z.floor() as i32
                ),
            },
            Instant::now(),
        );
        let set = |state: &mut ServerState, heights: FluidHeights, water: bool| {
            state
                .players
                .get_mut(&1)
                .unwrap()
                .living_mut()
                .fall_distance = 10.0;
            let body = &mut state.players.get_mut(&1).unwrap().movement.vitals.body;
            body.fluid_heights = heights;
            body.was_touching_water = water;
        };
        // The stored state is dry: the lava under the move's end does not halve it yet.
        set(&mut state, FluidHeights::default(), false);
        state.check_fall_damage(1, -1.0, false, 1.0);
        assert_eq!(
            state.players[&1].living().fall_distance,
            11.0,
            "no lava multiplier before the base tick sees the lava"
        );
        // The stored state is in lava: the multiplier is 0.5.
        set(
            &mut state,
            FluidHeights {
                lava: 1.0,
                in_lava: true,
                ..FluidHeights::default()
            },
            false,
        );
        state.check_fall_damage(1, -1.0, false, 1.0);
        assert_eq!(state.players[&1].living().fall_distance, 5.5);
        // The stored state is in water: the fall resets.
        set(&mut state, FluidHeights::default(), true);
        state.check_fall_damage(1, -1.0, false, 1.0);
        assert_eq!(state.players[&1].living().fall_distance, 0.0);
    });
}
