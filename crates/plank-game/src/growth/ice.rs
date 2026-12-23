//! Ice, snow layers and frosted ice (design D17; package DC, GR §1.8).
//!
//! * **Ice** (`IceBlock.randomTick`): when the block light exceeds 11 minus the ice's light
//!   dampening (1, so from 11 up) it melts ([`melt`]): removed where water evaporates
//!   (`removeBlock`, flags 3), else water with `setBlockAndUpdate` followed by a neighbour
//!   change at its own position (`Level.neighborChanged`), so the water flows through M9's
//!   engine. Sky light plays no part.
//! * **Snow layers** (`SnowLayerBlock.randomTick`): block light above 11 → the loot
//!   ([`WorldEvent::DropResources`]), `removeBlock`, then `BLOCK_DESTROY` with the layer's state.
//! * **Frosted ice** (`FrostedIceBlock`, Paper's `environment.frosted-ice` at its defaults):
//!   `onPlace` runs on every state change and schedules a tick 60..120 ahead (level random).
//!   The tick draws `nextInt(3)`; when it is 0 or the block has fewer than four frosted
//!   neighbours, and the max-local raw brightness (block light where there is no sky light)
//!   exceeds `11 − age − dampening`, it melts slightly: below age 3 the age goes up by one
//!   (flags 2, which re-runs `onPlace`), at age 3 it melts like ice. When it melted, each
//!   frosted neighbour (vanilla's direction order) melts slightly too, and one that only aged
//!   is scheduled 20..40 ahead; otherwise the block schedules itself 20..40 ahead. A schedule
//!   on a position that already holds a pending frosted-ice tick is dropped (the chunk's
//!   per-position dedup), so after an age step the `onPlace` delay of 60..120 wins. A
//!   neighbour change from another frosted ice block melts it when it has fewer than two
//!   frosted neighbours. Its random tick (never run: frosted ice does not tick at random) would
//!   be the ice's.
//!
//! The game events the melt paths send (`BLOCK_CHANGE` on an age step in 26.4, `BLOCK_DESTROY`
//! with the old state) go to the level's listeners.

use plank_types::BlockPos;

use crate::blocks::families::state::{default_of, get_int, with_int};
use crate::blocks::reactor::{Reactor, reactor};
use crate::loot::random::RandomSource;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::light::{block_light, max_local_raw_brightness};
use crate::world::random::SimpleRandom;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, block_id, relative, remove_block, updater};

/// Ice melts when the block light exceeds this minus its light dampening; frosted ice when the
/// brightness exceeds this minus its age and dampening.
pub const ICE_MELT_LIGHT: i32 = 11;

/// A snow layer melts when the block light exceeds this.
pub const SNOW_MELT_LIGHT: i32 = 11;

/// Frosted ice's oldest age: the next slight melt turns it into water.
pub const FROSTED_ICE_MAX_AGE: i32 = 3;

/// The delay `onPlace` schedules frosted ice's tick at (`Mth.nextInt(random, 60, 120)`).
pub const FROSTED_ICE_PLACE_DELAY: (i32, i32) = (60, 120);

/// Paper's `environment.frosted-ice.enabled` (default true, D2).
pub const FROSTED_ICE_ENABLED: bool = true;

/// Paper's `environment.frosted-ice.delay.min` and `.max` (defaults 20 and 40, D2): the
/// re-schedule delay of frosted ice's tick.
pub const FROSTED_ICE_DELAY: (i32, i32) = (20, 40);

/// The frosted neighbours below which a random-roll miss still lets frosted ice melt.
const NEIGHBOURS_TO_AGE: usize = 4;

/// The frosted neighbours below which a frosted neighbour's change melts frosted ice.
const NEIGHBOURS_TO_MELT: usize = 2;

/// The random tick of ice, snow layers and frosted ice; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = random;
    match reactor(state) {
        Reactor::SnowLayer if block_light(world, pos) > SNOW_MELT_LIGHT => {
            world.context().events.push(WorldEvent::DropResources {
                pos,
                state,
                block_entity: None,
                breaker: None,
            });
            remove_block(world, pos, false);
            post_block_destroy(world, state, pos);
        }
        Reactor::Ice | Reactor::FrostedIce
            if block_light(world, pos) > ICE_MELT_LIGHT - dampening(state) =>
        {
            melt(world, state, pos);
        }
        _ => {}
    }
}

