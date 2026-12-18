//! The daylight detector (design D31; package RD, RS §1.10, spike S9).
//!
//! * Placed in its default state (power 0, not inverted).
//! * A player who may build toggles `inverted` by hand: the new state is written with flags 2
//!   (shape updates, no neighbour update), then the power is recomputed at once and written
//!   with flags 3 only when it changes (trace: shapes · multi · shapes). Vanilla's
//!   `block_change` game event has no listener in Plank yet (sculk sensors are M11).
//! * The block entity's ticker runs where the dimension has sky light ([`has_ticker`]) and
//!   recomputes the power at game times that are multiples of 20 ([`UPDATE_INTERVAL`]).
//! * The power ([`target_power`]): the effective sky brightness
//!   ([`crate::world::light::effective_sky_brightness`]: sky light less the level's sky
//!   darkening); inverted, 15 less that; otherwise, when positive, scaled by the table cosine
//!   of the sun angle eased 20 % toward 0 or 2π, rounded half up; clamped to 0–15. Written
//!   with `setBlockAndUpdate` when it differs (Paper's redstone event is not modelled, D2).
//! * A signal source with `power` toward every side (weak only).
//!
//! The sky darkening and the sun angle come from the level's environment snapshot
//! ([`crate::world::Environment::sky_darken`], [`crate::world::Environment::sun_angle`]),
//! refreshed once per tick after the clock and weather steps (D4), so an update in tick T
//! reads tick T's clock and weather (S9).

use plank_types::BlockPos;

use crate::blocks::families::state::{self, get_bool, get_int, with_bool, with_int};
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hit, PlaceContext, mth_cos};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::light::effective_sky_brightness;
use crate::world::{BlockWorld, Direction, Environment};

/// The ticker recomputes the power at game times that are multiples of this.
pub const UPDATE_INTERVAL: i64 = 20;

/// `getStateForPlacement`: the default state.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state::default_state(state))
}

/// `getTicker` is not null: only in a dimension with sky light (the block-entity ticker
/// predicate, D24).
pub const fn has_ticker(environment: &Environment) -> bool {
    environment.has_skylight
}

/// The block entity's ticker (`DaylightDetectorBlock.tickEntity`): at game times that are
/// multiples of [`UPDATE_INTERVAL`], the power is recomputed ([`update_signal_strength`]).
/// Does nothing in a dimension without sky light, where vanilla binds no ticker.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if !has_ticker(&world.context_ref().environment) {
        return;
    }
    if world.game_time() % UPDATE_INTERVAL != 0 {
        return;
    }
    let state = world.state(pos);
    if state::name(state) == "minecraft:daylight_detector" {
        update_signal_strength(world, state, pos);
    }
}

/// `updateSignalStrength`: writes [`target_power`] with flags 3 when it differs from the
/// state's `power`.
pub fn update_signal_strength(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let target = target_power(world.as_dyn(), state, pos);
    if get_int(state, "power") != Some(target) {
        world.set_block_default(pos, with_int(state, "power", target), UpdateFlags::ALL);
    }
}

/// The power the detector `state` at `pos` should have (see the module documentation).
pub fn target_power(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let sky = effective_sky_brightness(world, pos);
    power_for(
        sky,
        world.context_ref().environment.sun_angle,
        get_bool(state, "inverted"),
    )
}

/// The power for an effective sky brightness `sky` and a sun angle in degrees (`f32`
/// throughout, as vanilla computes it).
pub fn power_for(sky: i32, sun_angle_degrees: f32, inverted: bool) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float constant")]
    const DEGREES_TO_RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;
    let mut target = sky;
    if inverted {
        target = MAX_SIGNAL - target;
    } else if target > 0 {
        let mut angle = sun_angle_degrees * DEGREES_TO_RADIANS;
        let toward = if angle < std::f32::consts::PI {
            0.0
        } else {
            std::f32::consts::TAU
        };
        angle += (toward - angle) * 0.2;
        #[allow(clippy::cast_precision_loss, reason = "0..=15")]
        let scaled = target as f32 * mth_cos(f64::from(angle));
        target = java_round(scaled);
    }
    target.clamp(0, MAX_SIGNAL)
}

/// Java's `Math.round(float)`: the nearest integer, halves rounded up.
fn java_round(value: f32) -> i32 {
    // Exact in `f64`: the sum cannot round, unlike `value + 0.5` in `f32`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a power, 0..=15 before clamping"
    )]
    let rounded = (f64::from(value) + 0.5).floor() as i32;
    rounded
}

