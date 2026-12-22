//! Property test: lighting a world and then applying random edits incrementally gives the
//! same light as lighting the edited world from scratch (LT §6.6), and both equal the
//! reference.

use proptest::prelude::*;

use super::{LightKind, SMALL, TestWorld, assert_matches_reference, ids, normalised, table};

/// The states edits draw from (air is the most common).
fn palette() -> Vec<u16> {
    let b = ids();
    vec![
        0,
        0,
        0,
        b.stone,
        b.glass,
        b.glowstone,
        b.torch,
        b.water,
        b.lava,
        b.leaves,
        b.slab_bottom,
        b.slab_top,
        b.slab_double,
        b.stair_east,
    ]
}

/// A world of 3×3 chunks whose every section holds an anchor block at its lowest corner, so
/// every light section has data and section emptiness never changes.
fn anchored() -> TestWorld {
    let mut world = TestWorld::new(&SMALL, 1);
    for cz in -1..=1 {
        for cx in -1..=1 {
            for section in 0..2 {
                world.set(cx * 16, section * 16, cz * 16, ids().stone);
            }
        }
    }
    world
}

fn is_anchor(x: i32, y: i32, z: i32) -> bool {
    (x | y | z).trailing_zeros() >= 4
}

/// A block anywhere in the 3×3 chunks.
fn any_block() -> impl Strategy<Value = (i32, i32, i32, usize)> {
    (-16..32_i32, 0..32_i32, -16..32_i32, 0..14_usize)
}

/// A block in the centre chunk.
fn centre_block() -> impl Strategy<Value = (i32, i32, i32, usize)> {
    (0..16_i32, 0..32_i32, 0..16_i32, 0..14_usize)
}

fn resolve(blocks: &[(i32, i32, i32, usize)]) -> Vec<(i32, i32, i32, u16)> {
    let palette = palette();
    blocks
        .iter()
        .filter(|&&(x, y, z, _)| !is_anchor(x, y, z))
        .map(|&(x, y, z, choice)| (x, y, z, palette[choice]))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn incremental_equals_from_scratch(
        initial in prop::collection::vec(any_block(), 0..60),
        rounds in prop::collection::vec(prop::collection::vec(centre_block(), 1..16), 1..4),
    ) {
        plank_mojang::testing::install_registries().expect("official server jar");
        let initial = resolve(&initial);
        let rounds: Vec<_> = rounds.iter().map(|round| resolve(round)).collect();

        let mut incremental = anchored();
        for &(x, y, z, state) in &initial {
            incremental.set(x, y, z, state);
        }
        incremental.light_all(table());
        for round in &rounds {
            incremental.edit(table(), round);
        }

        let mut scratch = anchored();
        for &(x, y, z, state) in initial.iter().chain(rounds.iter().flatten()) {
            scratch.set(x, y, z, state);
        }
        scratch.light_all(table());

        for pos in scratch.positions() {
            for kind in [LightKind::Sky, LightKind::Block] {
                prop_assert_eq!(
                    normalised(incremental.light_of(pos).nibbles(kind)),
                    normalised(scratch.light_of(pos).nibbles(kind)),
                    "{:?} light of {}", kind, pos
                );
            }
        }
        for kind in [LightKind::Sky, LightKind::Block] {
            assert_matches_reference(&scratch, table(), kind);
        }
    }
}
