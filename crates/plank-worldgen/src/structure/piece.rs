//! The `StructurePiece` base helpers the code-built pieces use: piece-local coordinates
//! turned into world positions through the orientation, block placement clipped to the
//! chunk being decorated, box and sphere fills, random blocks, `fillColumnDown`, chests and
//! dispensers with a loot table, and the interior check.
//!
//! Every [`Piece`] gets these through [`PieceExt`]; a piece that refuses to overwrite some
//! blocks overrides [`Piece::can_be_replaced`].

use plank_data::physics;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::bbox::BoundingBox;
use super::state::{mirror_state, rotate_state};
use super::types::{HORIZONTAL, Mirror, Piece, PieceHeader, Rotation, direction_name};
use crate::feature::blockset::block_named;
use crate::feature::level::{FeatureLevel, UPDATE_CLIENTS, step};
use crate::feature::provider::{property, with_property};
use crate::random::Random;

/// `StructurePiece.BlockSelector`: picks the state of each block of a box fill.
pub trait BlockSelector {
    /// `next(random, x, y, z, isEdge)`: the state for the piece-local position.
    fn next(&mut self, random: &mut Random, x: i32, y: i32, z: i32, edge: bool) -> u16;
}

impl PieceHeader {
    /// `getWorldX(x, z)`.
    pub const fn world_x(&self, x: i32, z: i32) -> i32 {
        match self.orientation() {
            Some(Direction::North | Direction::South) => self.bbox.min_x + x,
            Some(Direction::West) => self.bbox.max_x - z,
            Some(Direction::East) => self.bbox.min_x + z,
            _ => x,
        }
    }

    /// `getWorldY(y)`.
    pub const fn world_y(&self, y: i32) -> i32 {
        match self.orientation() {
            None => y,
            Some(_) => y + self.bbox.min_y,
        }
    }

    /// `getWorldZ(x, z)`.
    pub const fn world_z(&self, x: i32, z: i32) -> i32 {
        match self.orientation() {
            Some(Direction::North) => self.bbox.max_z - z,
            Some(Direction::South) => self.bbox.min_z + z,
            Some(Direction::West | Direction::East) => self.bbox.min_z + x,
            _ => z,
        }
    }

    /// `getWorldPos(x, y, z)`.
    pub const fn world_pos(&self, x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(self.world_x(x, z), self.world_y(y), self.world_z(x, z))
    }

    /// `state` turned by the piece's mirror, then its rotation.
    pub fn orient_state(&self, state: u16) -> u16 {
        let mut state = state;
        if self.mirror() != Mirror::None {
            state = mirror_state(state, self.mirror());
        }
        if self.rotation() != Rotation::None {
            state = rotate_state(state, self.rotation());
        }
        state
    }
}

/// `StructurePiece.makeBoundingBox(x, y, z, direction, width, height, depth)`.
pub const fn make_bounding_box(
    x: i32,
    y: i32,
    z: i32,
    direction: Direction,
    width: i32,
    height: i32,
    depth: i32,
) -> BoundingBox {
    match direction {
        Direction::North | Direction::South => {
            BoundingBox::new(x, y, z, x + width - 1, y + height - 1, z + depth - 1)
        }
        _ => BoundingBox::new(x, y, z, x + depth - 1, y + height - 1, z + width - 1),
    }
}

/// The base helpers of `StructurePiece`, for every piece. Coordinates are piece-local unless
/// a parameter is a [`BlockPos`]; `chunk_box` is the writable box of the decorated chunk.
pub trait PieceExt: Piece {
    /// `placeBlock`: writes the oriented `state` at the local position when it is inside
    /// `chunk_box` and [`Piece::can_be_replaced`] allows it; schedules the fluid tick of a
    /// fluid it leaves and marks shape-sensitive blocks for post-processing.
    fn place_block(
        &self,
        level: &mut FeatureLevel<'_>,
        state: u16,
        x: i32,
        y: i32,
        z: i32,
        chunk_box: &BoundingBox,
    ) {
        let header = self.header();
        let pos = header.world_pos(x, y, z);
        if !chunk_box.is_inside(pos) || !self.can_be_replaced(level, x, y, z, chunk_box) {
            return;
        }
        let state = header.orient_state(state);
        level.set_block(pos, state, UPDATE_CLIENTS);
        let fluid = level.fluid(pos);
        if fluid != physics::Fluid::Empty {
            level.schedule_fluid_tick(pos, fluid_id(fluid), 0);
        }
        if is_shape_check_block(state) {
            level.mark_post_processing(pos);
        }
    }

