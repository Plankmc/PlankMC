//! Grass, mycelium and nylium (design D15, D9; package DC, GR §1.6).
//!
//! A random tick of a grass block or mycelium (`SpreadingSnowyBlock.randomTick` with Paper's
//! "optimize dirt and snow spreading"):
//!
//! 1. nothing when the block's own chunk is not loaded (Paper's `getChunkIfLoaded`), not even
//!    a draw;
//! 2. when it cannot stay alive ([`can_stay_alive`]: the block above is not a one-layer snow
//!    and holds a full fluid, or dampens 15 or more into the top face) it becomes dirt
//!    (`setBlockAndUpdate`);
//! 3. otherwise, when the max-local raw brightness above is at least 9 (sky darkening applies,
//!    [`max_local_raw_brightness`]): four attempts, each drawing `nextInt(3) − 1`,
//!    `nextInt(5) − 3`, `nextInt(3) − 1` (x, y, z) from the random tick's random; a target
//!    other than the block itself, in a loaded chunk (D9: an unloaded target is skipped), that
//!    is dirt, could stay alive and has no water above becomes the spreading block's default
//!    state with `snowy` from the block above (`#snow`), flags 3.
//!
//! Nylium only decays (to netherrack) under a block that dampens 15 or more into its top face;
//! it never spreads. Paper's `tick-rates.grass-spread` is 1 (D2), so its gate is omitted.

use plank_types::BlockPos;
use plank_world::light::{self as engine, FaceMask, LightTable, VanillaLightTable};

use crate::blocks::families::state::{default_state, get_int, in_static_tag, with_bool};
use crate::blocks::reactor::{Reactor, reactor};
use crate::fluids::state::{AMOUNT_FULL, fluid_state};
use crate::world::flags::UpdateFlags;
use crate::world::light::max_local_raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, block_id, relative};

/// The max-local raw brightness above a grass block or mycelium it needs to spread.
pub const SPREAD_LIGHT: i32 = 9;

/// Spread attempts per random tick.
pub const SPREAD_ATTEMPTS: usize = 4;

/// The light dampening into the top face at which grass, mycelium and nylium decay.
pub const DECAY_DAMPENING: i32 = 15;

/// What `LightEngine.getLightDampeningInto` answers when the two faces of the shared plane
/// together cover it.
pub const OCCLUDED_DAMPENING: i32 = 16;

/// The random tick of grass blocks, mycelium and nylium; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if reactor(state) == Reactor::Nylium {
        nylium_random_tick(world, state, pos);
        return;
    }
    if !world.is_loaded(pos) {
        return;
    }
    let Some(dirt) = plank_data::default_state!("minecraft:dirt") else {
        return;
    };
    if !can_stay_alive(world, state, pos) {
        world.set_block_default(pos, dirt, UpdateFlags::ALL);
        return;
    }
    if max_local_raw_brightness(world, relative(pos, Direction::Up)) < SPREAD_LIGHT {
        return;
    }
    let spreading = default_state(state);
    for _ in 0..SPREAD_ATTEMPTS {
        let dx = random.next_int_bounded(3) - 1;
        let dy = random.next_int_bounded(5) - 3;
        let dz = random.next_int_bounded(3) - 1;
        let target = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
        if target == pos {
            continue;
        }
        let Some(target_state) = world.state_if_loaded(target) else {
            continue;
        };
        if block_id(target_state) != block_id(dirt) || !can_propagate(world, spreading, target) {
            continue;
        }
        let snowy = is_snowy_setting(world.state(relative(target, Direction::Up)));
        world.set_block_default(
            target,
            with_bool(spreading, "snowy", snowy),
            UpdateFlags::ALL,
        );
    }
}

/// `NyliumBlock.randomTick`: netherrack (`setBlockAndUpdate`) when the block above dampens 15
/// or more into the top face.
fn nylium_random_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let above = world.state(relative(pos, Direction::Up));
    if light_dampening_into(state, above, Direction::Up) < DECAY_DAMPENING {
        return;
    }
    if let Some(netherrack) = plank_data::default_state!("minecraft:netherrack") {
        world.set_block_default(pos, netherrack, UpdateFlags::ALL);
    }
}

