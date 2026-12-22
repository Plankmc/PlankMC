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
        // Clearing is a box fill whose shell and core are both air, overwriting everything.
        self.generate_box(level, chunk_box, (x0, y0, z0), (x1, y1, z1), 0, 0, false);
    }

    /// `generateBox` with an edge and a fill state; `skip_air` leaves air untouched.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    fn generate_box(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        low: (i32, i32, i32),
        high: (i32, i32, i32),
        edge: u16,
        fill: u16,
        skip_air: bool,
    ) {
        for (x, y, z) in box_cells(low, high) {
            if spares_air(self, level, (x, y, z), chunk_box, skip_air) {
                continue;
            }
            let state = shell_or_core((x, y, z), low, high, edge, fill);
            self.place_block(level, state, x, y, z, chunk_box);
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
        low: (i32, i32, i32),
        high: (i32, i32, i32),
        edge: u16,
        fill: u16,
        skip_air: bool,
        has_to_be_inside: bool,
    ) {
        for (x, y, z) in box_cells(low, high) {
            // Every cell spends its draw before anything else is asked about it.
            if random.next_float() > probability {
                continue;
            }
            if spares_air(self, level, (x, y, z), chunk_box, skip_air) {
                continue;
            }
            if has_to_be_inside && !self.is_interior(level, x, y, z, chunk_box) {
                continue;
            }
            let state = shell_or_core((x, y, z), low, high, edge, fill);
            self.place_block(level, state, x, y, z, chunk_box);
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
        (near_x, near_y, near_z): (i32, i32, i32),
        (far_x, far_y, far_z): (i32, i32, i32),
        fill: u16,
        skip_air: bool,
    ) {
        // The normalised offset of every column and row is worked out once, before
        // the loops. The squared-distance sum keeps its x, y, z term order and the
        // 1.05 threshold, so the same cells fall inside.
        let span_x = (far_x - near_x + 1) as f32;
        let span_y = (far_y - near_y + 1) as f32;
        let span_z = (far_z - near_z + 1) as f32;
        let centre_x = near_x as f32 + span_x / 2.0;
        let centre_z = near_z as f32 + span_z / 2.0;
        let half_span_x = span_x / 2.0;
        let half_span_z = span_z / 2.0;
        let column_offsets: Vec<f32> = (near_x..=far_x)
            .map(|column_x| (column_x as f32 - centre_x) / half_span_x)
            .collect();
        let row_offsets: Vec<f32> = (near_z..=far_z)
            .map(|row_z| (row_z as f32 - centre_z) / half_span_z)
            .collect();
        for level_y in near_y..=far_y {
            let level_offset = (level_y - near_y) as f32 / span_y;
            for (column_x, &across) in (near_x..=far_x).zip(column_offsets.iter()) {
                for (row_z, &along) in (near_z..=far_z).zip(row_offsets.iter()) {
                    if skip_air
                        && is_air(self.get_block(level, column_x, level_y, row_z, chunk_box))
                    {
                        continue;
                    }
                    if across * across + level_offset * level_offset + along * along <= 1.05 {
                        self.place_block(level, fill, column_x, level_y, row_z, chunk_box);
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
        column_state: u16,
        cell_x: i32,
        start_level: i32,
        cell_z: i32,
        chunk_box: &BoundingBox,
    ) {
        let mut cursor = self.header().world_pos(cell_x, start_level, cell_z);
        // The inside test runs before any block is read: a start outside the
        // writable box fills nothing.
        if !chunk_box.is_inside(cursor) {
            return;
        }
        loop {
            // At every level the replaceability test comes before the height bound,
            // and the fill for a level lands before the descent to the next.
            if !is_replaceable_by_structures(level.block(cursor)) {
                break;
            }
            if cursor.y <= level.min_y() + 1 {
                break;
            }
            level.set_block(cursor, column_state, UPDATE_CLIENTS);
            cursor = BlockPos::new(cursor.x, cursor.y - 1, cursor.z);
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
        (cell_x, cell_y, cell_z): (i32, i32, i32),
        facing: Direction,
        loot_table: &str,
    ) -> bool {
        let target = self.header().world_pos(cell_x, cell_y, cell_z);
        let parts = known();
        // The inside test short-circuits the existing-dispenser test.
        let seat_taken =
            !chunk_box.is_inside(target) || block_of(level.block(target)) == parts.dispenser_block;
        if seat_taken {
            return false;
        }
        let facing_state = with_property(parts.dispenser, "facing", direction_name(facing));
        self.place_block(level, facing_state, cell_x, cell_y, cell_z, chunk_box);
        // Draw order matters: the loot seed is drawn only after the dispenser stands,
        // and only on this accepted path.
        let loot_seed = random.next_long();
        set_loot_table(level, target, loot_table, loot_seed);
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

/// The cells of the box from `low` to `high`, both included: y outermost, then x, then z.
fn box_cells(
    (low_x, low_y, low_z): (i32, i32, i32),
    (high_x, high_y, high_z): (i32, i32, i32),
) -> impl Iterator<Item = (i32, i32, i32)> {
    (low_y..=high_y).flat_map(move |y| {
        (low_x..=high_x).flat_map(move |x| (low_z..=high_z).map(move |z| (x, y, z)))
    })
}

/// What a two-state box puts at a cell: `edge` on any of its six faces, `fill` within.
fn shell_or_core(
    (x, y, z): (i32, i32, i32),
    (low_x, low_y, low_z): (i32, i32, i32),
    (high_x, high_y, high_z): (i32, i32, i32),
    edge: u16,
    fill: u16,
) -> u16 {
    if x == low_x || x == high_x || y == low_y || y == high_y || z == low_z || z == high_z {
        edge
    } else {
        fill
    }
}

/// Whether a fill that skips air leaves this cell of `piece` alone; reads only when it skips.
fn spares_air<P: PieceExt + ?Sized>(
    piece: &P,
    level: &FeatureLevel<'_>,
    (x, y, z): (i32, i32, i32),
    chunk_box: &BoundingBox,
    skip_air: bool,
) -> bool {
    skip_air && is_air(piece.get_block(level, x, y, z, chunk_box))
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

    // --- pins for the box, sphere, column and dispenser helper orders ---

    use rustc_hash::FxHashMap;

    use plank_world::Chunk;

    use crate::feature::level::{FeatureLevel, ProtoChunk};
    use crate::structure::PostProcessContext;

    #[derive(Debug)]
    struct StubPiece {
        header: PieceHeader,
    }

    impl Piece for StubPiece {
        fn header(&self) -> &PieceHeader {
            &self.header
        }

        fn header_mut(&mut self) -> &mut PieceHeader {
            &mut self.header
        }

        fn post_process(&mut self, _context: &mut PostProcessContext<'_, '_>) {}

        fn save(&self, _tag: &mut plank_nbt::Compound) {}
    }

    fn chunk_box() -> BoundingBox {
        BoundingBox::new(0, -64, 0, 15, 100, 15)
    }

    fn stub_piece() -> StubPiece {
        StubPiece {
            header: PieceHeader::new(
                "minecraft:test",
                0,
                BoundingBox::new(0, -64, 0, 15, 127, 15),
            ),
        }
    }

    fn with_level(run: impl FnOnce(&mut FeatureLevel<'_>, &StubPiece)) {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let chunk = plank_types::ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
        run(&mut level, &stub_piece());
    }

    fn state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn fill_cube(level: &mut FeatureLevel<'_>, state: u16, lo: i32, hi: i32) {
        for x in lo..=hi {
            for y in lo..=hi {
                for z in lo..=hi {
                    level.set_block(BlockPos::new(x, y, z), state, UPDATE_CLIENTS);
                }
            }
        }
    }

    #[test]
    fn air_box_clears_exactly_the_inclusive_box() {
        with_level(|level, piece| {
            fill_cube(level, state("minecraft:stone"), 8, 12);
            piece.generate_air_box(level, &chunk_box(), 9, 11, 9, 11, 12, 11);
            for x in 9..=11 {
                for y in 11..=12 {
                    for z in 9..=11 {
                        assert_eq!(level.block(BlockPos::new(x, y, z)), 0, "{x} {y} {z}");
                    }
                }
            }
            let stone = state("minecraft:stone");
            for pos in [
                BlockPos::new(8, 11, 9),
                BlockPos::new(12, 12, 11),
                BlockPos::new(9, 10, 9),
                BlockPos::new(12, 11, 9),
                BlockPos::new(9, 11, 8),
                BlockPos::new(9, 11, 12),
            ] {
                assert_eq!(level.block(pos), stone, "{pos:?}");
            }
        });
    }

    #[test]
    fn box_fill_picks_fill_inside_edge_on_the_shell_and_skips_air() {
        with_level(|level, piece| {
            fill_cube(level, state("minecraft:stone"), 8, 12);
            level.set_block(BlockPos::new(10, 10, 10), 0, UPDATE_CLIENTS);
            piece.generate_box(
                level,
                &chunk_box(),
                (8, 8, 8),
                (12, 12, 12),
                state("minecraft:dirt"),
                state("minecraft:sand"),
                true,
            );
            assert_eq!(
                level.block(BlockPos::new(10, 10, 10)),
                0,
                "skipped air stays air"
            );
            assert_eq!(
                level.block(BlockPos::new(9, 10, 10)),
                state("minecraft:sand")
            );
            assert_eq!(
                level.block(BlockPos::new(8, 10, 10)),
                state("minecraft:dirt")
            );
            assert_eq!(level.block(BlockPos::new(8, 8, 8)), state("minecraft:dirt"));
        });
    }

    #[test]
    fn maybe_box_draws_once_per_cell_even_when_every_cell_is_skipped() {
        with_level(|level, piece| {
            let mut random = Random::worldgen(42);
            piece.generate_maybe_box(
                level,
                &chunk_box(),
                &mut random,
                1.0,
                (8, 8, 8),
                (10, 10, 10),
                state("minecraft:dirt"),
                state("minecraft:sand"),
                true,
                false,
            );
            assert_eq!(level.block(BlockPos::new(9, 9, 9)), 0);
            let mut reference = Random::worldgen(42);
            for _ in 0..27 {
                reference.next_float();
            }
            assert_eq!(random.next_long(), reference.next_long());
        });
    }

    #[test]
    fn maybe_box_placement_follows_draws_in_y_x_z_order() {
        with_level(|level, piece| {
            fill_cube(level, state("minecraft:stone"), 8, 10);
            // The expected pattern, built with the pinned order: one draw per cell in
            // y, then x, then z order, the draw compared against the probability before
            // any other test, fill inside and edge on the shell.
            let mut reference = Random::worldgen(7);
            let probability = 0.5_f32;
            let mut expected = Vec::new();
            for y in 8..=10 {
                for x in 8..=10 {
                    for z in 8..=10 {
                        let placed = if reference.next_float() > probability {
                            state("minecraft:stone")
                        } else if x == 9 && y == 9 && z == 9 {
                            state("minecraft:sand")
                        } else {
                            state("minecraft:dirt")
                        };
                        expected.push((BlockPos::new(x, y, z), placed));
                    }
                }
            }
            let mut random = Random::worldgen(7);
            piece.generate_maybe_box(
                level,
                &chunk_box(),
                &mut random,
                probability,
                (8, 8, 8),
                (10, 10, 10),
                state("minecraft:dirt"),
                state("minecraft:sand"),
                false,
                false,
            );
            for (pos, want) in expected {
                assert_eq!(level.block(pos), want, "{pos:?}");
            }
            assert_eq!(random.next_long(), reference.next_long());
        });
    }

    #[test]
    #[allow(
        clippy::cast_precision_loss,
        reason = "the expected pattern uses the same float casts as the sphere fill"
    )]
    fn half_sphere_fills_the_cells_inside_its_normalised_radius() {
        with_level(|level, piece| {
            piece.generate_upper_half_sphere(
                level,
                &chunk_box(),
                (8, 8, 8),
                (12, 10, 12),
                state("minecraft:stone"),
                false,
            );
            // Expected cells from the same normalised offsets and the same sum order
            // (x term, then y term, then z term) against the 1.05 threshold.
            let (diag_x, diag_y, diag_z) = (5.0_f32, 3.0_f32, 5.0_f32);
            let centre_x = 8.0_f32 + diag_x / 2.0;
            let centre_z = 8.0_f32 + diag_z / 2.0;
            for y in 8..=10 {
                let ny = (y - 8) as f32 / diag_y;
                for x in 8..=12 {
                    let nx = (x as f32 - centre_x) / (diag_x * 0.5);
                    for z in 8..=12 {
                        let nz = (z as f32 - centre_z) / (diag_z * 0.5);
                        let inside = nx * nx + ny * ny + nz * nz <= 1.05;
                        let want = if inside { state("minecraft:stone") } else { 0 };
                        assert_eq!(level.block(BlockPos::new(x, y, z)), want, "{x} {y} {z}");
                    }
                }
            }
            assert_eq!(level.block(BlockPos::new(7, 9, 10)), 0);
        });
    }

    #[test]
    fn column_fill_descends_to_one_above_the_world_bottom() {
        with_level(|level, piece| {
            piece.fill_column_down(level, state("minecraft:dirt"), 8, 5, 8, &chunk_box());
            let dirt = state("minecraft:dirt");
            assert_eq!(level.block(BlockPos::new(8, 5, 8)), dirt);
            assert_eq!(level.block(BlockPos::new(8, -62, 8)), dirt);
            assert_eq!(level.block(BlockPos::new(8, -63, 8)), 0);
            assert_eq!(level.block(BlockPos::new(8, -64, 8)), 0);
        });
        with_level(|level, piece| {
            level.set_block(
                BlockPos::new(8, 3, 8),
                state("minecraft:stone"),
                UPDATE_CLIENTS,
            );
            piece.fill_column_down(level, state("minecraft:dirt"), 8, 5, 8, &chunk_box());
            assert_eq!(level.block(BlockPos::new(8, 4, 8)), state("minecraft:dirt"));
            assert_eq!(
                level.block(BlockPos::new(8, 3, 8)),
                state("minecraft:stone")
            );
            assert_eq!(level.block(BlockPos::new(8, 2, 8)), 0);
        });
        with_level(|level, piece| {
            // A start outside the chunk box fills nothing at all.
            piece.fill_column_down(level, state("minecraft:dirt"), 8, 101, 8, &chunk_box());
            assert_eq!(level.block(BlockPos::new(8, 101, 8)), 0);
            assert_eq!(level.block(BlockPos::new(8, 100, 8)), 0);
        });
    }

    #[test]
    fn dispenser_draws_its_loot_seed_only_when_it_is_placed() {
        with_level(|level, piece| {
            let pos = BlockPos::new(8, 50, 8);
            let mut rejected = Random::worldgen(99);
            assert!(!piece.create_dispenser(
                level,
                &chunk_box(),
                &mut rejected,
                (20, 50, 8),
                Direction::East,
                "minecraft:chests/simple_dungeon",
            ));
            assert_eq!(rejected.next_long(), Random::worldgen(99).next_long());

            let mut random = Random::worldgen(123);
            let seed = Random::worldgen(123).next_long();
            assert!(piece.create_dispenser(
                level,
                &chunk_box(),
                &mut random,
                (8, 50, 8),
                Direction::East,
                "minecraft:chests/simple_dungeon",
            ));
            assert_eq!(block_of(level.block(pos)), known().dispenser_block);
            assert_eq!(
                property(level.block(pos), "facing"),
                Some(direction_name(Direction::East))
            );
            let entity = level.block_entity_mut(pos).expect("a dispenser entity");
            assert_eq!(entity.nbt.long("LootTableSeed"), Some(seed));
            assert!(entity.nbt.get("LootTable").is_some());

            // Already a dispenser: refused, and no seed is drawn.
            let mut refused = Random::worldgen(7);
            assert!(!piece.create_dispenser(
                level,
                &chunk_box(),
                &mut refused,
                (8, 50, 8),
                Direction::South,
                "minecraft:chests/simple_dungeon",
            ));
            assert_eq!(refused.next_long(), Random::worldgen(7).next_long());
        });
    }

    #[test]
    fn make_bounding_box_swaps_width_and_depth_on_x() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(
            make_bounding_box(0, 0, 0, Direction::East, 3, 2, 5).to_array(),
            [0, 0, 0, 4, 1, 2]
        );
    }

    #[test]
    fn box_fill_classifies_every_face_and_reaches_both_corners() {
        with_level(|level, piece| {
            let (dirt, sand) = (state("minecraft:dirt"), state("minecraft:sand"));
            piece.generate_box(
                level,
                &chunk_box(),
                (8, 8, 8),
                (12, 11, 10),
                dirt,
                sand,
                false,
            );
            for x in 7..=13 {
                for y in 7..=12 {
                    for z in 7..=11 {
                        let inside_box =
                            (8..=12).contains(&x) && (8..=11).contains(&y) && (8..=10).contains(&z);
                        let inner =
                            (9..=11).contains(&x) && (9..=10).contains(&y) && (9..=9).contains(&z);
                        let want = match (inside_box, inner) {
                            (false, _) => 0,
                            (true, true) => sand,
                            (true, false) => dirt,
                        };
                        assert_eq!(level.block(BlockPos::new(x, y, z)), want, "{x} {y} {z}");
                    }
                }
            }
        });
    }

    /// Both filters of the maybe box: air is left alone, and only cells with the ocean
    /// floor more than one block above them count as inside.
    #[test]
    fn maybe_box_filters_air_and_exposed_cells() {
        with_level(|level, piece| {
            let (stone, dirt) = (state("minecraft:stone"), state("minecraft:dirt"));
            fill_cube(level, stone, 8, 10);
            level.set_block(BlockPos::new(9, 8, 9), 0, UPDATE_CLIENTS);
            let mut random = Random::worldgen(3);
            piece.generate_maybe_box(
                level,
                &chunk_box(),
                &mut random,
                1.0,
                (8, 8, 8),
                (10, 10, 10),
                dirt,
                dirt,
                true,
                true,
            );
            for x in 8..=10 {
                for y in 8..=10 {
                    for z in 8..=10 {
                        let want = if (x, y, z) == (9, 8, 9) {
                            0
                        } else if y == 10 {
                            stone
                        } else {
                            dirt
                        };
                        assert_eq!(level.block(BlockPos::new(x, y, z)), want, "{x} {y} {z}");
                    }
                }
            }
        });
    }
}