    /// `getBlock`: the state at the local position, air outside `chunk_box`.
    fn get_block(
        &self,
        level: &FeatureLevel<'_>,
        x: i32,
        y: i32,
        z: i32,
        chunk_box: &BoundingBox,
    ) -> u16 {
        let pos = self.header().world_pos(x, y, z);
        if chunk_box.is_inside(pos) {
            level.block(pos)
        } else {
            0
        }
    }

    /// `isInterior`: the position above the local one is inside `chunk_box` and below the
    /// `OCEAN_FLOOR_WG` height.
    fn is_interior(
        &self,
        level: &FeatureLevel<'_>,
        x: i32,
        y: i32,
        z: i32,
        chunk_box: &BoundingBox,
    ) -> bool {
        let pos = self.header().world_pos(x, y + 1, z);
        chunk_box.is_inside(pos)
            && pos.y < level.height_at(HeightmapKind::OceanFloorWg, pos.x, pos.z)
    }

    /// `generateAirBox`.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn generate_air_box(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    self.place_block(level, 0, x, y, z, chunk_box);
                }
            }
        }
    }

    /// `generateBox` with an edge and a fill state; `skip_air` leaves air untouched.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn generate_box(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        (x0, y0, z0): (i32, i32, i32),
        (x1, y1, z1): (i32, i32, i32),
        edge: u16,
        fill: u16,
        skip_air: bool,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if skip_air && is_air(self.get_block(level, x, y, z, chunk_box)) {
                        continue;
                    }
                    let inner = y != y0 && y != y1 && x != x0 && x != x1 && z != z0 && z != z1;
                    self.place_block(level, if inner { fill } else { edge }, x, y, z, chunk_box);
                }
            }
        }
    }

    /// `generateBox` with a block selector.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn generate_box_with(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        (x0, y0, z0): (i32, i32, i32),
        (x1, y1, z1): (i32, i32, i32),
        skip_air: bool,
        random: &mut Random,
        selector: &mut dyn BlockSelector,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if skip_air && is_air(self.get_block(level, x, y, z, chunk_box)) {
                        continue;
                    }
                    let edge = y == y0 || y == y1 || x == x0 || x == x1 || z == z0 || z == z1;
                    let state = selector.next(random, x, y, z, edge);
                    self.place_block(level, state, x, y, z, chunk_box);
                }
            }
        }
    }

    /// `generateMaybeBox`: each block is drawn against `probability` first.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn generate_maybe_box(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        probability: f32,
        (x0, y0, z0): (i32, i32, i32),
        (x1, y1, z1): (i32, i32, i32),
        edge: u16,
        fill: u16,
        skip_air: bool,
        has_to_be_inside: bool,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if random.next_float() > probability
                        || (skip_air && is_air(self.get_block(level, x, y, z, chunk_box)))
                        || (has_to_be_inside && !self.is_interior(level, x, y, z, chunk_box))
                    {
                        continue;
                    }
                    let inner = y != y0 && y != y1 && x != x0 && x != x1 && z != z0 && z != z1;
                    self.place_block(level, if inner { fill } else { edge }, x, y, z, chunk_box);
                }
            }
        }
    }

    /// `maybeGenerateBlock`.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn maybe_generate_block(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        probability: f32,
        x: i32,
        y: i32,
        z: i32,
        state: u16,
    ) {
        if random.next_float() < probability {
            self.place_block(level, state, x, y, z, chunk_box);
        }
    }

    /// `generateUpperHalfSphere`.
    #[allow(
        clippy::too_many_arguments,
        clippy::cast_precision_loss,
        reason = "mirrors the vanilla signature and its float arithmetic"
    )]
    fn generate_upper_half_sphere(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        (x0, y0, z0): (i32, i32, i32),
        (x1, y1, z1): (i32, i32, i32),
        fill: u16,
        skip_air: bool,
    ) {
        let diag_x = (x1 - x0 + 1) as f32;
        let diag_y = (y1 - y0 + 1) as f32;
        let diag_z = (z1 - z0 + 1) as f32;
        let cx = x0 as f32 + diag_x / 2.0;
        let cz = z0 as f32 + diag_z / 2.0;
        for y in y0..=y1 {
            let ny = (y - y0) as f32 / diag_y;
            for x in x0..=x1 {
                let nx = (x as f32 - cx) / (diag_x * 0.5);
                for z in z0..=z1 {
                    let nz = (z as f32 - cz) / (diag_z * 0.5);
                    if skip_air && is_air(self.get_block(level, x, y, z, chunk_box)) {
                        continue;
                    }
                    let distance = nx * nx + ny * ny + nz * nz;
                    if distance <= 1.05 {
                        self.place_block(level, fill, x, y, z, chunk_box);
                    }
                }
            }
        }
    }

    /// `fillColumnDown`: from the local position down, replaces air, liquids, glow lichen
    /// and seagrass with `state` (stopping one above the bottom of the world). The state is
    /// not oriented.
    fn fill_column_down(
        &self,
        level: &mut FeatureLevel<'_>,
        state: u16,
        x: i32,
        start_y: i32,
        z: i32,
        chunk_box: &BoundingBox,
    ) {
        let mut pos = self.header().world_pos(x, start_y, z);
        if !chunk_box.is_inside(pos) {
            return;
        }
        while is_replaceable_by_structures(level.block(pos)) && pos.y > level.min_y() + 1 {
            level.set_block(pos, state, UPDATE_CLIENTS);
            pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
        }
    }

    /// `createChest` at a local position.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn create_chest(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        x: i32,
        y: i32,
        z: i32,
        loot_table: &str,
    ) -> bool {
        let pos = self.header().world_pos(x, y, z);
        create_chest_at(level, chunk_box, random, pos, loot_table, None)
    }

    /// `createDispenser` at a local position, facing `facing` (before orientation).
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn create_dispenser(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        (x, y, z): (i32, i32, i32),
        facing: Direction,
        loot_table: &str,
    ) -> bool {
        let pos = self.header().world_pos(x, y, z);
        let known = known();
        if !chunk_box.is_inside(pos) || block_of(level.block(pos)) == known.dispenser_block {
            return false;
        }
        let state = with_property(known.dispenser, "facing", direction_name(facing));
        self.place_block(level, state, x, y, z, chunk_box);
        set_loot_table(level, pos, loot_table, random.next_long());
        true
    }
}