/// `SpreadingSnowyBlock.canStayAlive`: a one-layer snow above keeps the block alive; a full
/// fluid above (a source, a falling fluid, a waterlogged block) kills it; otherwise it lives
/// while the block above dampens less than 15 into its top face.
pub fn can_stay_alive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let above = world.state(relative(pos, Direction::Up));
    if is_snow_layer(above) && get_int(above, "layers") == Some(1) {
        return true;
    }
    if fluid_state(above).amount == AMOUNT_FULL {
        return false;
    }
    light_dampening_into(state, above, Direction::Up) < DECAY_DAMPENING
}

/// `SpreadingSnowyBlock.canPropagate`: [`can_stay_alive`] with no water above.
pub fn can_propagate(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    can_stay_alive(world, state, pos)
        && !fluid_state(world.state(relative(pos, Direction::Up))).is_water()
}

/// `SnowyBlock.isSnowySetting`: the block above is in `#snow`.
pub fn is_snowy_setting(above: u16) -> bool {
    in_static_tag(above, "minecraft:snow")
}

fn is_snow_layer(state: u16) -> bool {
    plank_data::default_state!("minecraft:snow")
        .is_some_and(|snow| block_id(snow) == block_id(state))
}

/// `LightEngine.getLightDampeningInto(from, to, direction, to.getLightDampening())` over M8's
/// light table: when neither state consults its shape for light occlusion (`canOcclude &&
/// useShapeForLightOcclusion`), the dampening of `to`; otherwise 16 when the face of `from`
/// toward `direction` and the face of `to` toward the opposite side together cover the shared
/// plane (a shape that does not count is empty), else the dampening of `to`.
pub fn light_dampening_into(from: u16, to: u16, direction: Direction) -> i32 {
    let table = VanillaLightTable;
    let (from_props, to_props) = (table.props(from), table.props(to));
    let dampening = i32::from(to_props.dampening);
    if !from_props.conditionally_opaque && !to_props.conditionally_opaque {
        return dampening;
    }
    let toward = light_direction(direction);
    let from_face = if from_props.conditionally_opaque {
        table.face(from, toward)
    } else {
        FaceMask::EMPTY
    };
    let to_face = if to_props.conditionally_opaque {
        table.face(to, toward.opposite())
    } else {
        FaceMask::EMPTY
    };
    if engine::faces_occlude(from_face, to_face) {
        OCCLUDED_DAMPENING
    } else {
        dampening
    }
}

