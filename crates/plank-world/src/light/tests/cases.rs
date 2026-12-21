//! Hand-computed light levels (LT §6.6).

use plank_types::ChunkPos;

use super::{LightKind, MEDIUM, TestWorld, assert_matches_reference, ids, normalised, table};

const BLOCK: LightKind = LightKind::Block;
const SKY: LightKind = LightKind::Sky;

#[test]
fn torch_diamond_in_open_air() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    world.set(8, 24, 8, b.torch);
    world.light_all(table());

    for dx in -14..=14_i32 {
        for dy in -14..=14_i32 {
            for dz in -14..=14_i32 {
                let distance = dx.abs() + dy.abs() + dz.abs();
                let expected = u8::try_from((14 - distance).max(0)).unwrap();
                assert_eq!(
                    world.level(BLOCK, 8 + dx, 24 + dy, 8 + dz),
                    expected,
                    "offset ({dx}, {dy}, {dz})"
                );
            }
        }
    }
    assert_matches_reference(&world, table(), BLOCK);
    // Open air: sky light is 15 wherever there is data.
    assert_eq!(world.level(SKY, 8, 25, 8), 15);
    assert_eq!(world.level(SKY, 8, 24, 8), 15);
    assert_matches_reference(&world, table(), SKY);
}

#[test]
fn torch_light_crosses_chunk_border() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let center = ChunkPos::new(0, 0);
    // Order 1: the torch's chunk first, its neighbours later (their edge checks pull the
    // light in). Order 2: the torch's chunk last (it writes into its lit neighbours).
    let mut first = TestWorld::new(&MEDIUM, 1);
    first.set(1, 24, 8, b.torch);
    first.light(center, table());
    assert_eq!(first.level(BLOCK, 0, 24, 8), 13);
    for pos in first.positions() {
        if pos != center {
            first.light(pos, table());
        }
    }

    let mut last = TestWorld::new(&MEDIUM, 1);
    last.set(1, 24, 8, b.torch);
    for pos in last.positions() {
        if pos != center {
            last.light(pos, table());
        }
    }
    last.light(center, table());

    for world in [&first, &last] {
        for x in -12..=1 {
            let expected = u8::try_from(14 - (1 - x)).unwrap();
            assert_eq!(world.level(BLOCK, x, 24, 8), expected, "x = {x}");
        }
        assert_eq!(world.level(BLOCK, -13, 24, 8), 0);
        assert_eq!(world.level(BLOCK, -1, 20, 5), 14 - 2 - 4 - 3);
        assert!(world.nibble(BLOCK, ChunkPos::new(-1, 0), 1).is_init());
        assert_matches_reference(world, table(), BLOCK);
    }
    for pos in first.positions() {
        assert_eq!(
            normalised(first.light_of(pos).nibbles(BLOCK)),
            normalised(last.light_of(pos).nibbles(BLOCK)),
            "block light of {pos}"
        );
    }
}

#[test]
fn glowstone_under_bottom_slab() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    world.set(8, 24, 8, b.glowstone);
    world.set(8, 25, 8, b.slab_bottom);
    world.light_all(table());

    assert_eq!(world.level(BLOCK, 8, 24, 8), 15);
    // The slab's full bottom face stops the light from below; it is lit from the side
    // (dampening 0) through its half-height side faces.
    assert_eq!(world.level(BLOCK, 9, 25, 8), 13);
    assert_eq!(world.level(BLOCK, 8, 25, 8), 12);
    // Above the slab: 11 (it would be 13 without the slab).
    assert_eq!(world.level(BLOCK, 8, 26, 8), 11);
    assert_eq!(world.level(BLOCK, 8, 23, 8), 14);
    assert_matches_reference(&world, table(), BLOCK);
}

#[test]
fn stair_open_side_passes_full_side_blocks() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    // The stair's full side faces +X; its -X side is only half height.
    let mut open = TestWorld::new(&MEDIUM, 1);
    open.set(8, 24, 8, b.stair_east);
    open.set(7, 24, 8, b.torch);
    open.light_all(table());
    assert_eq!(open.level(BLOCK, 8, 24, 8), 13);
    // Light cannot leave through the full side: around it instead (12 without the stair).
    assert_eq!(open.level(BLOCK, 9, 24, 8), 10);
    assert_matches_reference(&open, table(), BLOCK);

    let mut full = TestWorld::new(&MEDIUM, 1);
    full.set(8, 24, 8, b.stair_east);
    full.set(9, 24, 8, b.torch);
    full.light_all(table());
    // Not through the full side: through the top or the north/south sides, one step longer.
    assert_eq!(full.level(BLOCK, 8, 24, 8), 11);
    assert_matches_reference(&full, table(), BLOCK);
}

