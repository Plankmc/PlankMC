//! Per-state block properties the world model needs on hot paths (section counts, heightmaps,
//! the random-tick lists), precomputed once into a table indexed by state id.
//!
//! Vanilla answers these with `BlockState` methods and block tags; looking them up through
//! names and tag lists for every block of every section would be far too slow, so the table
//! is built on first use from the generated data. It is read-only after that, which the domain
//! layer allows.

use std::sync::OnceLock;

use plank_data::blocks::{self, BLOCKS};
use plank_data::physics;
use plank_data::tags::registry_tag;

/// Not one of the air blocks (`!BlockState.isAir()`): counted in `non_air`, matched by the
/// `WORLD_SURFACE` heightmaps.
pub const NOT_AIR: u8 = 1;
/// The fluid state is not empty (water, lava, waterlogged blocks, ...).
pub const FLUID: u8 = 2;
/// In the block tag `minecraft:blocks_motion_in_heightmap` (`OCEAN_FLOOR`, `MOTION_BLOCKING`).
pub const MOTION_TAG: u8 = 4;
/// In the block tag `minecraft:blocks_motion_in_heightmap_no_leaves`
/// (`MOTION_BLOCKING_NO_LEAVES`).
pub const MOTION_NO_LEAVES_TAG: u8 = 8;
/// Exactly `minecraft:air`: the only block heightmap priming skips without testing it
/// (`!state.is(Blocks.AIR)`, V `Heightmap.java:61`); `cave_air` and `void_air` are tested.
pub const PLAIN_AIR: u8 = 16;
/// The state randomly ticks (`BlockState.isRandomlyTicking()`, the data probe's `random_ticks`):
/// sections list the positions of such states (M9 design D10). Liquids follow their fluid, so
/// lava ticks and water does not.
pub const RANDOM_TICKS: u8 = 32;

/// One table per served version: the block tags (and so the heightmap flags) are the
/// running version's, and a process can serve both.
static V26_3: OnceLock<Box<[u8; plank_data::blocks::STATE_SLOTS]>> = OnceLock::new();
static V26_4: OnceLock<Box<[u8; plank_data::blocks::STATE_SLOTS]>> = OnceLock::new();

/// The flags of block state `state` (a combination of the constants in this module). Unknown
/// state ids have no flags.
pub fn block_flags(state: u16) -> u8 {
    flags_table()[usize::from(state)]
}

/// The running version's whole table, resolved once (built once per version): a caller that
/// reads the flags of many states in one operation takes this and indexes it, instead of
/// re-resolving the version's table for every block.
pub(crate) fn flags_table() -> &'static [u8; plank_data::blocks::STATE_SLOTS] {
    match plank_data::game_data::current() {
        plank_data::GameVersion::V26_3 => V26_3.get_or_init(build),
        plank_data::GameVersion::V26_4 => V26_4.get_or_init(build),
    }
}

