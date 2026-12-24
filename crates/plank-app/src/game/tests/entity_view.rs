//! What the mobs' world view can ask of the level: the structure search and the maps.

use std::sync::Arc;

use plank_game::world::BlockWorld;
use plank_ports::ChunkGenerator;
use plank_types::{BlockPos, ChunkPos, Identifier};
use plank_world::Chunk;

use super::game_events_helpers::ready;

/// A generator that knows one map structure.
struct Treasure;

impl ChunkGenerator for Treasure {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        Chunk::empty(pos, dimension, 0)
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        -60
    }

    fn locate_map_structure(
        &self,
        _structures: &[Identifier],
        _origin: BlockPos,
        _radius: i32,
        _create_reference: bool,
    ) -> Option<BlockPos> {
        Some(BlockPos::new(100, 40, 100))
    }
}

/// A dolphin's treasure goal and a villager's map trade search from the mobs' view.
#[test]
fn the_mobs_view_finds_structures_and_draws_maps() {
    let (mut state, _storage, _channel, _recorder) = ready();
    state.world.generator = Arc::new(Treasure);
    let (world, _players) = state.entity_phase_parts();
    assert_eq!(
        world.find_nearest_dolphin_structure(BlockPos::new(0, 0, 0)),
        Some(BlockPos::new(100, 40, 100))
    );
    assert!(world.exploration_maps().is_some());
}