/// `isSignalSource`: always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (`ownSignal`): `power` toward every side.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos, direction);
    get_int(state, "power").unwrap_or(0)
}

/// `useWithoutItem`: a player who may build toggles `inverted` (flags 2), then the power is
/// recomputed with the new state; a success with the client's swing. `None` for a player who
/// may not build (vanilla's base use: the click passes on).
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if !context.placer.may_build() {
        return None;
    }
    let pos = hit.pos;
    let toggled = with_bool(state, "inverted", !get_bool(state, "inverted"));
    world.set_block_default(pos, toggled, UpdateFlags::CLIENTS);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_entity_and_state(
            EntityRef::Player(context.placer.entity_id),
            toggled,
        ),
    );
    update_signal_strength(world, toggled, pos);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::block;
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::redstone::signal;
    use crate::world::memory::MemoryWorld;
    use crate::world::updater::UpdateListener;
    use crate::world::{UPDATE_ORDER, UPDATE_SHAPE_ORDER, relative};

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn detector(power: i32, inverted: bool) -> u16 {
        let power = power.to_string();
        let inverted = if inverted { "true" } else { "false" };
        block("minecraft:daylight_detector")
            .unwrap()
            .state_with(&[("power", &power), ("inverted", inverted)])
            .unwrap()
    }

    fn power(world: &MemoryWorld, pos: BlockPos) -> i32 {
        get_int(world.state(pos), "power").unwrap()
    }

    /// An environment at clock `t` under `rain` and `thunder` (levels 0–1), from the S9 oracle
    /// below; the dimension has sky light.
    fn environment(t: i64, rain: f32, thunder: f32) -> Environment {
        Environment {
            sky_darken: oracle::darken(t, rain, thunder),
            sun_angle: oracle::sun_angle(t),
            raining: rain > 0.2,
            thundering: thunder > 0.9,
            rain_level: rain,
            thunder_level: thunder,
            ..Environment::default()
        }
    }

    /// The S9 predictions of D6 (`sky_light_level` and the sun angle along the `minecraft:day`
    /// timeline with the weather layer), as spike S9 wrote them; package TS evaluates the real
    /// attributes into the environment snapshot, these only feed the detector's tests.
    mod oracle {
        const SKY_KEYS: [(i64, f32); 4] = [
            (133, 1.0),
            (11867, 1.0),
            (13670, 0.266_666_68),
            (22330, 0.266_666_68),
        ];
        const DAY: i64 = 24000;

        fn lerp(delta: f32, from: f32, to: f32) -> f32 {
            from + delta * (to - from)
        }

        fn sky_factor(t: i64) -> f32 {
            let t = t.rem_euclid(DAY);
            let last = SKY_KEYS.len() - 1;
            let mut segments = vec![(
                SKY_KEYS[last].0 - DAY,
                SKY_KEYS[last].1,
                SKY_KEYS[0].0,
                SKY_KEYS[0].1,
            )];
            for pair in SKY_KEYS.windows(2) {
                segments.push((pair[0].0, pair[0].1, pair[1].0, pair[1].1));
            }
            segments.push((
                SKY_KEYS[last].0,
                SKY_KEYS[last].1,
                SKY_KEYS[0].0 + DAY,
                SKY_KEYS[0].1,
            ));
            let (from, from_value, to, to_value) = segments
                .iter()
                .copied()
                .find(|s| t < s.2)
                .unwrap_or(segments[segments.len() - 1]);
            if t <= from {
                return from_value;
            }
            if t >= to {
                return to_value;
            }
            #[allow(clippy::cast_precision_loss)]
            let alpha = (t - from) as f32 / (to - from) as f32;
            lerp(alpha, from_value, to_value)
        }

        /// `sky_darken` at clock `t` (D6 with its S9 amendment).
        #[allow(clippy::cast_possible_truncation)]
        pub fn darken(t: i64, rain: f32, thunder: f32) -> i32 {
            let mut level = 15.0 * sky_factor(t);
            let thunder_weight = thunder * rain;
            let rain_weight = rain - thunder_weight;
            if rain_weight > 0.0 {
                level = lerp(rain_weight, level, lerp(0.3125, level, 4.0));
            }
            if thunder_weight > 0.0 {
                level = lerp(thunder_weight, level, lerp(0.527_343_75, level, 4.0));
            }
            (15.0 - level) as i32
        }

        /// `visual/sun_angle` in degrees at clock `t`.
        pub fn sun_angle(t: i64) -> f32 {
            let since_noon = (t - 6000).rem_euclid(DAY);
            if since_noon == 0 {
                return 0.0;
            }
            #[allow(clippy::cast_precision_loss)]
            let alpha = since_noon as f32 / DAY as f32;
            lerp(bezier(alpha, 0.362, 0.241, 0.638, 0.759), 0.0, 360.0)
        }

        fn bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
            let curve =
                |v1: f32, v2: f32| (3.0 * v1 - 3.0 * v2 + 1.0, -6.0 * v1 + 3.0 * v2, 3.0 * v1);
            let (ax, bx, cx) = curve(x1, x2);
            let (ay, by, cy) = curve(y1, y2);
            let sample = |a: f32, b: f32, c: f32, t: f32| ((a * t + b) * t + c) * t;
            let gradient = |t: f32| (3.0 * ax * t + 2.0 * bx) * t + cx;
            let mut t = x;
            let mut solved = false;
            for _ in 0..4 {
                let error = sample(ax, bx, cx, t) - x;
                if error.abs() < 1.0e-5 {
                    solved = true;
                    break;
                }
                let slope = gradient(t);
                if slope < 1.0e-5 {
                    break;
                }
                t -= (error / slope).clamp(-0.25, 0.25);
            }
            if !solved {
                let (mut t0, mut t1) = (0.0f32, 1.0f32);
                while t0 < t1 {
                    let error = sample(ax, bx, cx, t) - x;
                    if error.abs() < 1.0e-5 {
                        break;
                    }
                    if error < 0.0 {
                        t0 = t;
                    } else {
                        t1 = t;
                    }
                    t = f32::midpoint(t0, t1);
                }
            }
            sample(ay, by, cy, t)
        }
    }

    /// Paper's readings of S9's sweep: clock, then the powers of DN, DI (open sky, normal and
    /// inverted) and D14N, D14I (sky light 14) under clear weather, rain and thunder.
    const S9_SWEEP: &str = "\
        0: 7 0 7 1 | 6 3 5 4 | 4 6 4 7
        133: 7 0 7 1 | 6 3 5 4 | 5 5 4 6
        500: 8 0 8 1 | 7 3 6 4 | 6 5 5 6
        1000: 10 0 9 1 | 8 3 7 4 | 6 5 6 6
        1500: 11 0 10 1 | 9 3 8 4 | 7 5 6 6
        2000: 12 0 11 1 | 9 3 9 4 | 8 5 7 6
        2500: 13 0 12 1 | 10 3 9 4 | 8 5 8 6
        3000: 13 0 12 1 | 11 3 10 4 | 9 5 8 6
        3500: 14 0 13 1 | 11 3 10 4 | 9 5 8 6
        4000: 14 0 13 1 | 11 3 10 4 | 10 5 9 6
        4500: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        5000: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        5500: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        6000: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        6500: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        7000: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        7500: 15 0 14 1 | 12 3 11 4 | 10 5 9 6
        8000: 14 0 13 1 | 11 3 10 4 | 10 5 9 6
        8500: 14 0 13 1 | 11 3 10 4 | 9 5 8 6
        9000: 13 0 12 1 | 11 3 10 4 | 9 5 8 6
        9500: 13 0 12 1 | 10 3 9 4 | 8 5 8 6
        10000: 12 0 11 1 | 9 3 9 4 | 8 5 7 6
        10500: 11 0 10 1 | 9 3 8 4 | 7 5 6 6
        11000: 10 0 9 1 | 8 3 7 4 | 6 5 6 6
        11500: 8 0 8 1 | 7 3 6 4 | 6 5 5 6
        11867: 7 0 7 1 | 6 3 5 4 | 5 5 4 6
        12000: 7 0 7 1 | 6 3 5 4 | 4 6 4 7
        12500: 4 3 4 4 | 3 6 3 7 | 3 7 3 8
        13000: 2 6 2 7 | 2 8 2 9 | 2 9 1 10
        13500: 1 9 1 10 | 1 10 1 11 | 1 10 1 11
        13670: 0 11 0 12 | 0 11 0 12 | 0 11 0 12
        14000: 0 11 0 12 | 0 11 0 12 | 0 11 0 12
        15000: 0 11 0 12 | 0 11 0 12 | 0 11 0 12
        18000: 0 11 0 12 | 0 11 0 12 | 0 11 0 12
        21000: 0 11 0 12 | 0 11 0 12 | 0 11 0 12
        22330: 0 11 0 12 | 0 11 0 12 | 0 11 0 12
        22500: 1 9 1 10 | 1 10 1 11 | 1 10 1 11
        23000: 2 6 2 7 | 2 8 2 9 | 2 9 1 10
        23500: 4 3 4 4 | 3 6 3 7 | 3 7 3 8";

    /// S9's four fixed detectors: DN and DI under open sky (no light data: sky light 15), D14N
    /// and D14I with sky light 14.
    const DN: BlockPos = p(2, -60, 2);
    const DI: BlockPos = p(4, -60, 2);
    const D14N: BlockPos = p(6, -60, 2);
    const D14I: BlockPos = p(8, -60, 2);

    /// The S9 sweep through the ticker: every reading equals Paper's (D31).
    #[test]
    fn daylight_power_vectors() {
        let mut world = MemoryWorld::new();
        world.put(DN, detector(0, false));
        world.put(DI, detector(0, true));
        world.put(D14N, detector(0, false));
        world.put(D14I, detector(0, true));
        world.set_sky_light(D14N, 14);
        world.set_sky_light(D14I, 14);
        let weathers = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)];
        let mut game_time = 0;
        for line in S9_SWEEP.lines() {
            let (clock, rest) = line.trim().split_once(':').unwrap();
            let t: i64 = clock.parse().unwrap();
            for (column, &(rain, thunder)) in rest.split('|').zip(&weathers) {
                let expected: Vec<i32> = column
                    .split_whitespace()
                    .map(|n| n.parse().unwrap())
                    .collect();
                world.set_environment(environment(t, rain, thunder));
                game_time += 20;
                world.set_game_time(game_time);
                for pos in [DN, DI, D14N, D14I] {
                    ticker(&mut world, pos);
                }
                let got = [DN, DI, D14N, D14I].map(|pos| power(&world, pos));
                assert_eq!(
                    got.as_slice(),
                    expected,
                    "t {t}, rain {rain}, thunder {thunder}"
                );
            }
        }
        // The formula on its own: inverted is 15 less the brightness; normal at noon keeps it;
        // nothing below 0 or above 15.
        assert_eq!(power_for(15, 0.0, false), 15);
        assert_eq!(power_for(4, 180.0, false), 0);
        assert_eq!(power_for(4, 180.0, true), 11);
        assert_eq!(power_for(0, 0.0, false), 0);
        assert_eq!(power_for(0, 0.0, true), 15);
    }

    /// A player who may build toggles `inverted` (flags 2: shape updates only), then the power
    /// is recomputed at once and written with flags 3 when it changes (trace: shapes · multi ·
    /// shapes); a player who may not build gets nothing.
    #[test]
    fn inverted_toggle_recomputes() {
        let mut world = MemoryWorld::new();
        let pos = p(0, -60, 0);
        world.put(pos, detector(0, false));
        // Midnight, clear: the darkening is 11, the effective brightness 4.
        world.set_environment(environment(18000, 0.0, 0.0));
        world
            .context()
            .updater
            .set_listener(UpdateListener::Collect(Vec::new()));
        let use_with = |world: &mut MemoryWorld, mode: GameMode| {
            let who = Placer {
                entity_id: 7,
                uuid: 0xAB,
                mode,
                yaw: 0.0,
                pitch: 60.0,
                eyes: Vec3::new(0.5, -58.38, -1.5),
                feet: Vec3::new(0.5, -60.0, -1.5),
                secondary_use: false,
                op_level: 0,
            };
            let mut signs = SignEditors::new();
            let mut random = LegacyRandom::new(1);
            let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
            let containers: &mut ContainerUse<'_> = &mut no_containers;
            let mut context = UseContext {
                luck: 0.0,
                fall_flying: false,
                placer: &who,
                signs: &mut signs,
                random: &mut random,
                containers,
                sequences: None,
                hotbar: None,
            };
            let state = world.state(pos);
            let hit = Hit {
                pos,
                face: Direction::Up,
                location: Vec3::new(0.5, -59.625, 0.5),
                inside: false,
            };
            use_without_item(world, &mut context, state, hit)
        };
        let shapes: Vec<BlockPos> = UPDATE_SHAPE_ORDER.map(|d| relative(pos, d)).to_vec();
        let multi: Vec<BlockPos> = UPDATE_ORDER.map(|d| relative(pos, d)).to_vec();
        let toggle_trace = [shapes.clone(), multi, shapes.clone()].concat();

        world.listen(pos, 16);
        let outcome = use_with(&mut world, GameMode::Survival).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(world.state(pos), detector(11, true));
        assert_eq!(world.context().updater.take_trace(), toggle_trace);
        assert_eq!(world.changed(), [pos, pos]);
        // GX: the toggle posts `block_change` with the player and the new state.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].origin, block_center(pos));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(7)));
        assert_eq!(posts[0].context.affected_state, Some(detector(0, true)));

        // Back to normal: power 0 again.
        use_with(&mut world, GameMode::Survival).unwrap();
        assert_eq!(world.state(pos), detector(0, false));
        assert_eq!(world.context().updater.take_trace(), toggle_trace);

        // At noon, clear, an inverted detector reads 0: toggling a stale normal detector at
        // power 0 to inverted keeps the power, so only the flag-2 write reports.
        world.set_environment(environment(6000, 0.0, 0.0));
        use_with(&mut world, GameMode::Survival).unwrap();
        assert_eq!(world.state(pos), detector(0, true));
        assert_eq!(world.context().updater.take_trace(), shapes);
        // Under thunder at noon (darkening 5) with sky light 10, inverted reads 15 − 5 = 10.
        world.set_environment(environment(6000, 1.0, 1.0));
        world.set_sky_light(pos, 10);
        world.put(pos, detector(0, false));
        use_with(&mut world, GameMode::Survival).unwrap();
        assert_eq!(world.state(pos), detector(10, true));
        world.context().updater.take_trace();

        // An adventure player may not build: the click passes on.
        let before = world.state(pos);
        assert!(use_with(&mut world, GameMode::Adventure).is_none());
        assert_eq!(world.state(pos), before);
        assert!(world.context().updater.take_trace().is_empty());
    }

    /// Without sky light in the dimension the detector has no ticker: nothing changes.
    #[test]
    fn no_ticker_without_skylight() {
        let mut world = MemoryWorld::new();
        let pos = p(0, -60, 0);
        world.set_environment(Environment {
            has_skylight: false,
            ..environment(18000, 0.0, 0.0)
        });
        // Set with its block entity, as a placement would.
        world.set_block_default(pos, detector(0, true), UpdateFlags::ALL);
        assert!(!has_ticker(&world.context_ref().environment));
        assert!(has_ticker(&Environment::default()));
        for game_time in [0, 20, 40] {
            world.set_game_time(game_time);
            ticker(&mut world, pos);
        }
        world.step(40);
        assert_eq!(world.state(pos), detector(0, true));
        // The same detector with sky light becomes 15 − (15 − 11) = 11 at its next update.
        let mut lit = MemoryWorld::new();
        lit.put(pos, detector(0, true));
        lit.set_environment(environment(18000, 0.0, 0.0));
        ticker(&mut lit, pos);
        assert_eq!(lit.state(pos), detector(11, true));
    }

    /// The ticker recomputes only at game times that are multiples of 20, writing with flags 3
    /// when the power changes; the detector signals its power to every side.
    #[test]
    fn ticks_every_20() {
        let mut world = MemoryWorld::new();
        let pos = p(0, -60, 0);
        world.put(pos, detector(0, false));
        world.set_environment(environment(6000, 0.0, 0.0));
        for game_time in 1..20 {
            world.set_game_time(game_time);
            ticker(&mut world, pos);
            assert_eq!(power(&world, pos), 0, "game time {game_time}");
        }
        world.set_game_time(20);
        ticker(&mut world, pos);
        assert_eq!(power(&world, pos), 15);
        assert_eq!(world.changed(), [pos]);
        assert!(is_signal_source(world.state(pos)));
        for direction in Direction::ALL {
            assert_eq!(signal(&world, world.state(pos), pos, direction), 15);
            assert_eq!(
                signal::get_signal(&world, pos, direction),
                15,
                "{direction:?}"
            );
        }
        assert!(signal::has_neighbor_signal(&world, p(1, -60, 0)));

        // Night falls between updates: the power follows at the next multiple of 20 only.
        world.set_environment(environment(18000, 0.0, 0.0));
        for game_time in 21..40 {
            world.set_game_time(game_time);
            ticker(&mut world, pos);
            assert_eq!(power(&world, pos), 15, "game time {game_time}");
        }
        world.set_game_time(40);
        ticker(&mut world, pos);
        assert_eq!(power(&world, pos), 0);
        // Unchanged power writes nothing.
        world.set_game_time(60);
        ticker(&mut world, pos);
        assert_eq!(world.changed(), [pos, pos]);
    }
}