impl<T: Piece + ?Sized> PieceExt for T {}

/// `createChest(level, chunkBB, random, pos, lootTable, state)`: places a chest (reoriented
/// against the walls when `state` is `None`) unless one is already there, and gives it the
/// loot table with a seed drawn from `random`.
pub fn create_chest_at(
    level: &mut FeatureLevel<'_>,
    chunk_box: &BoundingBox,
    random: &mut Random,
    pos: BlockPos,
    loot_table: &str,
    state: Option<u16>,
) -> bool {
    let known = known();
    if !chunk_box.is_inside(pos) || block_of(level.block(pos)) == known.chest_block {
        return false;
    }
    let state = state.unwrap_or_else(|| reorient(level, pos, known.chest));
    level.set_block(pos, state, UPDATE_CLIENTS);
    set_loot_table(level, pos, loot_table, random.next_long());
    true
}

/// `setLootTable(table, seed)` on the container at `pos`, if it has a block entity.
pub fn set_loot_table(level: &mut FeatureLevel<'_>, pos: BlockPos, table: &str, seed: i64) {
    if let Some(entity) = level.block_entity_mut(pos) {
        // `saveAdditional` writes the loot table instead of `Items`; the fresh block entity's
        // empty list is not saved beside it.
        entity.nbt.remove("Items");
        entity.nbt.insert("LootTable", table.to_owned());
        // Vanilla leaves the seed out when it is zero.
        if seed != 0 {
            entity.nbt.insert("LootTableSeed", seed);
        }
    }
}

/// `StructurePiece.reorient`: turns a chest towards the open side of the walls around it.
pub fn reorient(level: &FeatureLevel<'_>, pos: BlockPos, state: u16) -> u16 {
    let known = known();
    let mut solid = None;
    for direction in HORIZONTAL {
        let neighbour = level.block(step(pos, direction));
        if block_of(neighbour) == known.chest_block {
            return state;
        }
        if is_solid_render(neighbour) {
            if solid.is_some() {
                solid = None;
                break;
            }
            solid = Some(direction);
        }
    }
    if let Some(direction) = solid {
        return with_property(state, "facing", direction_name(direction.opposite()));
    }
    let mut lock = property(state, "facing")
        .and_then(crate::feature::predicate::direction)
        .unwrap_or(Direction::North);
    if is_solid_render(level.block(step(pos, lock))) {
        lock = lock.opposite();
    }
    if is_solid_render(level.block(step(pos, lock))) {
        lock = super::types::clockwise(lock);
    }
    if is_solid_render(level.block(step(pos, lock))) {
        lock = lock.opposite();
    }
    with_property(state, "facing", direction_name(lock))
}

