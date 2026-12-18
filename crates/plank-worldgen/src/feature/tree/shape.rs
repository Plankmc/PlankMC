//! `StructureTemplate.updateShapeAtEdge` for trees: every face of the tree's voxel shape whose
//! neighbour lies outside the shape gets a shape update in both directions, through the game's
//! block rules. Ticks those rules schedule go into the proto chunk's tick lists.

use plank_data::shapes::Aabb;
use plank_game::blocks::ShapeUpdate;
use plank_game::world::{BlockWorld, ContainerViewer, Direction, PlayerFacts, WorldContext};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, ScheduledTicks};

use super::super::level::{FeatureLevel, UPDATE_CLIENTS};
use super::{Bounds, Voxels, rel};

/// The feature level seen by block rules, collecting the ticks they schedule.
struct ShapeWorld<'w, 'a> {
    level: &'w mut FeatureLevel<'a>,
    ticks: ScheduledTicks,
}

impl ShapeWorld<'_, '_> {
    /// Moves the scheduled ticks into the proto chunks.
    fn flush(&mut self) {
        while let Some(tick) = self.ticks.blocks.poll() {
            let delay = i32::try_from(tick.trigger_tick).unwrap_or(0);
            self.level.schedule_block_tick(tick.pos, tick.kind, delay);
        }
        while let Some(tick) = self.ticks.fluids.poll() {
            let delay = i32::try_from(tick.trigger_tick).unwrap_or(0);
            self.level.schedule_fluid_tick(tick.pos, tick.kind, delay);
        }
    }
}

impl BlockWorld for ShapeWorld<'_, '_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        FeatureLevel::min_y(self.level)
    }

    fn height(&self) -> i32 {
        FeatureLevel::height(self.level)
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.level.is_loaded(pos)
    }

    fn state(&self, pos: BlockPos) -> u16 {
        self.level.block(pos)
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        self.level.write_state(pos, state)
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        <FeatureLevel<'_> as BlockWorld>::block_entity(self.level, pos)
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        FeatureLevel::block_entity_mut(self.level, pos)
    }

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        FeatureLevel::block_entity_mut(self.level, pos)
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.level.put_block_entity(pos, entity)
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.level.take_block_entity(pos)
    }

    fn block_changed(&mut self, _pos: BlockPos) {}

    fn obstructing(&self, _aabb: &Aabb) -> bool {
        false
    }

    fn ticks(&self, _pos: BlockPos) -> Option<&ScheduledTicks> {
        Some(&self.ticks)
    }

    fn ticks_mut(&mut self, _pos: BlockPos) -> Option<&mut ScheduledTicks> {
        Some(&mut self.ticks)
    }

    fn game_time(&self) -> i64 {
        0
    }

    fn context(&mut self) -> &mut WorldContext {
        self.level.context()
    }

    fn context_ref(&self) -> &WorldContext {
        self.level.context_ref()
    }

    fn behaviour(&self) -> &'static dyn plank_game::blocks::BlockBehaviour {
        self.level.behaviour()
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.level.chunk_at(pos)
    }

    fn is_block_ticking(&self, _pos: ChunkPos) -> bool {
        false
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &[]
    }

    fn players(&self) -> &[PlayerFacts] {
        &[]
    }

    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.level.meeting_point_near(center, radius)
    }
}

/// `BlockState.updateShape` through the game rules.
fn update_shape(
    world: &mut ShapeWorld<'_, '_>,
    pos: BlockPos,
    state: u16,
    direction: Direction,
    neighbor_pos: BlockPos,
    neighbor_state: u16,
) -> u16 {
    let update = ShapeUpdate {
        pos,
        state,
        direction,
        neighbor_pos,
        neighbor_state,
    };
    let result = plank_game::blocks::families::update_shape(world, &update);
    world.flush();
    result
}

/// `updateShapeAtEdge(level, 3, shape, minX, minY, minZ)`: writes use flags 2.
pub(super) fn update_shape_at_edge(level: &mut FeatureLevel<'_>, shape: &Voxels, bounds: &Bounds) {
    let mut world = ShapeWorld {
        level,
        ticks: ScheduledTicks::new(),
    };
    let (sx, sy, sz) = shape.size;
    // AxisCycle.NONE: a over x, b over y, c along z.
    for a in 0..sx {
        for b in 0..sy {
            let mut last = false;
            for c in 0..=sz {
                let full = c != sz && shape.is_full(a, b, c);
                if !last && full {
                    face(&mut world, bounds, Direction::North, a, b, c);
                }
                if last && !full {
                    face(&mut world, bounds, Direction::South, a, b, c - 1);
                }
                last = full;
            }
        }
    }
    // AxisCycle.FORWARD: a over z, b over x, c along y.
    for a in 0..sz {
        for b in 0..sx {
            let mut last = false;
            for c in 0..=sy {
                let full = c != sy && shape.is_full(b, c, a);
                if !last && full {
                    face(&mut world, bounds, Direction::Down, b, c, a);
                }
                if last && !full {
                    face(&mut world, bounds, Direction::Up, b, c - 1, a);
                }
                last = full;
            }
        }
    }
    // AxisCycle.BACKWARD: a over y, b over z, c along x.
    for a in 0..sy {
        for b in 0..sz {
            let mut last = false;
            for c in 0..=sx {
                let full = c != sx && shape.is_full(c, a, b);
                if !last && full {
                    face(&mut world, bounds, Direction::West, c, a, b);
                }
                if last && !full {
                    face(&mut world, bounds, Direction::East, c - 1, a, b);
                }
                last = full;
            }
        }
    }
}

/// One face of the shape: the shape updates in both directions.
fn face(
    world: &mut ShapeWorld<'_, '_>,
    bounds: &Bounds,
    direction: Direction,
    x: usize,
    y: usize,
    z: usize,
) {
    let pos = BlockPos::new(
        bounds.min.x + i32::try_from(x).unwrap_or(0),
        bounds.min.y + i32::try_from(y).unwrap_or(0),
        bounds.min.z + i32::try_from(z).unwrap_or(0),
    );
    let neighbor_pos = rel(pos, direction, 1);
    let state = world.level.block(pos);
    let neighbor_state = world.level.block(neighbor_pos);
    let new_state = update_shape(world, pos, state, direction, neighbor_pos, neighbor_state);
    if state != new_state {
        world.level.set_block(pos, new_state, UPDATE_CLIENTS);
    }
    let new_neighbor = update_shape(
        world,
        neighbor_pos,
        neighbor_state,
        direction.opposite(),
        pos,
        new_state,
    );
    if neighbor_state != new_neighbor {
        world
            .level
            .set_block(neighbor_pos, new_neighbor, UPDATE_CLIENTS);
    }
}