#[test]
fn sky_under_one_leaves_block() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    world.fill((-16, 40, -16), (31, 40, 31), b.stone);
    world.set(8, 40, 8, b.leaves);
    world.light_all(table());

    assert_eq!(world.level(SKY, 8, 41, 8), 15);
    assert_eq!(world.level(SKY, 8, 40, 8), 14);
    assert_eq!(world.level(SKY, 8, 39, 8), 13);
    assert_eq!(world.level(SKY, 8, 38, 8), 12);
    assert_eq!(world.level(SKY, 9, 39, 8), 12);
    assert_eq!(world.level(SKY, 11, 39, 8), 10);
    assert_eq!(world.level(SKY, 8, 30, 8), 4);
    assert_eq!(world.level(SKY, -10, 39, -10), 0);
    assert_eq!(world.level(SKY, 7, 40, 8), 0); // stone
    assert_matches_reference(&world, table(), SKY);
}

#[test]
fn water_column_dampens_by_one() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    world.fill((-16, 20, -16), (31, 35, 31), b.water);
    world.light_all(table());

    assert_eq!(world.level(SKY, 8, 36, 8), 15);
    for y in 20..=35 {
        let expected = u8::try_from((14 - (35 - y)).max(0)).unwrap();
        assert_eq!(world.level(SKY, 8, y, 8), expected, "y = {y}");
        assert_eq!(world.level(SKY, -16, y, 31), expected, "corner, y = {y}");
    }
    assert_matches_reference(&world, table(), SKY);
}

#[test]
fn roof_place_and_remove_restores_bytes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    // Everything in section 0, so no section changes emptiness.
    world.fill((-16, 2, -16), (31, 2, 31), b.stone);
    world.set(4, 3, 4, b.torch);
    world.light_all(table());
    let before: Vec<_> = world
        .positions()
        .into_iter()
        .map(|pos| (pos, world.light_of(pos).clone()))
        .collect();

    let roof: Vec<_> = (5..=11)
        .flat_map(|z| (5..=11).map(move |x| (x, 12, z, b.stone)))
        .collect();
    world.edit(table(), &roof);
    // Under the middle of the 7×7 roof: 15 at the open column x = 4, then one less per step.
    assert_eq!(world.level(SKY, 8, 11, 8), 11);
    assert_eq!(world.level(SKY, 8, 13, 8), 15);
    assert_matches_reference(&world, table(), SKY);
    assert_matches_reference(&world, table(), BLOCK);

    let removal: Vec<_> = roof.iter().map(|&(x, y, z, _)| (x, y, z, 0)).collect();
    world.edit(table(), &removal);
    for (pos, light) in before {
        for kind in [SKY, BLOCK] {
            assert_eq!(
                normalised(world.light_of(pos).nibbles(kind)),
                normalised(light.nibbles(kind)),
                "{kind:?} light of {pos}"
            );
        }
    }
}

#[test]
fn batch_relight_matches_the_reference() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let mut world = TestWorld::new(&MEDIUM, 1);
    world.fill((-16, 2, -16), (31, 2, 31), b.stone);
    world.fill((0, 12, 0), (9, 12, 9), b.slab_top);
    world.set(4, 3, 4, b.glowstone);
    world.set(-3, 30, 20, b.torch);
    world.light_all(table());
    let lit: Vec<_> = world
        .positions()
        .into_iter()
        .map(|pos| (pos, world.light_of(pos).clone()))
        .collect();

    let positions = world.positions();
    assert_eq!(world.relight(table(), &positions), 9);
    for kind in [SKY, BLOCK] {
        assert_matches_reference(&world, table(), kind);
        for pos in &positions {
            assert_eq!(world.take_changed(*pos, kind).len(), 6, "{kind:?} {pos}");
        }
    }
    for (pos, light) in lit {
        assert_eq!(
            normalised(world.light_of(pos).nibbles(BLOCK)),
            normalised(light.nibbles(BLOCK)),
            "block light of {pos}"
        );
    }
}