/// `IceBlock.melt`: removed where water evaporates (flags 3), else a water source
/// (`setBlockAndUpdate`) told of its own change so that it flows. 26.4 sends `BLOCK_DESTROY`
/// with the old state first and on both branches; 26.3 sends it after the block write and the
/// neighbour change, and only when the water stays.
pub fn melt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let v26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    if v26_4 {
        post_block_destroy(world, state, pos);
    }
    if world.context_ref().environment.water_evaporates {
        remove_block(world, pos, false);
        return;
    }
    let Some(water) = default_of("minecraft:water") else {
        return;
    };
    world.set_block_default(pos, water, UpdateFlags::ALL);
    updater::neighbor_changed(world, pos, block_id(water));
    if !v26_4 {
        post_block_destroy(world, state, pos);
    }
}

/// `level.gameEvent(GameEvent.BLOCK_DESTROY, pos, GameEvent.Context.of(state))`.
fn post_block_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    world.post_game_event(
        GameEvent::BLOCK_DESTROY,
        block_center(pos),
        &GameEventContext::default().with_state(state),
    );
}

/// The scheduled tick of frosted ice; see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !FROSTED_ICE_ENABLED {
        return;
    }
    let frosted = block_id(state);
    let roll = world.context().random.next_int_bounded(3) == 0;
    if roll || fewer_neighbours_than(world, frosted, pos, NEIGHBOURS_TO_AGE) {
        let age = get_int(state, "age").unwrap_or(0);
        let brightness = max_local_raw_brightness(world, pos);
        if brightness > ICE_MELT_LIGHT - age - dampening(state) && slightly_melt(world, state, pos)
        {
            for direction in Direction::ALL {
                let neighbour = relative(pos, direction);
                let neighbour_state = world.state(neighbour);
                if block_id(neighbour_state) == frosted
                    && !slightly_melt(world, neighbour_state, neighbour)
                {
                    schedule_again(world, neighbour, neighbour_state);
                }
            }
            return;
        }
    }
    schedule_again(world, pos, state);
}

/// Schedules frosted ice's tick 20..40 ahead (Paper's delay setting, level random).
fn schedule_again(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let (min, max) = FROSTED_ICE_DELAY;
    let delay = world.context().random.next_int_in_range(min, max);
    schedule_block_tick(world, pos, state, delay);
}

/// `CrackingIceBlock.slightlyMelt`: below age 3 the age goes up (flags 2) and `false`; at age 3
/// it melts ([`melt`]) and `true`. 26.4 sends `BLOCK_CHANGE` with the old state after each age
/// step; 26.3 sends nothing there.
fn slightly_melt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let age = get_int(state, "age").unwrap_or(0);
    if age < FROSTED_ICE_MAX_AGE {
        let older = with_int(state, "age", age + 1);
        world.set_block_default(pos, older, UpdateFlags::CLIENTS);
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            world.post_game_event(
                GameEvent::BLOCK_CHANGE,
                block_center(pos),
                &GameEventContext::default().with_state(state),
            );
        }
        false
    } else {
        melt(world, state, pos);
        true
    }
}

/// `FrostedIceBlock.fewerNeigboursThan`: fewer than `limit` of the six neighbours are frosted
/// ice (block id `frosted`).
fn fewer_neighbours_than(
    world: &dyn BlockWorld,
    frosted: u32,
    pos: BlockPos,
    limit: usize,
) -> bool {
    Direction::ALL
        .into_iter()
        .filter(|&direction| block_id(world.state(relative(pos, direction))) == frosted)
        .take(limit)
        .count()
        < limit
}

/// `onPlace` of frosted ice: its tick 60..120 ahead (level random), on every state change.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (old_state, moved_by_piston);
    let (min, max) = FROSTED_ICE_PLACE_DELAY;
    let delay = world.context().random.next_int_in_range(min, max);
    schedule_block_tick(world, pos, state, delay);
}

/// `neighborChanged` of frosted ice: a change from another frosted ice block melts it when it
/// has fewer than two frosted neighbours.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    let frosted = block_id(state);
    if source_block == frosted && fewer_neighbours_than(world, frosted, pos, NEIGHBOURS_TO_MELT) {
        melt(world, state, pos);
    }
}

