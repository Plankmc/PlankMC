//! Section states against the M3 experiments on a real Paper 26.3 (E1–E5) and dimensions
//! without sky light.

use plank_data::dimension::dimension_type;
use plank_types::ChunkPos;

use super::{LightKind, LightNibble, TestWorld, assert_matches_reference, ids, overworld, table};
use crate::Chunk;

const BLOCK: LightKind = LightKind::Block;
const SKY: LightKind = LightKind::Sky;
const CENTER: ChunkPos = ChunkPos::new(0, 0);

/// Classic flat (bedrock, two dirt, grass at y −64..−61) on a 5×5 square, all lit.
fn classic_flat() -> TestWorld {
    let b = ids();
    let mut world = TestWorld::new(overworld(), 2);
    world.fill((-32, -64, -32), (47, -64, 47), b.bedrock);
    world.fill((-32, -63, -32), (47, -62, 47), b.dirt);
    world.fill((-32, -61, -32), (47, -61, 47), b.grass);
    world.light_all(table());
    world
}

/// States per light section: `expected[i]` for the first sections, Null after.
fn assert_states(world: &TestWorld, kind: LightKind, pos: ChunkPos, expected: &[u8]) {
    let states = world.states(kind, pos);
    let mut want = expected.to_vec();
    want.resize(states.len(), 0);
    assert_eq!(states, want, "{kind:?} states of {pos}");
}

#[test]
fn flat_chunk_matches_paper_and_simple_light() {
    let world = classic_flat();
    // E2, fresh chunk packet: sky mask [1, 2], empty sky [0], empty block [0, 1, 2].
    for pos in [CENTER, ChunkPos::new(1, -1)] {
        assert_states(&world, SKY, pos, &[1, 2, 2]);
        assert_states(&world, BLOCK, pos, &[1, 1, 1]);
    }
    assert_eq!(
        world.nibble(SKY, CENTER, -3),
        &LightNibble::Init(crate::LightLayer::filled(15))
    );
    assert_eq!(world.level(SKY, 3, -60, 3), 15);
    assert_eq!(world.level(SKY, 3, -61, 3), 0);

    // fill_simple_light is exact for classic flat (R34).
    let b = ids();
    let mut chunk = Chunk::empty(CENTER, overworld(), 0);
    for z in 0..16 {
        for x in 0..16 {
            chunk.set_block(x, -64, z, b.bedrock);
            chunk.set_block(x, -63, z, b.dirt);
            chunk.set_block(x, -62, z, b.dirt);
            chunk.set_block(x, -61, z, b.grass);
        }
    }
    chunk.fill_simple_light(true);
    for kind in [SKY, BLOCK] {
        assert_eq!(
            chunk.light().nibbles(kind),
            world.light_of(CENTER).nibbles(kind),
            "{kind:?}"
        );
    }
}

/// The 3×3×3 rule: light section `y` of a chunk has data iff a world section `y − 1`, `y` or
/// `y + 1` is non-empty in the chunk or one of its 8 neighbours.
fn rule(world: &TestWorld, pos: ChunkPos, section_y: i32) -> bool {
    (-1..=1).any(|dy| {
        (-1..=1).any(|dz| {
            (-1..=1).any(|dx| {
                let y = section_y + dy;
                let base = y * 16;
                (0..16).any(|ly| {
                    let wy = base + ly;
                    (0..16).any(|lz| {
                        (0..16).any(|lx| {
                            world.block((pos.x + dx) * 16 + lx, wy, (pos.z + dz) * 16 + lz) != 0
                        })
                    })
                })
            })
        })
    })
}

#[test]
fn three_by_three_by_three_rule() {
    let b = ids();
    let mut world = TestWorld::new(overworld(), 2);
    world.fill((-32, -64, -32), (47, -64, 47), b.bedrock);
    world.fill((-32, -63, -32), (47, -62, 47), b.dirt);
    world.fill((-32, -61, -32), (47, -61, 47), b.grass);
    // E5: a single block at y = 100 (section 6).
    world.set(8, 100, 8, b.stone);
    world.light_all(table());

    for dz in -1..=1 {
        for dx in -1..=1 {
            let pos = ChunkPos::new(dx, dz);
            for section_y in -5..=20 {
                let expected = rule(&world, pos, section_y);
                for kind in [SKY, BLOCK] {
                    assert_eq!(
                        !world.nibble(kind, pos, section_y).is_null(),
                        expected,
                        "{kind:?} {pos} section {section_y}"
                    );
                }
            }
            // E5: sections 5..=7 have data, −2..=4 stay Null; block light is all Uninit.
            let block = world.states(BLOCK, pos);
            assert_eq!(&block[..3], &[1, 1, 1]);
            assert!(block[3..10].iter().all(|&s| s == 0), "{pos}: {block:?}");
            assert_eq!(&block[10..13], &[1, 1, 1]);
            assert!(block[13..].iter().all(|&s| s == 0));
            // Sky above each chunk's own top section is Init all 15.
            let sky_top = if pos == CENTER { 7 } else { 5 };
            for section_y in sky_top..=7 {
                assert_eq!(
                    world.nibble(SKY, pos, section_y),
                    &LightNibble::Init(crate::LightLayer::filled(15)),
                    "{pos} sky section {section_y}"
                );
            }
        }
    }
    assert_eq!(world.level(SKY, 8, 99, 8), 14);
    assert_eq!(world.level(SKY, 8, 101, 8), 15);
}

