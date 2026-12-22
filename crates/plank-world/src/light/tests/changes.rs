//! Chunks missing from the working set (edge checks leave alone what depends on them) and
//! changes as they are saved (`AreaChunk::light_modified`).

use plank_types::{BlockPos, ChunkPos};

use super::{
    ChunkLight, LightKind, MEDIUM, SMALL, TestWorld, assert_matches_reference, ids, table,
};

const BLOCK: LightKind = LightKind::Block;
const SKY: LightKind = LightKind::Sky;
const CENTER: ChunkPos = ChunkPos::new(0, 0);
const EAST: ChunkPos = ChunkPos::new(1, 0);

fn lights(world: &TestWorld) -> Vec<(ChunkPos, ChunkLight)> {
    world
        .positions()
        .into_iter()
        .map(|pos| (pos, world.light_of(pos).clone()))
        .collect()
}

#[test]
fn edge_checks_keep_light_from_a_chunk_that_is_not_lit() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&SMALL, 1);
    // A roof over the chunks at x = 1: below it, sky light comes sideways from x = 15.
    world.fill((16, 20, -16), (31, 20, 31), b.stone);
    // Glowstone in the corner of (0, 0) that touches (1, 0) and (0, 1).
    world.set(15, 4, 15, b.glowstone);
    world.light_all(table());
    assert_eq!(world.level(SKY, 16, 10, 15), 14);
    assert_eq!(world.level(BLOCK, 16, 4, 15), 14);

    // The chunks at x <= 0 are unloaded and (1, 0) is loaded again with its trusted light: the
    // corners of its faces toward (1, -1) and (1, 1) are lit from x = 15, which is missing.
    for z in -1..=1 {
        for x in -1..=0 {
            world.set_lit(ChunkPos::new(x, z), false);
        }
    }
    let column: Vec<ChunkPos> = (-1..=1).map(|z| ChunkPos::new(1, z)).collect();
    let before: Vec<ChunkLight> = column
        .iter()
        .map(|&pos| world.light_of(pos).clone())
        .collect();
    world.forget_changes();
    world.set_lit(EAST, false);
    world.load_trusted(EAST, table());
    for (pos, light) in column.iter().zip(&before) {
        assert_eq!(world.light_of(*pos), light, "light of {pos}");
        assert!(!world.modified(*pos), "{pos} modified");
        for kind in [SKY, BLOCK] {
            assert_eq!(
                world.take_changed(*pos, kind),
                [0_usize; 0],
                "{kind:?} {pos}"
            );
        }
    }
}

#[test]
fn a_skipped_edge_is_checked_once_the_missing_chunk_is_lit() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&SMALL, 2);
    world.set(15, 4, 15, b.glowstone);
    // Keeps the section non-empty once the glowstone is gone (all-empty sections hide their
    // block light instead).
    world.set(0, 0, 0, b.stone);
    world.light_all(table());

    // The glowstone goes while (0, 0) is unloaded: its neighbours keep its light.
    world.set_lit(CENTER, false);
    world.set(15, 4, 15, 0);
    let stale = world.light_of(EAST).clone();
    world.set_lit(EAST, false);
    world.load_trusted(EAST, table());
    // The edge checks of (1, 0) cannot tell: the levels in question depend on (0, 0).
    assert_eq!(world.light_of(EAST), &stale);
    assert_eq!(world.level(BLOCK, 16, 4, 15), 14);

    // Lighting (0, 0) checks those positions too, and the light goes.
    world.light(CENTER, table());
    assert_eq!(world.level(BLOCK, 16, 4, 15), 0);
    assert_matches_reference(&world, table(), BLOCK);
    assert_matches_reference(&world, table(), SKY);
}

#[test]
fn light_written_and_restored_is_no_modification() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&SMALL, 1);
    world.set(15, 4, 8, b.glowstone);
    world.light_all(table());
    // Lighting from scratch is a change (from no light data at all).
    assert!(world.modified(CENTER));
    let before = lights(&world);
    world.forget_changes();

    // The glowstone checked again: its light is cleared and put back, in (1, 0) too.
    world.check_blocks(table(), &[BlockPos::new(15, 4, 8)]);
    assert!(!world.take_changed(EAST, BLOCK).is_empty());
    assert!(!world.take_changed(CENTER, BLOCK).is_empty());
    for (pos, light) in before {
        assert_eq!(world.light_of(pos), &light, "light of {pos}");
        assert!(!world.modified(pos), "{pos} modified");
    }

    // A real change counts.
    world.edit(table(), &[(15, 4, 8, 0)]);
    assert!(world.modified(CENTER));
    assert!(world.modified(EAST));
    assert!(!world.modified(ChunkPos::new(-1, 0)));
}

#[test]
fn a_relight_with_the_same_result_is_no_modification() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    world.fill((-16, 2, -16), (31, 2, 31), b.stone);
    world.set(4, 3, 4, b.glowstone);
    world.light_all(table());
    let positions = world.positions();
    world.relight(table(), &positions);
    let relit = lights(&world);

    // Relighting again gives the same light: every section is reported, nothing is modified.
    world.forget_changes();
    world.relight(table(), &positions);
    for (pos, light) in relit {
        assert_eq!(world.light_of(pos), &light, "light of {pos}");
        assert!(!world.modified(pos), "{pos} modified");
        assert_eq!(world.take_changed(pos, SKY).len(), 6, "{pos}");
    }

    // Light that differs is.
    let sections = world.light_of(CENTER).len();
    world.chunk_mut(CENTER).light = ChunkLight::null(sections);
    world.forget_changes();
    world.relight(table(), &positions);
    assert!(world.modified(CENTER));
    assert!(!world.modified(EAST));
}