/// The light engine's name for a direction.
fn light_direction(direction: Direction) -> engine::Direction {
    match direction {
        Direction::Down => engine::Direction::NegY,
        Direction::Up => engine::Direction::PosY,
        Direction::North => engine::Direction::NegZ,
        Direction::South => engine::Direction::PosZ,
        Direction::West => engine::Direction::NegX,
        Direction::East => engine::Direction::PosX,
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_types::ChunkPos;

    use super::*;
    use crate::growth::precipitation::view::View;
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

    /// The grass block in most tests, inside one chunk.
    const G: BlockPos = p(8, 64, 8);

    fn tick(world: &mut dyn BlockWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        random_tick(world, state, pos, random);
    }

    /// The offsets the next random tick of a spreading block will try, from a copy of its
    /// random.
    fn attempts(random: &SimpleRandom) -> Vec<(i32, i32, i32)> {
        let mut replay = random.clone();
        (0..SPREAD_ATTEMPTS)
            .map(|_| {
                let dx = replay.next_int_bounded(3) - 1;
                let dy = replay.next_int_bounded(5) - 3;
                let dz = replay.next_int_bounded(3) - 1;
                (dx, dy, dz)
            })
            .collect()
    }

    /// `random` after one tick's worth of attempt draws.
    fn after_attempts(random: &SimpleRandom) -> SimpleRandom {
        let mut replay = random.clone();
        for _ in 0..SPREAD_ATTEMPTS {
            replay.next_int_bounded(3);
            replay.next_int_bounded(5);
            replay.next_int_bounded(3);
        }
        replay
    }

    /// Dirt on the eight blocks around `center`, at its height, open to the sky.
    fn dirt_ring(world: &mut MemoryWorld, center: BlockPos) -> Vec<BlockPos> {
        let mut out = Vec::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                if (dx, dz) != (0, 0) {
                    let pos = p(center.x + dx, center.y, center.z + dz);
                    world.put(pos, s("dirt"));
                    out.push(pos);
                }
            }
        }
        out
    }

    fn same_block(a: u16, b: u16) -> bool {
        block_id(a) == block_id(b)
    }

    /// Decay: a full fluid or a block dampening 15 into the top face (or whose bottom face
    /// covers it) turns grass and mycelium into dirt with flags 3; a one-layer snow, glass,
    /// leaves, a top slab, flowing water, a torch and air keep them.
    #[test]
    fn grass_decays_under_opaque_or_fluid() {
        let killers = [
            s("stone"),
            s("water"),
            sw("water", &[("level", "8")]),
            sw("snow", &[("layers", "2")]),
            sw("snow", &[("layers", "8")]),
            sw("oak_slab", &[("type", "bottom")]),
            sw("oak_slab", &[("type", "top"), ("waterlogged", "true")]),
            sw("oak_stairs", &[("half", "bottom")]),
            s("snow_block"),
        ];
        let keepers = [
            0,
            sw("snow", &[("layers", "1")]),
            s("glass"),
            s("oak_leaves"),
            sw("oak_slab", &[("type", "top")]),
            sw("water", &[("level", "3")]),
            s("torch"),
        ];
        for base in ["grass_block", "mycelium"] {
            for &above in &killers {
                let mut world = MemoryWorld::new();
                world.put(G, s(base));
                world.put(relative(G, Direction::Up), above);
                let mut random = SimpleRandom::new(1);
                let before = random.clone();
                tick(&mut world, G, &mut random);
                assert_eq!(world.state(G), s("dirt"), "{base} under {above} decays");
                assert!(world.changed().contains(&G), "flags 3 send the change");
                assert_eq!(random, before, "decay draws nothing");
            }
            for &above in &keepers {
                let mut world = MemoryWorld::new();
                world.put(G, s(base));
                world.put(relative(G, Direction::Up), above);
                tick(&mut world, G, &mut SimpleRandom::new(1));
                assert_eq!(world.state(G), s(base), "{base} under {above} stays");
            }
        }
        // The dampening rule itself: 16 when a bottom face covers the plane, the plain
        // dampening otherwise.
        let grass = s("grass_block");
        assert_eq!(light_dampening_into(grass, s("stone"), Direction::Up), 15);
        assert_eq!(
            light_dampening_into(grass, sw("oak_slab", &[("type", "bottom")]), Direction::Up),
            OCCLUDED_DAMPENING
        );
        assert_eq!(
            light_dampening_into(grass, sw("oak_slab", &[("type", "top")]), Direction::Up),
            0
        );
        assert_eq!(
            light_dampening_into(grass, s("oak_leaves"), Direction::Up),
            1
        );
        assert_eq!(light_dampening_into(grass, 0, Direction::Up), 0);
    }

    /// Spread: four attempts at the drawn offsets (dy −3..=1); dirt that could stay alive and
    /// has no water above becomes the spreading block (flags 3) with `snowy` from the block
    /// above; coarse dirt, dirt under water or stone, buried dirt, dirt out of reach and the
    /// block itself never change.
    #[test]
    fn grass_spreads_max_local_snowy() {
        for base in ["grass_block", "mycelium"] {
            let mut world = MemoryWorld::new();
            world.put(G, s(base));
            // One exposed dirt per column around the block, at every reachable height.
            let snowy = p(7, 64, 8);
            let wet = p(9, 64, 8);
            let roofed = p(8, 64, 9);
            let coarse = p(8, 64, 7);
            let high = p(7, 65, 7);
            let buried = p(7, 64, 7);
            let low = [p(9, 63, 9), p(7, 62, 9), p(9, 61, 7)];
            let out_of_reach = p(9, 66, 9);
            for pos in [snowy, wet, roofed, high, buried, out_of_reach]
                .into_iter()
                .chain(low)
            {
                world.put(pos, s("dirt"));
            }
            world.put(coarse, s("coarse_dirt"));
            world.put(
                relative(snowy, Direction::Up),
                sw("snow", &[("layers", "1")]),
            );
            world.put(relative(wet, Direction::Up), s("water"));
            world.put(relative(roofed, Direction::Up), s("stone"));
            let targets: Vec<BlockPos> = [snowy, wet, roofed, coarse, high, buried, out_of_reach]
                .into_iter()
                .chain(low)
                .collect();
            let mut random = SimpleRandom::new(42);
            for _ in 0..400 {
                let before: Vec<u16> = targets.iter().map(|&t| world.state(t)).collect();
                let tried = attempts(&random);
                tick(&mut world, G, &mut random);
                for (i, &target) in targets.iter().enumerate() {
                    let now = world.state(target);
                    if now == before[i] {
                        continue;
                    }
                    let offset = (target.x - G.x, target.y - G.y, target.z - G.z);
                    assert!(
                        tried.contains(&offset),
                        "{target} changed without an attempt"
                    );
                    assert_eq!(before[i], s("dirt"));
                    let snowy_value = if target == snowy { "true" } else { "false" };
                    assert_eq!(now, sw(base, &[("snowy", snowy_value)]), "{target}");
                    assert!(world.changed().contains(&target), "flags 3 send it");
                }
            }
            for pos in [snowy, high].into_iter().chain(low) {
                assert!(same_block(world.state(pos), s(base)), "{pos} became {base}");
            }
            for pos in [wet, roofed, buried, out_of_reach] {
                assert_eq!(world.state(pos), s("dirt"), "{pos} keeps its dirt");
            }
            assert_eq!(world.state(coarse), s("coarse_dirt"));
            assert_eq!(world.state(snowy), sw(base, &[("snowy", "true")]));
            assert_eq!(world.state(G), s(base), "the block itself is untouched");
        }
    }

    /// The light gate reads the max-local raw brightness above: sky light minus the darkening,
    /// or block light. At night (darkening 11) nothing spreads and nothing is drawn; a block
    /// light of 9 above, or a darkening of 6, lets it spread again. Decay ignores light.
    #[test]
    fn night_darkening_stops_spread() {
        let spread_world = |darken: i32| {
            let mut world = MemoryWorld::new();
            world.put(G, s("grass_block"));
            let targets = dirt_ring(&mut world, G);
            world.context().environment.sky_darken = darken;
            (world, targets)
        };
        let grass_count = |world: &MemoryWorld, targets: &[BlockPos]| {
            targets
                .iter()
                .filter(|&&t| world.state(t) == s("grass_block"))
                .count()
        };
        // Night: 15 − 11 = 4 above the grass.
        let (mut world, targets) = spread_world(11);
        let mut random = SimpleRandom::new(7);
        let before = random.clone();
        for _ in 0..200 {
            tick(&mut world, G, &mut random);
        }
        assert_eq!(grass_count(&world, &targets), 0);
        assert_eq!(random, before, "no attempt draws below the light gate");
        // A block light of 9 above the grass passes the gate.
        world.set_block_light(relative(G, Direction::Up), 9);
        for _ in 0..200 {
            tick(&mut world, G, &mut random);
        }
        assert!(grass_count(&world, &targets) > 0);
        // Block light 8 does not.
        let (mut world, targets) = spread_world(11);
        world.set_block_light(relative(G, Direction::Up), 8);
        for _ in 0..200 {
            tick(&mut world, G, &mut random);
        }
        assert_eq!(grass_count(&world, &targets), 0);
        // Darkening 6: 9 above, enough; 7: 8, not enough.
        let (mut world, targets) = spread_world(6);
        for _ in 0..200 {
            tick(&mut world, G, &mut random);
        }
        assert!(grass_count(&world, &targets) > 0);
        let (mut world, targets) = spread_world(7);
        for _ in 0..200 {
            tick(&mut world, G, &mut random);
        }
        assert_eq!(grass_count(&world, &targets), 0);
        // At night grass still decays under stone.
        world.put(relative(G, Direction::Up), s("stone"));
        tick(&mut world, G, &mut random);
        assert_eq!(world.state(G), s("dirt"));
    }

    /// Nylium decays to netherrack under a block covering or dampening 15 into its top face
    /// (no fluid rule, no snow exception) and never spreads, whatever the light.
    #[test]
    fn nylium_decay() {
        for name in ["crimson_nylium", "warped_nylium"] {
            for (above, decays) in [
                (s("stone"), true),
                (s("netherrack"), true),
                (sw("oak_slab", &[("type", "bottom")]), true),
                (sw("snow", &[("layers", "1")]), true),
                (0, false),
                (s("water"), false),
                (s("lava"), false),
                (sw("oak_slab", &[("type", "top")]), false),
                (s("crimson_fungus"), false),
            ] {
                let mut world = MemoryWorld::new();
                world.put(G, s(name));
                world.put(relative(G, Direction::Up), above);
                tick(&mut world, G, &mut SimpleRandom::new(3));
                let expected = if decays { s("netherrack") } else { s(name) };
                assert_eq!(world.state(G), expected, "{name} under {above}");
                assert_eq!(world.changed().contains(&G), decays);
            }
            // Never spreads onto netherrack, even in full light.
            let mut world = MemoryWorld::new();
            world.put(G, s(name));
            for x in 7..=9 {
                for z in 7..=9 {
                    for y in 61..=64 {
                        if p(x, y, z) != G {
                            world.put(p(x, y, z), s("netherrack"));
                        }
                    }
                }
            }
            let mut random = SimpleRandom::new(3);
            let before = random.clone();
            for _ in 0..100 {
                tick(&mut world, G, &mut random);
            }
            assert_eq!(random, before, "nylium draws nothing");
            assert!(world.changed().is_empty());
        }
    }

    /// D9: a spread target in an unloaded chunk is skipped (its draws still made), and a
    /// spreading block whose own chunk is not loaded does nothing at all.
    #[test]
    fn unloaded_targets_skipped() {
        // Grass on the east edge of chunk (0, 0); the targets east of it lie in chunk (1, 0),
        // which reports itself unloaded while its blocks stay readable.
        let edge = p(15, 64, 8);
        let mut inner = MemoryWorld::new();
        inner.put(edge, s("grass_block"));
        let mut dirt = Vec::new();
        for dz in -1..=1 {
            for x in [14, 16] {
                let pos = p(x, 64, 8 + dz);
                inner.put(pos, s("dirt"));
                dirt.push(pos);
            }
        }
        let mut view = View::new(inner);
        view.hide(ChunkPos::new(1, 0));
        let mut random = SimpleRandom::new(11);
        let mut east_attempts = 0;
        for _ in 0..300 {
            east_attempts += attempts(&random)
                .iter()
                .filter(|&&(dx, dy, _)| dx == 1 && dy == 0)
                .count();
            let expected = after_attempts(&random);
            tick(&mut view, edge, &mut random);
            assert_eq!(random, expected, "twelve draws per tick");
        }
        assert!(east_attempts > 0, "some attempts hit the unloaded chunk");
        for &pos in &dirt {
            let expected = if pos.x == 16 {
                s("dirt")
            } else {
                s("grass_block")
            };
            assert_eq!(view.state(pos), expected, "{pos}");
        }
        // The grass's own chunk unloaded: no decay, no attempt, no draw.
        let mut inner = MemoryWorld::new();
        inner.put(G, s("grass_block"));
        inner.put(p(9, 64, 8), s("dirt"));
        let mut view = View::new(inner);
        view.hide(ChunkPos::new(0, 0));
        let mut random = SimpleRandom::new(5);
        let before = random.clone();
        for _ in 0..50 {
            random_tick(&mut view, s("grass_block"), G, &mut random);
        }
        assert_eq!(random, before);
        assert_eq!(view.state(p(9, 64, 8)), s("dirt"));
        assert_eq!(view.state(G), s("grass_block"));
    }

    /// The cached ids answer as the lookups by name did, for every state in both versions,
    /// whichever version asked first.
    #[test]
    fn cached_names_answer_as_the_lookups_did() {
        use plank_data::blocks::{BLOCKS, default_state};
        use plank_data::{GameVersion, game_data::with_version};

        for version in [GameVersion::V26_3, GameVersion::V26_4, GameVersion::V26_3] {
            with_version(version, || {
                assert_eq!(
                    plank_data::default_state!("minecraft:dirt"),
                    default_state("minecraft:dirt")
                );
                assert_eq!(
                    plank_data::block!("minecraft:snow").map(|b| b.name),
                    Some("minecraft:snow")
                );
                for block in BLOCKS {
                    for offset in 0..block.state_count() {
                        let state = block.first_state + u16::try_from(offset).unwrap();
                        let by_name = default_state("minecraft:snow")
                            .is_some_and(|snow| block_id(snow) == block_id(state));
                        assert_eq!(is_snow_layer(state), by_name, "{}", block.name);
                    }
                }
            });
        }
    }
}