#[test]
fn pillar_initialises_neighbour_sky_full() {
    // E5: a stone pillar from y = −60 to 30 makes the neighbours' sky sections −3..=2 Init all
    // 15 (their own top non-empty section is −4).
    let b = ids();
    let mut world = TestWorld::new(overworld(), 2);
    world.fill((-32, -64, -32), (47, -64, 47), b.bedrock);
    world.fill((-32, -63, -32), (47, -62, 47), b.dirt);
    world.fill((-32, -61, -32), (47, -61, 47), b.grass);
    world.fill((8, -60, 8), (8, 30, 8), b.stone);
    world.light_all(table());
    for pos in [ChunkPos::new(1, 0), ChunkPos::new(-1, -1)] {
        for section_y in -3..=2 {
            assert_eq!(
                world.nibble(SKY, pos, section_y),
                &LightNibble::Init(crate::LightLayer::filled(15)),
                "{pos} section {section_y}"
            );
        }
        assert!(world.nibble(SKY, pos, 3).is_null());
    }
    // Open sky beside the pillar, its shadow lit from the sides.
    assert_eq!(world.level(SKY, 9, 0, 8), 15);
    assert_eq!(world.level(SKY, 8, 31, 8), 15);
    assert_eq!(world.level(SKY, 8, -61, 8), 0);
}

#[test]
fn init_all_zero_after_place_and_remove() {
    // E2: a torch placed and removed at (8, −60, 8) leaves block sections 1 and 2 (light
    // indices) Init with 2048 zero bytes and 0 empty; the side neighbours get the same in 1.
    let b = ids();
    let mut world = classic_flat();
    for pos in world.positions() {
        world.take_changed(pos, BLOCK);
    }
    world.edit(table(), &[(8, -60, 8, b.torch)]);
    assert_eq!(world.level(BLOCK, 8, -60, 8), 14);
    assert_eq!(world.take_changed(CENTER, BLOCK), [1, 2]);
    world.edit(table(), &[(8, -60, 8, 0)]);

    let zero = LightNibble::Init(crate::LightLayer::filled(0));
    let block = world.light_of(CENTER).nibbles(BLOCK);
    assert_eq!(block[0], LightNibble::Uninit);
    assert_eq!(block[1], zero);
    assert_eq!(block[2], zero);
    for side in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let pos = ChunkPos::new(side.0, side.1);
        let block = world.light_of(pos).nibbles(BLOCK);
        assert_eq!(block[1], zero, "{pos}");
        assert_eq!(block[0], LightNibble::Uninit, "{pos}");
        assert_eq!(block[2], LightNibble::Uninit, "{pos}");
    }
    // Too far for the corners.
    assert_states(&world, BLOCK, ChunkPos::new(1, 1), &[1, 1, 1]);
    // Sky light is unchanged.
    assert_states(&world, SKY, CENTER, &[1, 2, 2]);
    assert_eq!(world.level(SKY, 8, -60, 8), 15);
}

#[test]
fn hidden_block_nibbles_after_removal() {
    // E3: glowstone placed at y = −30 (section −2) and removed: light index 2 becomes Init
    // all zero, sections −2 and −1 are Hidden (no packet bit, nothing saved).
    let b = ids();
    let mut world = classic_flat();
    let sky_before = world.states(SKY, CENTER);
    world.edit(table(), &[(8, -30, 8, b.glowstone)]);
    assert_eq!(world.level(BLOCK, 8, -29, 8), 14);
    assert!(world.nibble(SKY, CENTER, -1).is_init());
    world.edit(table(), &[(8, -30, 8, 0)]);

    let zero = crate::LightLayer::filled(0);
    let block = world.light_of(CENTER).nibbles(BLOCK);
    assert_eq!(block[0], LightNibble::Uninit);
    assert_eq!(block[1], LightNibble::Uninit);
    assert_eq!(block[2], LightNibble::Init(zero.clone()));
    assert_eq!(block[3], LightNibble::Hidden(zero.clone()));
    assert_eq!(block[4], LightNibble::Hidden(zero.clone()));
    assert!(block[5..].iter().all(LightNibble::is_null));
    // The east neighbour: lit in section −2 (hidden now); never lit in section −1 (Null).
    let east = world.light_of(ChunkPos::new(1, 0)).nibbles(BLOCK);
    assert_eq!(east[3], LightNibble::Hidden(zero));
    assert_eq!(east[4], LightNibble::Null);
    // Sky: the sections the glowstone initialised are Null again, the rest is restored.
    assert_eq!(world.states(SKY, CENTER), sky_before);
    assert_eq!(world.level(SKY, 8, -40, 8), 15);
}

#[test]
fn nether_has_no_sky_engine() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let b = ids();
    let nether = dimension_type("minecraft:the_nether").unwrap();
    assert!(!nether.has_skylight);
    let mut world = TestWorld::new(nether, 1);
    world.fill((-16, 0, -16), (31, 3, 31), b.stone);
    world.set(8, 64, 8, b.glowstone);
    world.light_all(table());
    world.edit(table(), &[(4, 10, 4, b.torch), (8, 64, 8, 0)]);

    for pos in world.positions() {
        assert!(
            world
                .light_of(pos)
                .nibbles(SKY)
                .iter()
                .all(LightNibble::is_null)
        );
        assert!(world.light_of(pos).emptiness(SKY).is_none());
        assert!(world.take_changed(pos, SKY).is_empty());
        assert!(world.light_of(pos).emptiness(BLOCK).is_some());
    }
    assert_eq!(world.level(BLOCK, 4, 10, 4), 14);
    assert_eq!(world.level(BLOCK, 8, 63, 8), 0);
    assert_matches_reference(&world, table(), BLOCK);
}