/// Builds the table: one byte per state id.
fn build() -> Box<[u8; plank_data::blocks::STATE_SLOTS]> {
    let tagged = |name: &str| {
        let mut members = vec![false; BLOCKS.len()];
        if let Some(tag) = registry_tag("minecraft:block", name) {
            for &id in tag.ids {
                if let Some(member) = members.get_mut(id as usize) {
                    *member = true;
                }
            }
        }
        members
    };
    let motion = tagged("minecraft:blocks_motion_in_heightmap");
    let motion_no_leaves = tagged("minecraft:blocks_motion_in_heightmap_no_leaves");

    let mut table = vec![0u8; plank_data::blocks::STATE_SLOTS];
    for (index, block) in BLOCKS.iter().enumerate() {
        let mut base = 0;
        if !blocks::is_air(block.first_state) {
            base |= NOT_AIR;
        }
        if block.name == "minecraft:air" {
            base |= PLAIN_AIR;
        }
        if motion[index] {
            base |= MOTION_TAG;
        }
        if motion_no_leaves[index] {
            base |= MOTION_NO_LEAVES_TAG;
        }
        let first = usize::from(block.first_state);
        for (offset, slot) in table
            .iter_mut()
            .skip(first)
            .take(block.state_count())
            .enumerate()
        {
            let state = u16::try_from(first + offset).unwrap_or(u16::MAX);
            let mut flags = base;
            if blocks::has_fluid(state) {
                flags |= FLUID;
            }
            if physics::state(state).is_some_and(|p| p.random_ticks) {
                flags |= RANDOM_TICKS;
            }
            *slot = flags;
        }
    }
    match table.into_boxed_slice().try_into() {
        Ok(table) => table,
        Err(_) => unreachable!("the table has one entry per state id"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(name: &str, properties: &[(&str, &str)]) -> u8 {
        let block = blocks::block(name).unwrap();
        block_flags(block.state_with(properties).unwrap())
    }

    /// One table per version: asking in both orders in one process gives each version's own
    /// flags (the block tags are version-selected), and neither build leaks into the other.
    #[test]
    fn the_table_is_per_version() {
        use plank_data::GameVersion;
        use plank_data::game_data::with_version;
        plank_mojang::testing::install_registries().expect("official server jar");

        let expected = |version: GameVersion| with_version(version, build).to_vec();
        let old = expected(GameVersion::V26_3);
        let new = expected(GameVersion::V26_4);
        let check = |version: GameVersion, expected: &[u8]| {
            with_version(version, || {
                let count = u16::try_from(plank_data::blocks::STATE_COUNT).unwrap();
                for state in 0..=count {
                    let got = block_flags(state);
                    let want = expected[usize::from(state)];
                    assert_eq!(got, want, "{version}: state {state}");
                }
            });
        };
        for _ in 0..2 {
            check(GameVersion::V26_4, &new);
            check(GameVersion::V26_3, &old);
        }
    }

    /// The table resolved once answers exactly the per-state lookups, in both versions.
    #[test]
    fn flags_table_matches_block_flags_in_both_versions() {
        use plank_data::GameVersion;
        use plank_data::game_data::with_version;
        plank_mojang::testing::install_registries().expect("official server jar");

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            with_version(version, || {
                let table = flags_table();
                let count = u16::try_from(plank_data::blocks::STATE_COUNT).unwrap();
                for state in 0..=count {
                    assert_eq!(
                        table[usize::from(state)],
                        block_flags(state),
                        "{version}: {state}"
                    );
                }
                assert_eq!(table[usize::from(u16::MAX)], 0, "{version}");
            });
        }
    }

    #[test]
    fn air_blocks() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(flags("minecraft:air", &[]), PLAIN_AIR);
        // cave_air and void_air are air but not plain air: priming tests them (and they never
        // match a heightmap).
        assert_eq!(flags("minecraft:cave_air", &[]), 0);
        assert_eq!(flags("minecraft:void_air", &[]), 0);
    }

    #[test]
    fn solid_blocks_block_motion() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let all = NOT_AIR | MOTION_TAG | MOTION_NO_LEAVES_TAG;
        assert_eq!(flags("minecraft:stone", &[]), all);
        // Grass spreads on random ticks.
        assert_eq!(flags("minecraft:grass_block", &[]), all | RANDOM_TICKS);
        assert_eq!(flags("minecraft:bedrock", &[]), all);
    }

    #[test]
    fn leaves_block_motion_except_for_the_no_leaves_heightmap() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // The default state (distance 7, not persistent) randomly ticks (decay).
        let dry = flags("minecraft:oak_leaves", &[("waterlogged", "false")]);
        assert_eq!(dry, NOT_AIR | MOTION_TAG | RANDOM_TICKS);
        let wet = flags("minecraft:oak_leaves", &[("waterlogged", "true")]);
        assert_eq!(wet, NOT_AIR | MOTION_TAG | FLUID | RANDOM_TICKS);
        assert_eq!(
            flags("minecraft:azalea_leaves", &[("waterlogged", "false")]),
            NOT_AIR | MOTION_TAG | RANDOM_TICKS
        );
        let attached = flags(
            "minecraft:oak_leaves",
            &[("distance", "1"), ("waterlogged", "false")],
        );
        assert_eq!(attached, NOT_AIR | MOTION_TAG);
        let placed = flags(
            "minecraft:oak_leaves",
            &[("persistent", "true"), ("waterlogged", "false")],
        );
        assert_eq!(placed, NOT_AIR | MOTION_TAG);
    }

    #[test]
    fn fluids_and_plants() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(flags("minecraft:water", &[]), NOT_AIR | FLUID);
        assert_eq!(flags("minecraft:water", &[("level", "8")]), NOT_AIR | FLUID);
        // Lava's fluid randomly ticks, water's does not.
        assert_eq!(flags("minecraft:lava", &[]), NOT_AIR | FLUID | RANDOM_TICKS);
        assert_eq!(
            flags("minecraft:lava", &[("level", "3")]),
            NOT_AIR | FLUID | RANDOM_TICKS
        );
        assert_eq!(flags("minecraft:seagrass", &[]), NOT_AIR | FLUID);
        // Grass and flowers are not air but block no motion.
        assert_eq!(flags("minecraft:short_grass", &[]), NOT_AIR);
        assert_eq!(flags("minecraft:dandelion", &[]), NOT_AIR);
        // A waterlogged slab blocks motion and holds water.
        let slab = flags(
            "minecraft:oak_slab",
            &[("type", "bottom"), ("waterlogged", "true")],
        );
        assert_eq!(slab, NOT_AIR | MOTION_TAG | MOTION_NO_LEAVES_TAG | FLUID);
    }

    #[test]
    fn every_state_has_consistent_flags() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let count = u16::try_from(plank_data::blocks::STATE_COUNT).unwrap();
        for state in 0..count {
            let f = block_flags(state);
            assert_eq!(f & NOT_AIR != 0, !blocks::is_air(state), "state {state}");
            assert_eq!(f & FLUID != 0, blocks::has_fluid(state), "state {state}");
            let ticks = physics::state(state).unwrap().random_ticks;
            assert_eq!(f & RANDOM_TICKS != 0, ticks, "state {state}");
            // Everything in the no-leaves tag is also in the full tag.
            if f & MOTION_NO_LEAVES_TAG != 0 {
                assert!(f & MOTION_TAG != 0, "state {state}");
            }
        }
        assert_eq!(block_flags(count), 0);
        assert_eq!(block_flags(u16::MAX), 0);
    }

    #[test]
    fn random_ticks_follow_the_probe() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let ticks =
            |name: &str, properties: &[(&str, &str)]| flags(name, properties) & RANDOM_TICKS != 0;
        assert!(ticks("minecraft:wheat", &[("age", "0")]));
        assert!(!ticks("minecraft:wheat", &[("age", "7")]));
        // Lit redstone ore turns unlit on a random tick (the M9 test vehicle, D27).
        assert!(ticks("minecraft:redstone_ore", &[("lit", "true")]));
        assert!(!ticks("minecraft:redstone_ore", &[("lit", "false")]));
        assert!(!ticks("minecraft:water", &[]));
        assert!(!ticks("minecraft:stone", &[]));
        assert!(!ticks("minecraft:air", &[]));
    }
}