/// `isReplaceableByStructures`: air, liquids, glow lichen, seagrass and tall seagrass.
pub fn is_replaceable_by_structures(state: u16) -> bool {
    let known = known();
    let block = block_of(state);
    is_air(state)
        || physics::block_of_state(state).is_some_and(|facts| facts.liquid)
        || block == known.glow_lichen
        || block == known.seagrass
        || block == known.tall_seagrass
}

fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

fn is_solid_render(state: u16) -> bool {
    physics::state(state).is_some_and(|facts| {
        plank_game::blocks::support::is_shape_full_block(facts.occlusion_shape())
    })
}

fn block_of(state: u16) -> u32 {
    crate::feature::blockset::block_index(state)
}

/// The `minecraft:fluid` registry id of a fluid.
fn fluid_id(fluid: physics::Fluid) -> u32 {
    use plank_game::fluids;
    match fluid {
        physics::Fluid::Empty => fluids::EMPTY,
        physics::Fluid::Water => fluids::WATER,
        physics::Fluid::FlowingWater => fluids::FLOWING_WATER,
        physics::Fluid::Lava => fluids::LAVA,
        physics::Fluid::FlowingLava => fluids::FLOWING_LAVA,
    }
}

/// `SHAPE_CHECK_BLOCKS`: blocks whose shape depends on neighbours, marked for
/// post-processing when a piece places them.
fn is_shape_check_block(state: u16) -> bool {
    known().shape_check.contains(&block_of(state))
}

/// Block ids and states the helpers compare against, resolved once.
struct Known {
    chest: u16,
    chest_block: u32,
    dispenser: u16,
    dispenser_block: u32,
    glow_lichen: u32,
    seagrass: u32,
    tall_seagrass: u32,
    shape_check: Vec<u32>,
}

fn known() -> &'static Known {
    static KNOWN: std::sync::OnceLock<Known> = std::sync::OnceLock::new();
    KNOWN.get_or_init(|| {
        let block = |name: &str| block_named(name).unwrap_or(u32::MAX);
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        Known {
            chest: state("minecraft:chest"),
            chest_block: block("minecraft:chest"),
            dispenser: state("minecraft:dispenser"),
            dispenser_block: block("minecraft:dispenser"),
            glow_lichen: block("minecraft:glow_lichen"),
            seagrass: block("minecraft:seagrass"),
            tall_seagrass: block("minecraft:tall_seagrass"),
            shape_check: [
                "minecraft:nether_brick_fence",
                "minecraft:torch",
                "minecraft:wall_torch",
                "minecraft:oak_fence",
                "minecraft:spruce_fence",
                "minecraft:dark_oak_fence",
                "minecraft:pale_oak_fence",
                "minecraft:acacia_fence",
                "minecraft:birch_fence",
                "minecraft:jungle_fence",
                "minecraft:ladder",
                "minecraft:iron_bars",
            ]
            .iter()
            .map(|name| block(name))
            .collect(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_coordinates_follow_the_orientation() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut header = PieceHeader::new(
            "minecraft:tedp",
            0,
            BoundingBox::new(10, 64, 20, 14, 70, 26),
        );
        assert_eq!(header.world_pos(1, 2, 3), BlockPos::new(1, 2, 3));
        header.set_orientation(Some(Direction::North));
        assert_eq!(header.world_pos(1, 2, 3), BlockPos::new(11, 66, 23));
        header.set_orientation(Some(Direction::West));
        assert_eq!(header.world_pos(1, 2, 3), BlockPos::new(11, 66, 21));
        header.set_orientation(Some(Direction::East));
        assert_eq!(header.world_pos(1, 2, 3), BlockPos::new(13, 66, 21));
    }

    #[test]
    fn make_bounding_box_swaps_width_and_depth_on_x() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(
            make_bounding_box(0, 0, 0, Direction::East, 3, 2, 5).to_array(),
            [0, 0, 0, 4, 1, 2]
        );
    }
}