/// The light dampening of `state` (`getLightDampening`).
fn dampening(state: u16) -> i32 {
    i32::from(plank_data::light::dampening(state))
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::fluids;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    const I: BlockPos = p(8, 64, 8);

    fn frosted(age: i32) -> u16 {
        with_int(s("frosted_ice"), "age", age)
    }

    /// A world with a stone floor under y 64 around [`I`] and no random ticks.
    fn floor_world() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = 0;
        for x in 4..=12 {
            for z in 4..=12 {
                world.put(p(x, 63, z), s("stone"));
            }
        }
        world
    }

    /// The pending frosted-ice ticks at `pos`, as delays from now.
    fn pending(world: &MemoryWorld, pos: BlockPos) -> Vec<i64> {
        let kind = block_id(s("frosted_ice"));
        world.ticks(pos).map_or_else(Vec::new, |ticks| {
            ticks
                .blocks
                .scheduled()
                .iter()
                .filter(|tick| tick.pos == pos && tick.kind == kind)
                .map(|tick| tick.trigger_tick - world.game_time())
                .collect()
        })
    }

    fn drops(world: &mut MemoryWorld) -> Vec<(BlockPos, u16)> {
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::DropResources {
                    pos,
                    state,
                    block_entity: None,
                    breaker: None,
                } => Some((pos, state)),
                _ => None,
            })
            .collect()
    }

    /// Ice melts at block light 11 (11 − dampening 1 = 10 is exceeded), not at 10 or under the
    /// open sky alone; the water (flags 3) schedules its flow and spreads on the next fluid
    /// ticks. Where water evaporates the ice is removed.
    #[test]
    fn ice_melts_and_flows() {
        let mut world = floor_world();
        world.put(I, s("ice"));
        world.set_block_light(I, 10);
        random_tick(&mut world, s("ice"), I, &mut SimpleRandom::new(1));
        assert_eq!(world.state(I), s("ice"), "block light 10 keeps ice");
        // Full sky light does not melt it either.
        world.set_sky_light(I, 15);
        random_tick(&mut world, s("ice"), I, &mut SimpleRandom::new(1));
        assert_eq!(world.state(I), s("ice"));
        world.set_block_light(I, 11);
        let mut random = SimpleRandom::new(1);
        let before = random.clone();
        random_tick(&mut world, s("ice"), I, &mut random);
        assert_eq!(random, before, "melting draws nothing");
        assert_eq!(world.state(I), s("water"));
        assert!(world.changed().contains(&I));
        let water_tick = world
            .ticks(I)
            .unwrap()
            .fluids
            .scheduled()
            .iter()
            .any(|tick| tick.pos == I && fluids::state::is_water_type(tick.kind));
        assert!(water_tick, "the melted water schedules its flow");
        world.step(fluids::flow::WATER_TICK_DELAY.unsigned_abs());
        let east = world.state(p(9, 64, 8));
        assert_eq!(east, sw("water", &[("level", "1")]), "the water flows");
        // In a dimension where water evaporates: air, no water.
        let mut world = floor_world();
        world.context().environment.water_evaporates = true;
        world.put(I, s("ice"));
        world.set_block_light(I, 15);
        random_tick(&mut world, s("ice"), I, &mut SimpleRandom::new(1));
        assert_eq!(world.state(I), 0);
        assert!(world.changed().contains(&I));
        // Packed and blue ice never melt (no random tick of their own).
        for name in ["packed_ice", "blue_ice"] {
            let mut world = floor_world();
            world.put(I, s(name));
            world.set_block_light(I, 15);
            random_tick(&mut world, s(name), I, &mut SimpleRandom::new(1));
            assert_eq!(world.state(I), s(name));
        }
    }

    /// The melt's `BLOCK_DESTROY`: 26.4 sends it on both branches (first, before the write);
    /// 26.3 only when the water stays, after the write and the neighbour change.
    #[test]
    fn melt_sends_block_destroy_per_version() {
        use plank_data::GameVersion;

        for (version, water_evaporates, expected) in [
            (GameVersion::V26_3, false, true),
            (GameVersion::V26_3, true, false),
            (GameVersion::V26_4, false, true),
            (GameVersion::V26_4, true, true),
        ] {
            plank_data::game_data::with_version(version, || {
                let mut world = floor_world();
                world.listen(I, 16);
                world.context().environment.water_evaporates = water_evaporates;
                world.put(I, s("ice"));
                melt(&mut world, s("ice"), I);
                let events = world.take_game_events();
                assert_eq!(
                    events.len(),
                    usize::from(expected),
                    "{version:?} evaporates {water_evaporates}"
                );
                if expected {
                    assert_eq!(events[0].event, GameEvent::BLOCK_DESTROY);
                    assert_eq!(events[0].context.affected_state, Some(s("ice")));
                }
            });
        }
    }

    /// An age step sends `BLOCK_CHANGE` with the old state in 26.4 only.
    #[test]
    fn frosted_age_step_sends_block_change_only_in_26_4() {
        use plank_data::GameVersion;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                let mut world = floor_world();
                world.listen(I, 16);
                world.put(I, frosted(0));
                world.take_game_events();
                assert!(!slightly_melt(&mut world, frosted(0), I));
                assert_eq!(world.state(I), frosted(1));
                let events = world.take_game_events();
                if version == GameVersion::V26_4 {
                    assert_eq!(events.len(), 1);
                    assert_eq!(events[0].event, GameEvent::BLOCK_CHANGE);
                    assert_eq!(events[0].context.affected_state, Some(frosted(0)));
                } else {
                    assert!(events.is_empty());
                }
            });
        }
    }

    /// A snow layer melts above block light 11: its loot, then removal with flags 3; at 11 it
    /// stays, whatever the sky light.
    #[test]
    fn snow_layer_melts_drops() {
        for layers in [1, 3, 8] {
            let snow = with_int(s("snow"), "layers", layers);
            let mut world = floor_world();
            world.put(I, snow);
            world.set_block_light(I, 11);
            random_tick(&mut world, snow, I, &mut SimpleRandom::new(2));
            assert_eq!(world.state(I), snow, "block light 11 keeps {layers} layers");
            assert!(drops(&mut world).is_empty());
            world.set_block_light(I, 12);
            random_tick(&mut world, snow, I, &mut SimpleRandom::new(2));
            assert_eq!(world.state(I), 0, "block light 12 melts {layers} layers");
            assert_eq!(drops(&mut world), [(I, snow)]);
            assert!(world.changed().contains(&I));
        }
    }

    /// Frosted ice: `onPlace` schedules 60..120 on every state change; a tick that ages it
    /// re-runs `onPlace`, so its own 20..40 request is dropped and the 60..120 delay stands; a
    /// tick that does not melt schedules 20..40; at age 3 it melts and ages its frosted
    /// neighbours, whose own `onPlace` schedules win over the 20..40 requests too. A frosted
    /// neighbour's change melts it below two frosted neighbours.
    #[test]
    fn frosted_ice_schedule_dedup() {
        // Placement schedules 60..120 from the level random.
        let mut world = floor_world();
        world.context().random = LegacyRandom::new(5);
        let mut replay = world.context_ref().random.clone();
        world.set_block_default(I, frosted(0), UpdateFlags::ALL);
        let expected = i64::from(replay.next_int_in_range(60, 120));
        assert_eq!(pending(&world, I), [expected]);
        assert_eq!(world.context_ref().random, replay);

        // A tick in full light (brightness 15 > 11 − 0 − 1) on a lone block ages it (flags 2,
        // the client hears it) and the onPlace delay is the one pending.
        for seed in 0..50 {
            let mut world = floor_world();
            world.put(I, frosted(0));
            world.context().random = LegacyRandom::new(seed);
            let mut replay = world.context_ref().random.clone();
            tick(&mut world, frosted(0), I);
            assert_eq!(world.state(I), frosted(1));
            assert_eq!(world.changed(), &[I]);
            replay.next_int_bounded(3);
            let on_place = i64::from(replay.next_int_in_range(60, 120));
            let dropped = replay.next_int_in_range(20, 40);
            assert!((20..=40).contains(&dropped));
            assert_eq!(pending(&world, I), [on_place], "seed {seed}: onPlace wins");
            assert_eq!(world.context_ref().random, replay, "seed {seed}: draws");
        }

        // In the dark (no sky light, no block light) it schedules itself 20..40.
        let mut world = floor_world();
        world.put(I, frosted(2));
        world.fill_sky_light(0);
        world.context().random = LegacyRandom::new(8);
        let mut replay = world.context_ref().random.clone();
        tick(&mut world, frosted(2), I);
        replay.next_int_bounded(3);
        let delay = i64::from(replay.next_int_in_range(20, 40));
        assert_eq!(world.state(I), frosted(2));
        assert_eq!(pending(&world, I), [delay]);
        // Night darkening counts: brightness 15 − 11 = 4 is not above 11 − 0 − 1.
        let mut world = floor_world();
        world.put(I, frosted(0));
        world.context().environment.sky_darken = 11;
        tick(&mut world, frosted(0), I);
        assert_eq!(world.state(I), frosted(0));
        // Brightness must exceed 11 − age − 1: block light 8 ages age 2 (8 > 8 fails) only
        // at age 3 (8 > 7).
        let mut world = floor_world();
        world.fill_sky_light(0);
        world.put(I, frosted(2));
        world.set_block_light(I, 8);
        tick(&mut world, frosted(2), I);
        assert_eq!(world.state(I), frosted(2));
        world.put(I, frosted(3));
        tick(&mut world, frosted(3), I);
        assert_eq!(world.state(I), s("water"), "age 3 melts at 8");

        // Age 3 melts and ages each frosted neighbour; neighbours that aged keep their onPlace
        // delay.
        let mut world = floor_world();
        let east = p(9, 64, 8);
        let west = p(7, 64, 8);
        world.put(I, frosted(3));
        world.put(east, frosted(0));
        world.put(west, frosted(1));
        tick(&mut world, frosted(3), I);
        assert_eq!(world.state(I), s("water"));
        // The melt's neighbour update came from frosted ice: each neighbour, with no other
        // frosted neighbour, melted at once; the loop then found water.
        assert_eq!(world.state(east), s("water"));
        assert_eq!(world.state(west), s("water"));

        // With enough frosted neighbours to survive the melt's update, they age instead.
        let mut world = floor_world();
        let row = [p(6, 64, 8), p(7, 64, 8), I, p(9, 64, 8), p(10, 64, 8)];
        for pos in row {
            world.put(pos, frosted(0));
        }
        for pos in [p(7, 64, 9), p(9, 64, 9)] {
            world.put(pos, frosted(0));
        }
        world.put(I, frosted(3));
        tick(&mut world, frosted(3), I);
        assert_eq!(world.state(I), s("water"));
        for pos in [p(7, 64, 8), p(9, 64, 8)] {
            assert_eq!(world.state(pos), frosted(1), "{pos} aged by the melt");
            let delays = pending(&world, pos);
            assert_eq!(delays.len(), 1, "{pos}: one pending tick");
            assert!(
                (60..=120).contains(&delays[0]),
                "{pos}: onPlace delay {delays:?}"
            );
        }

        // A frosted neighbour's change melts a frosted block with fewer than two frosted
        // neighbours; another source block does not.
        let mut world = floor_world();
        world.put(I, frosted(0));
        world.put(p(9, 64, 8), frosted(0));
        world.set_block_default(p(9, 64, 8), 0, UpdateFlags::ALL);
        assert_eq!(world.state(I), s("water"), "the frosted neighbour left");
        let mut world = floor_world();
        world.put(I, frosted(0));
        world.put(p(9, 64, 8), s("stone"));
        world.set_block_default(p(9, 64, 8), 0, UpdateFlags::ALL);
        assert_eq!(
            world.state(I),
            frosted(0),
            "a stone neighbour's change does nothing"
        );
        let mut world = floor_world();
        for pos in [I, p(9, 64, 8), p(7, 64, 8), p(8, 64, 9)] {
            world.put(pos, frosted(0));
        }
        world.set_block_default(p(8, 64, 9), 0, UpdateFlags::ALL);
        assert_eq!(
            world.state(I),
            frosted(0),
            "two frosted neighbours left: it stays"
        );
    }

    /// A snow layer melting on its random tick posts `BLOCK_DESTROY` with the layer's state.
    #[test]
    fn a_melting_snow_layer_posts_block_destroy() {
        let snow = with_int(s("snow"), "layers", 3);
        let mut world = floor_world();
        world.put(I, snow);
        world.listen(I, 16);
        world.set_block_light(I, 11);
        random_tick(&mut world, snow, I, &mut SimpleRandom::new(2));
        assert!(world.take_game_events().is_empty());
        world.set_block_light(I, 12);
        random_tick(&mut world, snow, I, &mut SimpleRandom::new(2));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_DESTROY);
        assert_eq!(posts[0].origin, block_center(I));
        assert_eq!(posts[0].context.source, None);
        assert_eq!(posts[0].context.affected_state, Some(snow));
    }
}
