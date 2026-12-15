#![allow(missing_docs, clippy::unwrap_used)]

use plank_data::blocks::default_state;
use plank_data::dimension::dimension_type;
use plank_data::registry::static_registry;
use plank_types::ChunkPos;
use plank_world::{BlockEntity, Chunk, HeightmapKind, LocalPos};
use plank_worldgen::biome_id;
use plank_worldgen::region::{GenerationRegion, GenerationStage, RegionErrorKind};

fn chunk(pos: ChunkPos, biome: u32) -> Chunk {
    Chunk::empty(pos, dimension_type("minecraft:overworld").unwrap(), biome)
}

fn square(target: ChunkPos, radius: i32, reverse: bool) -> Vec<Chunk> {
    let plains = biome_id("minecraft:plains").unwrap();
    let mut chunks = Vec::new();
    for z in target.z - radius..=target.z + radius {
        for x in target.x - radius..=target.x + radius {
            chunks.push(chunk(ChunkPos::new(x, z), plains));
        }
    }
    if reverse {
        chunks.reverse();
    }
    chunks
}

#[test]
fn world_coordinates_route_across_negative_chunk_boundaries() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let target = ChunkPos::new(-1, 0);
    let chunks = (-2..=1)
        .map(|x| chunk(ChunkPos::new(x, 0), biome_id("minecraft:plains").unwrap()))
        .collect();
    let mut region = GenerationRegion::new(GenerationStage::Features, target, chunks).unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    for x in [-17, -16, -1, 0, 15, 16] {
        region.set_block(x, 12, 0, stone).unwrap();
        assert_eq!(region.block(x, 12, 0).unwrap(), stone);
    }
    for (chunk_x, local_x) in [(-2, 15), (-1, 0), (-1, 15), (0, 0), (0, 15), (1, 0)] {
        assert_eq!(
            region
                .chunk(ChunkPos::new(chunk_x, 0))
                .unwrap()
                .block(local_x, 12, 0),
            stone
        );
    }
}

#[test]
fn writes_outside_the_region_or_build_height_fail_explicitly() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let target = ChunkPos::new(0, 0);
    let mut region =
        GenerationRegion::new(GenerationStage::Features, target, square(target, 1, false)).unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    assert_eq!(
        region.set_block(32, 0, 0, stone).unwrap_err().kind(),
        RegionErrorKind::OutsideRegion
    );
    assert_eq!(
        region.set_block(0, -65, 0, stone).unwrap_err().kind(),
        RegionErrorKind::OutsideBuildHeight
    );
    assert_eq!(
        region.set_block(0, 320, 0, stone).unwrap_err().kind(),
        RegionErrorKind::OutsideBuildHeight
    );
}

#[test]
fn biome_height_block_entities_and_post_processing_route_to_the_owner() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let target = ChunkPos::new(-1, 1);
    let plains = biome_id("minecraft:plains").unwrap();
    let desert = biome_id("minecraft:desert").unwrap();
    let mut west = chunk(target, plains);
    west.set_block(15, 10, 0, default_state("minecraft:stone").unwrap());
    let east_pos = ChunkPos::new(0, 1);
    let east = chunk(east_pos, desert);
    let mut region =
        GenerationRegion::new(GenerationStage::Features, target, vec![east, west]).unwrap();

    assert_eq!(region.biome(-1, 10, 16).unwrap(), plains);
    assert_eq!(region.biome(0, 10, 16).unwrap(), desert);
    assert_eq!(
        region
            .height(HeightmapKind::WorldSurfaceWg, -1, 16)
            .unwrap(),
        11
    );

    let chest = static_registry("minecraft:block_entity_type")
        .unwrap()
        .id_of("minecraft:chest")
        .unwrap();
    let entity = BlockEntity::new_at(chest, 0, 20, 16).unwrap();
    region
        .insert_block_entity(0, 20, 16, entity.clone())
        .unwrap();
    assert_eq!(
        region
            .chunk(east_pos)
            .unwrap()
            .block_entities()
            .get(LocalPos::from_block(0, 20, 16)),
        Some(&entity)
    );

    region.mark_post_processing(-1, -63, 16).unwrap();
    assert_eq!(
        region.chunk(target).unwrap().post_processing().section(0),
        Some([31].as_slice())
    );
}

#[test]
fn region_iteration_and_results_do_not_depend_on_input_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let target = ChunkPos::new(-4, 7);
    let mut forward =
        GenerationRegion::new(GenerationStage::Features, target, square(target, 1, false)).unwrap();
    let mut reverse =
        GenerationRegion::new(GenerationStage::Features, target, square(target, 1, true)).unwrap();
    let mut expected: Vec<_> = square(target, 1, false)
        .into_iter()
        .map(|chunk| chunk.pos())
        .collect();
    expected.sort_unstable();
    assert_eq!(forward.positions().collect::<Vec<_>>(), expected);
    assert_eq!(reverse.positions().collect::<Vec<_>>(), expected);

    let dirt = default_state("minecraft:dirt").unwrap();
    for pos in expected {
        let x = pos.min_block_x() + 15;
        let z = pos.min_block_z() + 15;
        forward.set_block(x, 0, z, dirt).unwrap();
        reverse.set_block(x, 0, z, dirt).unwrap();
    }
    assert_eq!(forward.into_chunks(), reverse.into_chunks());
}

#[test]
fn target_extraction_returns_the_named_chunk() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let target = ChunkPos::new(-4, 7);
    let region =
        GenerationRegion::new(GenerationStage::Features, target, square(target, 1, true)).unwrap();
    assert_eq!(region.into_target().unwrap().pos(), target);
}

#[test]
fn generation_stage_radii_match_the_26_3_status_pipeline() {
    plank_mojang::testing::install_templates().expect("official server jar");
    assert_eq!(GenerationStage::BaseTerrain.radius(), 0);
    assert_eq!(GenerationStage::Carvers.radius(), 8);
    assert_eq!(GenerationStage::Features.radius(), 1);
}
