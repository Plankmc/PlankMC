//! Woodland mansions (`WoodlandMansionStructure`, `WoodlandMansionPieces`): the floor grid
//! planner and its template pieces.
//!
//! The start sits at block (7, 7) of the chunk, at the lowest of the four corner heights of a
//! 5 × 5 box that turns with the start's random rotation; it needs that height to be at least
//! 60. The planner lays out an 11 × 11 grid of 8-block cells:
//!
//! * the base grid (floors one and two): the entrance block, four random corridors walking
//!   west from it, then edge cleaning that turns cells mostly surrounded by the house into
//!   rooms;
//! * the room grids, one per floor: rooms grouped into 2 × 2, 1 × 2 and 1 × 1 shapes in a
//!   shuffled order, each with one door cell next to a corridor when it can have one
//!   (rooms without a door are secret rooms);
//! * the third floor: grown from a random 1 × 2 door room of floor two (which becomes the
//!   staircase room) with its own corridor walk, or left empty.
//!
//! The pieces are templates of `woodland_mansion/` placed on that grid: the entrance, the
//! outer walls traced around each floor, the roofs, corridor floors and carpets, the indoor
//! walls and doors, and the rooms (secret rooms included). Every piece places its template
//! without its entities and drops the structure blocks; data markers become chests with the
//! `woodland_mansion` loot table, or evokers, vindicators and allays, spawned into the chunk
//! being decorated (a copy stays on the piece, [`MansionPiece::take_entities`]); their
//! `finalizeSpawn` draws come from the level random. After the pieces of a chunk are placed, the columns under
//! the mansion's floor are filled with cobblestone down to the ground.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::BlockPos;
use serde_json::Value;

use crate::feature::level::{FeatureLevel, offset};
use crate::feature::provider::with_property;
use crate::random::Random;
use crate::structure::piece::create_chest_at;
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::{
    PlaceSettings, Processor, Template, template, zero_position_with,
};
use crate::structure::types::{
    GenerationContext, GenerationStub, HORIZONTAL, Mirror, PiecesBuilder, Rotation, clockwise,
    counter_clockwise, direction_name, from_data_2d, pieces_bbox,
};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

use plank_game::loot::random::RandomSource;

/// The piece id (`WMP`).
pub const MANSION_PIECE: &str = "minecraft:wmp";

const MANSION_LOOT: &str = "minecraft:chests/woodland_mansion";

/// Every template a mansion can place (the names after `woodland_mansion/`).
const TEMPLATE_NAMES: &[&str] = &[
    "1x1_a1",
    "1x1_a2",
    "1x1_a3",
    "1x1_a4",
    "1x1_a5",
    "1x1_as1",
    "1x1_as2",
    "1x1_as3",
    "1x1_as4",
    "1x1_b1",
    "1x1_b2",
    "1x1_b3",
    "1x1_b4",
    "1x1_b5",
    "1x2_a1",
    "1x2_a2",
    "1x2_a3",
    "1x2_a4",
    "1x2_a5",
    "1x2_a6",
    "1x2_a7",
    "1x2_a8",
    "1x2_a9",
    "1x2_b1",
    "1x2_b2",
    "1x2_b3",
    "1x2_b4",
    "1x2_b5",
    "1x2_c1",
    "1x2_c2",
    "1x2_c3",
    "1x2_c4",
    "1x2_c_stairs",
    "1x2_d1",
    "1x2_d2",
    "1x2_d3",
    "1x2_d4",
    "1x2_d5",
    "1x2_d_stairs",
    "1x2_s1",
    "1x2_s2",
    "1x2_se1",
    "2x2_a1",
    "2x2_a2",
    "2x2_a3",
    "2x2_a4",
    "2x2_b1",
    "2x2_b2",
    "2x2_b3",
    "2x2_b4",
    "2x2_b5",
    "2x2_s1",
    "carpet_east",
    "carpet_north",
    "carpet_south_1",
    "carpet_south_2",
    "carpet_west_1",
    "carpet_west_2",
    "corridor_floor",
    "entrance",
    "indoors_door_1",
    "indoors_door_2",
    "indoors_wall_1",
    "indoors_wall_2",
    "roof",
    "roof_corner",
    "roof_front",
    "roof_inner_corner",
    "small_wall",
    "small_wall_corner",
    "wall_corner",
    "wall_flat",
    "wall_window",
];

/// The generator of a structure of type `kind` (woodland mansion). The type has no fields
/// beyond the common structure settings; its templates are decoded here once.
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::WoodlandMansion {
        return Ok(None);
    }
    templates()?;
    Ok(Some(Arc::new(MansionGenerator)))
}

/// The mansion templates by name, decoded once.
fn templates() -> Result<&'static BTreeMap<&'static str, Arc<Template>>, StructureError> {
    static TEMPLATES: OnceLock<Result<BTreeMap<&'static str, Arc<Template>>, StructureError>> =
        OnceLock::new();
    TEMPLATES
        .get_or_init(|| {
            TEMPLATE_NAMES
                .iter()
                .map(|&name| {
                    template(&template_id(name))
                        .map(|template| (name, template))
                        .map_err(|error| StructureError(error.to_string()))
                })
                .collect()
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// `makeLocation(templateName)`.
fn template_id(name: &str) -> String {
    format!("minecraft:woodland_mansion/{name}")
}

/// `WoodlandMansionStructure`.
#[derive(Debug)]
struct MansionGenerator;

impl StructureGenerator for MansionGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let x = context.chunk.x * 16 + 7;
        let z = context.chunk.z * 16 + 7;
        if !context.could_valid_biome_exist_in_terrain_column(x, z) {
            return None;
        }
        let rotation = Rotation::random(&mut context.random);
        let (dx, dz) = match rotation {
            Rotation::None => (5, 5),
            Rotation::Clockwise90 => (-5, 5),
            Rotation::Clockwise180 => (-5, -5),
            Rotation::Counterclockwise90 => (5, -5),
        };
        let start = BlockPos::new(x, context.env.lowest_y(x, z, dx, dz), z);
        if start.y < 60 {
            return None;
        }
        Some(GenerationStub {
            position: start,
            generator: Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    for piece in generate_mansion(start, rotation, &mut context.random) {
                        builder.add(Box::new(piece));
                    }
                },
            ),
        })
    }

    /// `afterPlace`: under every column of the chunk whose block at the mansion's bottom y is
    /// not air and lies inside a piece, fills air and liquids with cobblestone down to the
    /// first other block (stopping above the world's bottom).
    fn after_place(&self, context: &mut PostProcessContext<'_, '_>, pieces: &mut [Box<dyn Piece>]) {
        let Some(bbox) = pieces_bbox(pieces) else {
            return;
        };
        let level = &mut *context.level;
        let min_y = level.min_y();
        let chunk_box = context.chunk_box;
        let cobblestone = known().cobblestone;
        for x in chunk_box.min_x..=chunk_box.max_x {
            for z in chunk_box.min_z..=chunk_box.max_z {
                let top = BlockPos::new(x, bbox.min_y, z);
                if level.is_empty(top)
                    || !bbox.is_inside(top)
                    || !pieces.iter().any(|piece| piece.bbox().is_inside(top))
                {
                    continue;
                }
                for y in (min_y + 1..bbox.min_y).rev() {
                    let pos = BlockPos::new(x, y, z);
                    if !level.is_empty(pos) && !is_liquid(level.block(pos)) {
                        break;
                    }
                    level.set_block(pos, cobblestone, 2);
                }
            }
        }
    }
}

/// `BlockState.liquid()`.
fn is_liquid(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|facts| facts.liquid)
}

/// The states the mansion places itself.
struct Known {
    cobblestone: u16,
    chest: u16,
    air: u16,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        Known {
            cobblestone: state("minecraft:cobblestone"),
            chest: state("minecraft:chest"),
            air: state("minecraft:air"),
        }
    })
}

/// Plans a mansion with `random` and returns its pieces in placement order.
pub fn generate_mansion(
    origin: BlockPos,
    rotation: Rotation,
    random: &mut Random,
) -> Vec<MansionPiece> {
    // The plan comes first: building the grid spends most of the draws, and the
    // piece placement must see the same random state they leave behind.
    let plan = MansionGrid::new(random);
    PiecePlacer::new(random).build(origin, rotation, &plan)
}

// ---------------------------------------------------------------------------------------------
// Grid planner

const CLEAR: i32 = 0;
const CORRIDOR: i32 = 1;
const ROOM: i32 = 2;
const START_ROOM: i32 = 3;
const TEST_ROOM: i32 = 4;
const BLOCKED: i32 = 5;
const ROOM_1X1: i32 = 0x1_0000;
const ROOM_1X2: i32 = 0x2_0000;
const ROOM_2X2: i32 = 0x4_0000;
const ROOM_ORIGIN_FLAG: i32 = 0x10_0000;
const ROOM_DOOR_FLAG: i32 = 0x20_0000;
const ROOM_STAIRS_FLAG: i32 = 0x40_0000;
const ROOM_CORRIDOR_FLAG: i32 = 0x80_0000;
const ROOM_TYPE_MASK: i32 = 0xF_0000;
const ROOM_ID_MASK: i32 = 0xFFFF;

/// The x step of a horizontal direction (`getStepX`).
const fn step_x(direction: Direction) -> i32 {
    match direction {
        Direction::East => 1,
        Direction::West => -1,
        _ => 0,
    }
}

/// The z step of a horizontal direction (`getStepZ`); the grid's y axis.
const fn step_z(direction: Direction) -> i32 {
    match direction {
        Direction::South => 1,
        Direction::North => -1,
        _ => 0,
    }
}

/// `SimpleGrid`: a fixed grid of ints that answers a default value outside.
#[derive(Debug, Clone)]
struct SimpleGrid {
    cells: Vec<i32>,
    width: i32,
    height: i32,
    outside: i32,
}

impl SimpleGrid {
    fn new(width: i32, height: i32, outside: i32) -> Self {
        Self {
            cells: vec![0; usize::try_from(width * height).unwrap_or(0)],
            width,
            height,
            outside,
        }
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && x < self.width && y >= 0 && y < self.height)
            .then(|| usize::try_from(x * self.height + y).ok())
            .flatten()
    }

    fn set(&mut self, x: i32, y: i32, value: i32) {
        if let Some(index) = self.index(x, y) {
            self.cells[index] = value;
        }
    }

    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, value: i32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.set(x, y, value);
            }
        }
    }

    fn get(&self, x: i32, y: i32) -> i32 {
        self.index(x, y)
            .map_or(self.outside, |index| self.cells[index])
    }

    fn set_if(&mut self, x: i32, y: i32, if_value: i32, value: i32) {
        if self.get(x, y) == if_value {
            self.set(x, y, value);
        }
    }

    fn edges_to(&self, x: i32, y: i32, value: i32) -> bool {
        self.get(x - 1, y) == value
            || self.get(x + 1, y) == value
            || self.get(x, y + 1) == value
            || self.get(x, y - 1) == value
    }
}

/// `MansionGrid.isHouse`: a corridor, room, start room or test room cell.
fn is_house(grid: &SimpleGrid, x: i32, y: i32) -> bool {
    matches!(grid.get(x, y), CORRIDOR | ROOM | START_ROOM | TEST_ROOM)
}

/// `MansionGrid`: the base grid, the third floor grid and the room grid of each floor.
#[derive(Debug)]
struct MansionGrid {
    base: SimpleGrid,
    third: SimpleGrid,
    rooms: [SimpleGrid; 3],
    entrance_x: i32,
    entrance_y: i32,
}

impl MansionGrid {
    fn new(random: &mut Random) -> Self {
        let (ex, ey) = (7, 4);
        let mut base = SimpleGrid::new(11, 11, BLOCKED);
        base.fill(ex, ey, ex + 1, ey + 1, START_ROOM);
        base.fill(ex - 1, ey, ex - 1, ey + 1, ROOM);
        base.fill(ex + 2, ey - 2, ex + 3, ey + 3, BLOCKED);
        base.fill(ex + 1, ey - 2, ex + 1, ey - 1, CORRIDOR);
        base.fill(ex + 1, ey + 2, ex + 1, ey + 3, CORRIDOR);
        base.set(ex - 1, ey - 1, CORRIDOR);
        base.set(ex - 1, ey + 2, CORRIDOR);
        base.fill(0, 0, 11, 1, BLOCKED);
        base.fill(0, 9, 11, 11, BLOCKED);
        recursive_corridor(random, &mut base, ex, ey - 2, Direction::West, 6);
        recursive_corridor(random, &mut base, ex, ey + 3, Direction::West, 6);
        recursive_corridor(random, &mut base, ex - 2, ey - 1, Direction::West, 3);
        recursive_corridor(random, &mut base, ex - 2, ey + 2, Direction::West, 3);
        while clean_edges(&mut base) {}
        let mut rooms = [
            SimpleGrid::new(11, 11, BLOCKED),
            SimpleGrid::new(11, 11, BLOCKED),
            SimpleGrid::new(11, 11, BLOCKED),
        ];
        identify_rooms(random, &base, &mut rooms[0]);
        identify_rooms(random, &base, &mut rooms[1]);
        rooms[0].fill(ex + 1, ey, ex + 1, ey + 1, ROOM_CORRIDOR_FLAG);
        rooms[1].fill(ex + 1, ey, ex + 1, ey + 1, ROOM_CORRIDOR_FLAG);
        let third = SimpleGrid::new(base.width, base.height, BLOCKED);
        let mut grid = Self {
            base,
            third,
            rooms,
            entrance_x: ex,
            entrance_y: ey,
        };
        grid.setup_third_floor(random);
        let Self { third, rooms, .. } = &mut grid;
        identify_rooms(random, third, &mut rooms[2]);
        grid
    }

    /// `isRoomId(grid, x, y, floor, roomId)` (the grid argument is unused, as in vanilla).
    fn is_room_id(&self, x: i32, y: i32, floor: usize, room_id: i32) -> bool {
        (self.rooms[floor].get(x, y) & ROOM_ID_MASK) == room_id
    }

    /// `get1x2RoomDirection`: the first horizontal neighbour of the same room.
    fn room_1x2_direction(&self, x: i32, y: i32, floor: usize, room_id: i32) -> Option<Direction> {
        HORIZONTAL
            .into_iter()
            .find(|&d| self.is_room_id(x + step_x(d), y + step_z(d), floor, room_id))
    }

    /// The second-floor 1x2 rooms that have a door, in row-major scan order:
    /// these are the cells the stairwell pick below chooses between.
    fn stairwell_candidates(&self) -> Vec<(i32, i32)> {
        let mut found = Vec::new();
        for row in 0..self.third.height {
            for col in 0..self.third.width {
                let data = self.rooms[1].get(col, row);
                if data & ROOM_TYPE_MASK == ROOM_1X2 && data & ROOM_DOOR_FLAG == ROOM_DOOR_FLAG {
                    found.push((col, row));
                }
            }
        }
        found
    }

    /// Paints the third floor from the base plan: every house cell outside the
    /// stairwell room stays clear, the two stairwell cells become start rooms,
    /// and the far stairwell cell is flagged as a corridor cell on the third
    /// floor's room grid.
    fn paint_third_floor_seed(&mut self, stair: (i32, i32), partner: (i32, i32)) {
        for row in 0..self.third.height {
            for col in 0..self.third.width {
                if !is_house(&self.base, col, row) {
                    self.third.set(col, row, BLOCKED);
                } else if (col, row) == stair {
                    self.third.set(col, row, START_ROOM);
                } else if (col, row) == partner {
                    self.third.set(col, row, START_ROOM);
                    self.rooms[2].set(col, row, ROOM_CORRIDOR_FLAG);
                }
            }
        }
    }

    /// The directions from the far stairwell cell into still-clear third-floor
    /// cells, in the fixed horizontal order.
    fn third_floor_openings(&self, partner: (i32, i32)) -> Vec<Direction> {
        HORIZONTAL
            .into_iter()
            .filter(|&d| self.third.get(partner.0 + step_x(d), partner.1 + step_z(d)) == CLEAR)
            .collect()
    }

    fn setup_third_floor(&mut self, random: &mut Random) {
        let (width, height) = (self.third.width, self.third.height);
        let candidates = self.stairwell_candidates();
        if candidates.is_empty() {
            self.third.fill(0, 0, width, height, BLOCKED);
            return;
        }
        let pick = random.next_int_bounded(i32::try_from(candidates.len()).unwrap_or(i32::MAX));
        let stair = candidates[usize::try_from(pick).unwrap_or(0)];
        let saved_data = self.rooms[1].get(stair.0, stair.1);
        self.rooms[1].set(stair.0, stair.1, saved_data | ROOM_STAIRS_FLAG);
        // A 1x2 room always has a neighbouring cell of its own; north stands in
        // for the impossible case.
        let towards_partner = self
            .room_1x2_direction(stair.0, stair.1, 1, saved_data & ROOM_ID_MASK)
            .unwrap_or(Direction::North);
        let partner = (
            stair.0 + step_x(towards_partner),
            stair.1 + step_z(towards_partner),
        );
        self.paint_third_floor_seed(stair, partner);
        let openings = self.third_floor_openings(partner);
        if openings.is_empty() {
            // No way on from the stairwell: abandon the third floor and undo
            // the stairs flag on the second floor.
            self.third.fill(0, 0, width, height, BLOCKED);
            self.rooms[1].set(stair.0, stair.1, saved_data);
            return;
        }
        let pick = random.next_int_bounded(i32::try_from(openings.len()).unwrap_or(i32::MAX));
        let heading = openings[usize::try_from(pick).unwrap_or(0)];
        recursive_corridor(
            random,
            &mut self.third,
            partner.0 + step_x(heading),
            partner.1 + step_z(heading),
            heading,
            4,
        );
        while clean_edges(&mut self.third) {}
    }
}

/// Lays a corridor cell, tries up to eight random turns to continue the run,
/// and marks the clear cells around it as rooms.
fn recursive_corridor(
    random: &mut Random,
    grid: &mut SimpleGrid,
    x: i32,
    y: i32,
    heading: Direction,
    budget: i32,
) {
    if budget <= 0 {
        return;
    }
    let ahead = (step_x(heading), step_z(heading));
    grid.set(x, y, CORRIDOR);
    grid.set_if(x + ahead.0, y + ahead.1, CLEAR, CORRIDOR);
    extend_corridor(random, grid, x, y, heading, budget);
    mark_room_cells(grid, x, y, heading);
}

/// Tries up to eight drawn directions to carry the corridor on from the cell
/// ahead; the first direction whose landing cells are both clear recurses once
/// and stops the tries.
fn extend_corridor(
    random: &mut Random,
    grid: &mut SimpleGrid,
    x: i32,
    y: i32,
    heading: Direction,
    budget: i32,
) {
    let ahead = (x + step_x(heading), y + step_z(heading));
    for _try in 0..8 {
        let drawn = from_data_2d(random.next_int_bounded(4));
        // Draw consumption is pinned here: reversing is refused outright, and
        // the extra boolean is spent only on an eastward draw that is not a
        // reversal. Reformulated as the refusal condition; the draws happen in
        // exactly the same cases.
        if drawn == heading.opposite() || (drawn == Direction::East && random.next_boolean()) {
            continue;
        }
        let step = (step_x(drawn), step_z(drawn));
        let landing = (ahead.0 + step.0, ahead.1 + step.1);
        let beyond = (ahead.0 + step.0 * 2, ahead.1 + step.1 * 2);
        if grid.get(landing.0, landing.1) == CLEAR && grid.get(beyond.0, beyond.1) == CLEAR {
            recursive_corridor(random, grid, landing.0, landing.1, drawn, budget - 1);
            return;
        }
    }
}

/// Marks the clear cells beside and beyond the corridor cell as rooms, in the
/// order: clockwise side, counter-clockwise side, the two cells diagonally
/// ahead-side, then two steps ahead and two steps to each side.
fn mark_room_cells(grid: &mut SimpleGrid, x: i32, y: i32, heading: Direction) {
    let fwd = (step_x(heading), step_z(heading));
    let cw = clockwise(heading);
    let ccw = counter_clockwise(heading);
    let right = (step_x(cw), step_z(cw));
    let left = (step_x(ccw), step_z(ccw));
    let spots = [
        right,
        left,
        (fwd.0 + right.0, fwd.1 + right.1),
        (fwd.0 + left.0, fwd.1 + left.1),
        (fwd.0 * 2, fwd.1 * 2),
        (right.0 * 2, right.1 * 2),
        (left.0 * 2, left.1 * 2),
    ];
    for (dx, dy) in spots {
        grid.set_if(x + dx, y + dy, CLEAR, ROOM);
    }
}

const SIDE_DIRS: [Direction; 4] = [
    Direction::East,
    Direction::West,
    Direction::South,
    Direction::North,
];
const DIAGONAL_PAIRS: [(Direction, Direction); 4] = [
    (Direction::East, Direction::South),
    (Direction::West, Direction::South),
    (Direction::East, Direction::North),
    (Direction::West, Direction::North),
];

fn side_house_count(grid: &SimpleGrid, x: i32, y: i32) -> usize {
    SIDE_DIRS
        .iter()
        .filter(|&&d| is_house(grid, x + step_x(d), y + step_z(d)))
        .count()
}

fn diagonal_house_count(grid: &SimpleGrid, x: i32, y: i32) -> usize {
    DIAGONAL_PAIRS
        .iter()
        .filter(|&&(a, b)| is_house(grid, x + step_x(a) + step_x(b), y + step_z(a) + step_z(b)))
        .count()
}

/// Whether a clear cell is pressed in on enough to become a room: house cells
/// on at least three sides, or on exactly two sides with at most one house
/// cell diagonally. The diagonal count is only consulted in the two-side case.
fn pressed_in(grid: &SimpleGrid, x: i32, y: i32) -> bool {
    let sides = side_house_count(grid, x, y);
    sides >= 3 || (sides == 2 && diagonal_house_count(grid, x, y) <= 1)
}

/// Every cell of a `width` by `height` plan in row-major order.
fn scan_positions(width: i32, height: i32) -> Vec<(i32, i32)> {
    let mut positions = Vec::new();
    for row in 0..height {
        for col in 0..width {
            positions.push((col, row));
        }
    }
    positions
}

/// Turns pressed-in clear cells into rooms; reports whether anything changed.
/// The scan runs row by row and writes as it goes, so a cell turned room
/// earlier in the pass already counts as a house neighbour for later cells.
fn clean_edges(grid: &mut SimpleGrid) -> bool {
    let mut altered = false;
    for (col, row) in scan_positions(grid.width, grid.height) {
        if grid.get(col, row) == CLEAR && pressed_in(grid, col, row) {
            grid.set(col, row, ROOM);
            altered = true;
        }
    }
    altered
}

/// The offsets of the three extra cells of a 2x2 room, by the quadrant they
/// reach into from the seed cell: east-south, west-south, west-north. The
/// east-north quadrant is never tried.
const SQUARE_QUADRANTS: [[(i32, i32); 3]; 3] = [
    [(1, 0), (0, 1), (1, 1)],
    [(-1, 0), (0, 1), (-1, 1)],
    [(-1, 0), (0, -1), (-1, -1)],
];
const PAIR_STEPS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

/// A cell the room builder may still claim: untouched on the room grid and a
/// room cell on the plan grid.
fn claimable(from: &SimpleGrid, rooms: &SimpleGrid, x: i32, y: i32) -> bool {
    rooms.get(x, y) == CLEAR && from.get(x, y) == ROOM
}

/// The span (x0, y0, x1, y1) and kind of the room seeded at (`x`, `y`): a 2x2
/// room when a whole quadrant is claimable, else a 1x2 room when a single
/// neighbour in east, south, west, north order is, else the cell alone.
fn room_span(from: &SimpleGrid, rooms: &SimpleGrid, x: i32, y: i32) -> (i32, i32, i32, i32, i32) {
    for quadrant in SQUARE_QUADRANTS {
        if quadrant
            .iter()
            .all(|&(dx, dy)| claimable(from, rooms, x + dx, y + dy))
        {
            let mut span = (x, y, x, y);
            for (dx, dy) in quadrant {
                span.0 = span.0.min(x + dx);
                span.1 = span.1.min(y + dy);
                span.2 = span.2.max(x + dx);
                span.3 = span.3.max(y + dy);
            }
            return (span.0, span.1, span.2, span.3, ROOM_2X2);
        }
    }
    for (dx, dy) in PAIR_STEPS {
        if claimable(from, rooms, x + dx, y + dy) {
            return (
                x + dx.min(0),
                y + dy.min(0),
                x + dx.max(0),
                y + dy.max(0),
                ROOM_1X2,
            );
        }
    }
    (x, y, x, y, ROOM_1X1)
}

/// Picks the door corner of a room span by drawing the x corner then the y
/// corner, then walking the remaining corners to the first corner touching a
/// corridor. A room with no corridor corner is secret: the flag is cleared and
/// the span's first corner is used.
fn door_corner(
    from: &SimpleGrid,
    span: (i32, i32, i32, i32),
    random: &mut Random,
) -> (i32, i32, i32) {
    let (x0, y0, x1, y1) = span;
    let first_x = if random.next_boolean() { x0 } else { x1 };
    let first_y = if random.next_boolean() { y0 } else { y1 };
    let other_x = |v: i32| if v == x0 { x1 } else { x0 };
    let other_y = |v: i32| if v == y0 { y1 } else { y0 };
    // Fallback order: flip both corners, then flip y back, then both again.
    let corners = [
        (first_x, first_y),
        (other_x(first_x), other_y(first_y)),
        (other_x(first_x), first_y),
        (first_x, other_y(first_y)),
    ];
    for (cx, cy) in corners {
        if from.edges_to(cx, cy, CORRIDOR) {
            return (cx, cy, ROOM_DOOR_FLAG);
        }
    }
    (x0, y0, 0)
}

/// Writes one identified room into the room grid: the door corner carries the
/// origin and door flags (the door flag is zero for a secret room), every cell
/// carries the kind and the room's identifier.
fn stamp_room(
    rooms: &mut SimpleGrid,
    span: (i32, i32, i32, i32),
    kind: i32,
    door: (i32, i32, i32),
    room_id: i32,
) {
    let (x0, y0, x1, y1) = span;
    for row in y0..=y1 {
        for col in x0..=x1 {
            let value = if (col, row) == (door.0, door.1) {
                ROOM_ORIGIN_FLAG | door.2 | kind | room_id
            } else {
                kind | room_id
            };
            rooms.set(col, row, value);
        }
    }
}

/// Groups the room cells of `from` (in a shuffled order) into 2x2, 1x2 and 1x1
/// rooms written into `rooms`, each with its door cell (or none: a secret room).
/// Identifiers start at ten and rise after each room.
fn identify_rooms(random: &mut Random, from: &SimpleGrid, rooms: &mut SimpleGrid) {
    let mut pool: Vec<(i32, i32)> = Vec::new();
    for row in 0..from.height {
        for col in 0..from.width {
            if from.get(col, row) == ROOM {
                pool.push((col, row));
            }
        }
    }
    // The shuffle spends its draws before any room is processed, and the
    // processing order decides which seed cell claims shared neighbours.
    crate::structure::shuffle(&mut pool, random);
    let mut next_id = 10;
    for (sx, sy) in pool {
        if rooms.get(sx, sy) != CLEAR {
            continue;
        }
        let (x0, y0, x1, y1, kind) = room_span(from, rooms, sx, sy);
        let door = door_corner(from, (x0, y0, x1, y1), random);
        stamp_room(rooms, (x0, y0, x1, y1), kind, door, next_id);
        next_id += 1;
    }
}

// ---------------------------------------------------------------------------------------------
// Room collections

/// `FirstFloorRoomCollection` / `SecondFloorRoomCollection` (the third floor uses the
/// second floor's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Floor {
    First,
    Upper,
}

impl Floor {
    fn draw(random: &mut Random, prefix: &str, bound: i32) -> String {
        format!("{prefix}{}", random.next_int_bounded(bound) + 1)
    }

    fn room_1x1(self, random: &mut Random) -> String {
        match self {
            Self::First => Self::draw(random, "1x1_a", 5),
            Self::Upper => Self::draw(random, "1x1_b", 5),
        }
    }

    fn room_1x1_secret(random: &mut Random) -> String {
        Self::draw(random, "1x1_as", 4)
    }

    fn room_1x2_side(self, random: &mut Random, stairs: bool) -> String {
        match self {
            Self::First => Self::draw(random, "1x2_a", 9),
            Self::Upper if stairs => "1x2_c_stairs".to_owned(),
            Self::Upper => Self::draw(random, "1x2_c", 4),
        }
    }

    fn room_1x2_front(self, random: &mut Random, stairs: bool) -> String {
        match self {
            Self::First => Self::draw(random, "1x2_b", 5),
            Self::Upper if stairs => "1x2_d_stairs".to_owned(),
            Self::Upper => Self::draw(random, "1x2_d", 5),
        }
    }

    fn room_1x2_secret(self, random: &mut Random) -> String {
        match self {
            Self::First => Self::draw(random, "1x2_s", 2),
            Self::Upper => Self::draw(random, "1x2_se", 1),
        }
    }

    fn room_2x2(self, random: &mut Random) -> String {
        match self {
            Self::First => Self::draw(random, "2x2_a", 4),
            Self::Upper => Self::draw(random, "2x2_b", 5),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Piece placer

/// `pos.relative(direction, distance)`.
const fn rel(pos: BlockPos, direction: Direction, distance: i32) -> BlockPos {
    offset(
        pos,
        step_x(direction) * distance,
        match direction {
            Direction::Up => distance,
            Direction::Down => -distance,
            _ => 0,
        },
        step_z(direction) * distance,
    )
}

/// `BlockPos.rotate(rotation)` around the origin.
const fn rotate_pos(pos: BlockPos, rotation: Rotation) -> BlockPos {
    match rotation {
        Rotation::None => pos,
        Rotation::Clockwise90 => BlockPos::new(-pos.z, pos.y, pos.x),
        Rotation::Clockwise180 => BlockPos::new(-pos.x, pos.y, -pos.z),
        Rotation::Counterclockwise90 => BlockPos::new(pos.z, pos.y, -pos.x),
    }
}

/// `PlacementData`: where the outer wall walk is.
#[derive(Debug, Clone)]
struct WallWalk {
    rotation: Rotation,
    position: BlockPos,
    wall: &'static str,
}

/// One step of the outer-wall walk: an outer corner, an inner corner, or a
/// straight move along the outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OuterStep {
    Turn,
    InnerTurn,
    Straight,
}

/// Where the outer-wall walk currently stands on the plan grid and which way
/// it faces. The walk always starts facing south, so south is also the
/// heading that counts as home.
struct WallCursor {
    x: i32,
    y: i32,
    facing: Direction,
}

impl WallCursor {
    fn is_home(&self, end_x: i32, end_y: i32) -> bool {
        self.x == end_x && self.y == end_y && self.facing == Direction::South
    }

    fn move_forward(&mut self) {
        self.x += step_x(self.facing);
        self.y += step_z(self.facing);
    }
}

/// The rotated directions and piece rotations a roof pass needs, worked out
/// once from the mansion rotation.
#[derive(Debug, Clone, Copy)]
struct RoofFrame {
    north: Direction,
    east: Direction,
    south: Direction,
    west: Direction,
    cw_quarter: Rotation,
    half_turn: Rotation,
    ccw_quarter: Rotation,
}

impl RoofFrame {
    const fn of(rotation: Rotation) -> Self {
        Self {
            north: rotation.rotate_direction(Direction::North),
            east: rotation.rotate_direction(Direction::East),
            south: rotation.rotate_direction(Direction::South),
            west: rotation.rotate_direction(Direction::West),
            cw_quarter: rotation.then(Rotation::Clockwise90),
            half_turn: rotation.then(Rotation::Clockwise180),
            ccw_quarter: rotation.then(Rotation::Counterclockwise90),
        }
    }
}

/// `MansionPiecePlacer`.
struct PiecePlacer<'r> {
    random: &'r mut Random,
    pieces: Vec<MansionPiece>,
    start_x: i32,
    start_y: i32,
}

impl<'r> PiecePlacer<'r> {
    fn new(random: &'r mut Random) -> Self {
        Self {
            random,
            pieces: Vec::new(),
            start_x: 0,
            start_y: 0,
        }
    }

    fn build(
        mut self,
        origin: BlockPos,
        rotation: Rotation,
        plan: &MansionGrid,
    ) -> Vec<MansionPiece> {
        self.create_mansion(origin, rotation, plan);
        std::mem::take(&mut self.pieces)
    }

    fn add(&mut self, name: &str, position: BlockPos, rotation: Rotation) {
        self.add_mirrored(name, position, rotation, Mirror::None);
    }

    fn add_mirrored(&mut self, name: &str, position: BlockPos, rotation: Rotation, mirror: Mirror) {
        // Every name the planner uses is a decoded template (checked when the generator was
        // built), so no piece is ever skipped here.
        if let Some(piece) = MansionPiece::new(name, position, rotation, mirror) {
            self.pieces.push(piece);
        }
    }

    /// The position of grid cell (`x`, `y`) from `origin` (`8 + (y - startY) * 8` south and
    /// `(x - startX) * 8 + east` east).
    fn cell(&self, origin: BlockPos, rotation: Rotation, x: i32, y: i32, east: i32) -> BlockPos {
        let pos = rel(
            origin,
            rotation.rotate_direction(Direction::South),
            8 + (y - self.start_y) * 8,
        );
        rel(
            pos,
            rotation.rotate_direction(Direction::East),
            east + (x - self.start_x) * 8,
        )
    }

    /// Builds the whole mansion from a finished plan: the outer wall walks
    /// (entrance first, then the raised second walk derived from it), the
    /// third-floor walk from the first house cell found scanning rows from the
    /// top, each cell in reverse, the two roofs, then per floor the corridor
    /// floors and carpets followed by the rooms.
    fn create_mansion(&mut self, origin: BlockPos, rotation: Rotation, mansion: &MansionGrid) {
        let (mut ground_walk, mut upper_walk) = self.begin_wall_walks(origin, rotation);
        self.walk_outlines(&mut ground_walk, &mut upper_walk, rotation, mansion);
        self.create_roof(
            offset(origin, 0, 16, 0),
            rotation,
            &mansion.base,
            Some(&mansion.third),
        );
        self.create_roof(offset(origin, 0, 27, 0), rotation, &mansion.third, None);

        for floor_num in 0..3usize {
            let floor_y =
                8 * i32::try_from(floor_num).unwrap_or(0) + if floor_num == 2 { 3 } else { 0 };
            let floor_origin = offset(origin, 0, floor_y, 0);
            self.lay_corridor_floor(floor_num, floor_origin, rotation, mansion);
            self.lay_room_floor(floor_num, floor_origin, rotation, mansion);
        }
    }

    /// Places the entrance, then derives the raised second-floor walk from
    /// where that leaves the first walk: eight blocks up, window walls. The
    /// entrance must come first because the second walk reads its result.
    fn begin_wall_walks(&mut self, origin: BlockPos, rotation: Rotation) -> (WallWalk, WallWalk) {
        let mut ground = WallWalk {
            rotation,
            position: origin,
            wall: "wall_flat",
        };
        self.entrance(&mut ground);
        let upper = WallWalk {
            rotation: ground.rotation,
            position: offset(ground.position, 0, 8, 0),
            wall: "wall_window",
        };
        (ground, upper)
    }

    /// Runs both outer walks over the base plan, then finds the first house
    /// cell of the third-floor plan (rows from the top, each row scanned in
    /// reverse) and walks that outline from there.
    fn walk_outlines(
        &mut self,
        ground: &mut WallWalk,
        upper: &mut WallWalk,
        rotation: Rotation,
        mansion: &MansionGrid,
    ) {
        self.start_x = mansion.entrance_x + 1;
        self.start_y = mansion.entrance_y + 1;
        let finish = (mansion.entrance_x + 1, mansion.entrance_y);
        let start = (self.start_x, self.start_y);
        self.traverse_outer_walls(
            &mut *ground,
            &mansion.base,
            start.0,
            start.1,
            finish.0,
            finish.1,
        );
        self.traverse_outer_walls(
            &mut *upper,
            &mansion.base,
            start.0,
            start.1,
            finish.0,
            finish.1,
        );
        let mut third_walk = WallWalk {
            rotation: ground.rotation,
            position: offset(ground.position, 0, 19, 0),
            wall: "wall_window",
        };
        'search: for row in 0..mansion.third.height {
            for col in (0..mansion.third.width).rev() {
                if is_house(&mansion.third, col, row) {
                    third_walk.position = rel(
                        third_walk.position,
                        rotation.rotate_direction(Direction::South),
                        8 + (row - self.start_y) * 8,
                    );
                    third_walk.position = rel(
                        third_walk.position,
                        rotation.rotate_direction(Direction::East),
                        (col - self.start_x) * 8,
                    );
                    self.traverse_wall_piece(&mut third_walk);
                    self.traverse_outer_walls(&mut third_walk, &mansion.third, col, row, col, row);
                    break 'search;
                }
            }
        }
    }

    /// Lays one floor's corridor floors and the carpets joining neighbouring
    /// corridor cells, scanning the plan row by row.
    fn lay_corridor_floor(
        &mut self,
        floor_num: usize,
        floor_origin: BlockPos,
        rotation: Rotation,
        mansion: &MansionGrid,
    ) {
        let grid = if floor_num == 2 {
            &mansion.third
        } else {
            &mansion.base
        };
        let rooms = &mansion.rooms[floor_num];
        let east = rotation.rotate_direction(Direction::East);
        let south = rotation.rotate_direction(Direction::South);
        let west = rotation.rotate_direction(Direction::West);
        let north = rotation.rotate_direction(Direction::North);
        let (south_carpet, west_carpet) = if floor_num == 0 {
            ("carpet_south_1", "carpet_west_1")
        } else {
            ("carpet_south_2", "carpet_west_2")
        };
        let joins = |x: i32, y: i32| {
            grid.get(x, y) == CORRIDOR || rooms.get(x, y) & ROOM_CORRIDOR_FLAG == ROOM_CORRIDOR_FLAG
        };
        for row in 0..grid.height {
            for col in 0..grid.width {
                if grid.get(col, row) != CORRIDOR {
                    continue;
                }
                let pos = self.cell(floor_origin, rotation, col, row, 0);
                self.add("corridor_floor", pos, rotation);
                if joins(col, row - 1) {
                    self.add("carpet_north", offset(rel(pos, east, 1), 0, 1, 0), rotation);
                }
                if joins(col + 1, row) {
                    let p = rel(rel(pos, south, 1), east, 5);
                    self.add("carpet_east", offset(p, 0, 1, 0), rotation);
                }
                if joins(col, row + 1) {
                    let p = rel(rel(pos, south, 5), west, 1);
                    self.add(south_carpet, p, rotation);
                }
                if joins(col - 1, row) {
                    let p = rel(rel(pos, west, 1), north, 1);
                    self.add(west_carpet, p, rotation);
                }
            }
        }
    }

    /// Chooses a room cell's door side: a random horizontal neighbour that is a
    /// corridor, when the room has a door; a doorless room's origin cell reports
    /// the up side. The draw is spent only when there is a choice to make.
    fn pick_room_door(
        &mut self,
        grid: &SimpleGrid,
        room_data: i32,
        x: i32,
        y: i32,
    ) -> Option<Direction> {
        let mut options = Vec::new();
        if room_data & ROOM_DOOR_FLAG == ROOM_DOOR_FLAG {
            for direction in HORIZONTAL {
                if grid.get(x + step_x(direction), y + step_z(direction)) == CORRIDOR {
                    options.push(direction);
                }
            }
        }
        if options.is_empty() {
            return (room_data & ROOM_ORIGIN_FLAG == ROOM_ORIGIN_FLAG).then_some(Direction::Up);
        }
        let pick = self
            .random
            .next_int_bounded(i32::try_from(options.len()).unwrap_or(i32::MAX));
        Some(options[usize::try_from(pick).unwrap_or(0)])
    }

    /// Lays one floor's rooms: the wall and door pieces around each room cell,
    /// then the room piece itself. Door directions are drawn per room cell.
    fn lay_room_floor(
        &mut self,
        floor_num: usize,
        floor_origin: BlockPos,
        rotation: Rotation,
        mansion: &MansionGrid,
    ) {
        let grid = if floor_num == 2 {
            &mansion.third
        } else {
            &mansion.base
        };
        let rooms = &mansion.rooms[floor_num];
        let collection = if floor_num == 0 {
            Floor::First
        } else {
            Floor::Upper
        };
        let east = rotation.rotate_direction(Direction::East);
        let south = rotation.rotate_direction(Direction::South);
        let north = rotation.rotate_direction(Direction::North);
        let (wall_piece, door_piece) = if floor_num == 0 {
            ("indoors_wall_1", "indoors_door_1")
        } else {
            ("indoors_wall_2", "indoors_door_2")
        };
        for y in 0..grid.height {
            for x in 0..grid.width {
                let mut third_start = floor_num == 2 && grid.get(x, y) == START_ROOM;
                if grid.get(x, y) != ROOM && !third_start {
                    continue;
                }
                let room_data = rooms.get(x, y);
                let room_type = room_data & ROOM_TYPE_MASK;
                let room_id = room_data & ROOM_ID_MASK;
                third_start = third_start && room_data & ROOM_CORRIDOR_FLAG == ROOM_CORRIDOR_FLAG;
                let door_dir = self.pick_room_door(grid, room_data, x, y);
                let room_pos = self.cell(floor_origin, rotation, x, y, -1);
                let pick = |side: Direction| {
                    if door_dir == Some(side) {
                        door_piece
                    } else {
                        wall_piece
                    }
                };
                if is_house(grid, x - 1, y) && !mansion.is_room_id(x - 1, y, floor_num, room_id) {
                    self.add(pick(Direction::West), room_pos, rotation);
                }
                if grid.get(x + 1, y) == CORRIDOR && !third_start {
                    let p = rel(room_pos, east, 8);
                    self.add(pick(Direction::East), p, rotation);
                }
                if is_house(grid, x, y + 1) && !mansion.is_room_id(x, y + 1, floor_num, room_id) {
                    let p = rel(rel(room_pos, south, 7), east, 7);
                    self.add(
                        pick(Direction::South),
                        p,
                        rotation.then(Rotation::Clockwise90),
                    );
                }
                if grid.get(x, y - 1) == CORRIDOR && !third_start {
                    let p = rel(rel(room_pos, north, 1), east, 7);
                    self.add(
                        pick(Direction::North),
                        p,
                        rotation.then(Rotation::Clockwise90),
                    );
                }
                match (room_type, door_dir) {
                    (ROOM_1X1, _) => self.room_1x1(room_pos, rotation, door_dir, collection),
                    (ROOM_1X2, Some(door)) => {
                        let room_dir = mansion.room_1x2_direction(x, y, floor_num, room_id);
                        let stairs = room_data & ROOM_STAIRS_FLAG == ROOM_STAIRS_FLAG;
                        self.room_1x2(room_pos, rotation, room_dir, door, collection, stairs);
                    }
                    (ROOM_2X2, Some(Direction::Up)) => {
                        self.room_2x2_secret(room_pos, rotation);
                    }
                    (ROOM_2X2, Some(door)) => {
                        let mut room_dir = clockwise(door);
                        if !mansion.is_room_id(
                            x + step_x(room_dir),
                            y + step_z(room_dir),
                            floor_num,
                            room_id,
                        ) {
                            room_dir = room_dir.opposite();
                        }
                        self.room_2x2(room_pos, rotation, room_dir, door, collection);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Walks the outline of `grid` clockwise from (`start_x`, `start_y`) heading
    /// south, placing walls and corners, until it is back at (`end_x`, `end_y`)
    /// heading south again.
    fn traverse_outer_walls(
        &mut self,
        data: &mut WallWalk,
        grid: &SimpleGrid,
        start_x: i32,
        start_y: i32,
        end_x: i32,
        end_y: i32,
    ) {
        let mut cursor = WallCursor {
            x: start_x,
            y: start_y,
            facing: Direction::South,
        };
        loop {
            match Self::outer_step(grid, cursor.x, cursor.y, cursor.facing) {
                OuterStep::Turn => self.outer_turn_step(data, &mut cursor, end_x, end_y),
                OuterStep::InnerTurn => Self::inner_turn_step(data, &mut cursor),
                OuterStep::Straight => {
                    cursor.move_forward();
                    self.place_wall_piece_unless_home(data, &cursor, end_x, end_y);
                }
            }
            if cursor.is_home(end_x, end_y) {
                break;
            }
        }
    }

    /// An outer corner: rounds the corner, turns the cursor clockwise, then
    /// places a wall piece unless the turn brought the walk home.
    fn outer_turn_step(
        &mut self,
        data: &mut WallWalk,
        cursor: &mut WallCursor,
        end_x: i32,
        end_y: i32,
    ) {
        self.traverse_turn(data);
        cursor.facing = clockwise(cursor.facing);
        self.place_wall_piece_unless_home(data, cursor, end_x, end_y);
    }

    /// An inner corner: rounds it, steps the cursor forward, and turns it
    /// counter-clockwise to follow the outline in.
    fn inner_turn_step(data: &mut WallWalk, cursor: &mut WallCursor) {
        Self::traverse_inner_turn(data);
        cursor.move_forward();
        cursor.facing = counter_clockwise(cursor.facing);
    }

    /// Places a wall piece at the walk's current spot, unless the walk has
    /// just come home. Callers invoke this after their turn or move, at the
    /// moment the piece belongs.
    fn place_wall_piece_unless_home(
        &mut self,
        data: &mut WallWalk,
        cursor: &WallCursor,
        end_x: i32,
        end_y: i32,
    ) {
        if !cursor.is_home(end_x, end_y) {
            self.traverse_wall_piece(data);
        }
    }

    /// Classifies the next outline step from the cell ahead and the cell to its
    /// counter-clockwise side: no house ahead is an outer turn, a house to that
    /// side is an inner turn, anything else is a straight step.
    fn outer_step(grid: &SimpleGrid, x: i32, y: i32, facing: Direction) -> OuterStep {
        let ahead = (x + step_x(facing), y + step_z(facing));
        if !is_house(grid, ahead.0, ahead.1) {
            return OuterStep::Turn;
        }
        let ccw = counter_clockwise(facing);
        let flank = (ahead.0 + step_x(ccw), ahead.1 + step_z(ccw));
        if is_house(grid, flank.0, flank.1) {
            OuterStep::InnerTurn
        } else {
            OuterStep::Straight
        }
    }

    /// Lays the roof over a floor plan in three row-major passes: the caps and
    /// fronts over uncovered house cells, the small walls where a floor above
    /// covers the cell, then the corners over the uncovered cells again. Piece
    /// order within each pass is east, west, north, south neighbours.
    fn create_roof(
        &mut self,
        roof_origin: BlockPos,
        rotation: Rotation,
        grid: &SimpleGrid,
        above: Option<&SimpleGrid>,
    ) {
        let frame = RoofFrame::of(rotation);
        self.roof_caps(roof_origin, rotation, grid, above, frame);
        if above.is_some() {
            self.roof_side_walls(roof_origin, rotation, grid, above, frame);
        }
        self.roof_corners(roof_origin, rotation, grid, above, frame);
    }

    /// The first roof pass: a roof cap over every house cell the floor above
    /// does not cover, with a front piece on each exposed side.
    fn roof_caps(
        &mut self,
        roof_origin: BlockPos,
        rotation: Rotation,
        grid: &SimpleGrid,
        above: Option<&SimpleGrid>,
        frame: RoofFrame,
    ) {
        let house = |x: i32, y: i32| is_house(grid, x, y);
        let covered = |x: i32, y: i32| above.is_some_and(|above| is_house(above, x, y));
        for row in 0..grid.height {
            for col in 0..grid.width {
                let position = self.cell(roof_origin, rotation, col, row, 0);
                if !house(col, row) || covered(col, row) {
                    continue;
                }
                self.add("roof", offset(position, 0, 3, 0), rotation);
                if !house(col + 1, row) {
                    self.add("roof_front", rel(position, frame.east, 6), rotation);
                }
                if !house(col - 1, row) {
                    self.add(
                        "roof_front",
                        rel(rel(position, frame.east, 0), frame.south, 7),
                        frame.half_turn,
                    );
                }
                if !house(col, row - 1) {
                    self.add(
                        "roof_front",
                        rel(position, frame.west, 1),
                        frame.ccw_quarter,
                    );
                }
                if !house(col, row + 1) {
                    self.add(
                        "roof_front",
                        rel(rel(position, frame.east, 6), frame.south, 6),
                        frame.cw_quarter,
                    );
                }
            }
        }
    }

    /// The second roof pass, only where a floor above covers the cell: small
    /// walls on the exposed sides of this floor's plan, and small-wall corners
    /// where two exposed sides meet.
    fn roof_side_walls(
        &mut self,
        roof_origin: BlockPos,
        rotation: Rotation,
        grid: &SimpleGrid,
        above: Option<&SimpleGrid>,
        frame: RoofFrame,
    ) {
        let house = |x: i32, y: i32| is_house(grid, x, y);
        let covered = |x: i32, y: i32| above.is_some_and(|above| is_house(above, x, y));
        for row in 0..grid.height {
            for col in 0..grid.width {
                let position = self.cell(roof_origin, rotation, col, row, 0);
                if !house(col, row) || !covered(col, row) {
                    continue;
                }
                if !house(col + 1, row) {
                    self.add("small_wall", rel(position, frame.east, 7), rotation);
                }
                if !house(col - 1, row) {
                    self.add(
                        "small_wall",
                        rel(rel(position, frame.west, 1), frame.south, 6),
                        frame.half_turn,
                    );
                }
                if !house(col, row - 1) {
                    self.add(
                        "small_wall",
                        rel(rel(position, frame.west, 0), frame.north, 1),
                        frame.ccw_quarter,
                    );
                }
                if !house(col, row + 1) {
                    self.add(
                        "small_wall",
                        rel(rel(position, frame.east, 6), frame.south, 7),
                        frame.cw_quarter,
                    );
                }
                if !house(col + 1, row) {
                    if !house(col, row - 1) {
                        self.add(
                            "small_wall_corner",
                            rel(rel(position, frame.east, 7), frame.north, 2),
                            rotation,
                        );
                    }
                    if !house(col, row + 1) {
                        self.add(
                            "small_wall_corner",
                            rel(rel(position, frame.east, 8), frame.south, 7),
                            frame.cw_quarter,
                        );
                    }
                }
                if !house(col - 1, row) {
                    if !house(col, row - 1) {
                        self.add(
                            "small_wall_corner",
                            rel(rel(position, frame.west, 2), frame.north, 1),
                            frame.ccw_quarter,
                        );
                    }
                    if !house(col, row + 1) {
                        self.add(
                            "small_wall_corner",
                            rel(rel(position, frame.west, 1), frame.south, 8),
                            frame.half_turn,
                        );
                    }
                }
            }
        }
    }

    /// The third roof pass: outer corners where two exposed sides meet, and
    /// inner corners where an exposed side meets a diagonal house cell, over
    /// the uncovered house cells. The east side is handled before the west.
    fn roof_corners(
        &mut self,
        roof_origin: BlockPos,
        rotation: Rotation,
        grid: &SimpleGrid,
        above: Option<&SimpleGrid>,
        frame: RoofFrame,
    ) {
        let house = |x: i32, y: i32| is_house(grid, x, y);
        let covered = |x: i32, y: i32| above.is_some_and(|above| is_house(above, x, y));
        for row in 0..grid.height {
            for col in 0..grid.width {
                let position = self.cell(roof_origin, rotation, col, row, 0);
                if !house(col, row) || covered(col, row) {
                    continue;
                }
                if !house(col + 1, row) {
                    let edge = rel(position, frame.east, 6);
                    if !house(col, row + 1) {
                        self.add("roof_corner", rel(edge, frame.south, 6), rotation);
                    } else if house(col + 1, row + 1) {
                        self.add("roof_inner_corner", rel(edge, frame.south, 5), rotation);
                    }
                    if !house(col, row - 1) {
                        self.add("roof_corner", edge, frame.ccw_quarter);
                    } else if house(col + 1, row - 1) {
                        self.add(
                            "roof_inner_corner",
                            rel(rel(position, frame.east, 9), frame.north, 2),
                            frame.cw_quarter,
                        );
                    }
                }
                if !house(col - 1, row) {
                    let edge = rel(rel(position, frame.east, 0), frame.south, 0);
                    if !house(col, row + 1) {
                        self.add("roof_corner", rel(edge, frame.south, 6), frame.cw_quarter);
                    } else if house(col - 1, row + 1) {
                        self.add(
                            "roof_inner_corner",
                            rel(rel(edge, frame.south, 8), frame.west, 3),
                            frame.ccw_quarter,
                        );
                    }
                    if !house(col, row - 1) {
                        self.add("roof_corner", edge, frame.half_turn);
                    } else if house(col - 1, row - 1) {
                        self.add(
                            "roof_inner_corner",
                            rel(edge, frame.south, 1),
                            frame.half_turn,
                        );
                    }
                }
            }
        }
    }

    /// `entrance`: the entrance piece 9 blocks west, then the walk moves 16 blocks south.
    fn entrance(&mut self, data: &mut WallWalk) {
        let west = data.rotation.rotate_direction(Direction::West);
        self.add("entrance", rel(data.position, west, 9), data.rotation);
        data.position = rel(
            data.position,
            data.rotation.rotate_direction(Direction::South),
            16,
        );
    }

    /// `traverseWallPiece`.
    fn traverse_wall_piece(&mut self, data: &mut WallWalk) {
        let east = data.rotation.rotate_direction(Direction::East);
        self.add(data.wall, rel(data.position, east, 7), data.rotation);
        data.position = rel(
            data.position,
            data.rotation.rotate_direction(Direction::South),
            8,
        );
    }

    /// `traverseTurn`: an outer corner, turning the walk clockwise.
    fn traverse_turn(&mut self, data: &mut WallWalk) {
        let south = data.rotation.rotate_direction(Direction::South);
        data.position = rel(data.position, south, -1);
        self.add("wall_corner", data.position, data.rotation);
        data.position = rel(data.position, south, -7);
        data.position = rel(
            data.position,
            data.rotation.rotate_direction(Direction::West),
            -6,
        );
        data.rotation = data.rotation.then(Rotation::Clockwise90);
    }

    /// `traverseInnerTurn`: an inner corner, turning the walk counter-clockwise.
    fn traverse_inner_turn(data: &mut WallWalk) {
        data.position = rel(
            data.position,
            data.rotation.rotate_direction(Direction::South),
            6,
        );
        data.position = rel(
            data.position,
            data.rotation.rotate_direction(Direction::East),
            8,
        );
        data.rotation = data.rotation.then(Rotation::Counterclockwise90);
    }

    /// `addRoom1x1`.
    fn room_1x1(
        &mut self,
        room_pos: BlockPos,
        rotation: Rotation,
        door: Option<Direction>,
        floor: Floor,
    ) {
        let mut piece_rotation = Rotation::None;
        let mut name = floor.room_1x1(self.random);
        match door {
            Some(Direction::East) => {}
            Some(Direction::North) => piece_rotation = Rotation::Counterclockwise90,
            Some(Direction::West) => piece_rotation = Rotation::Clockwise180,
            Some(Direction::South) => piece_rotation = Rotation::Clockwise90,
            _ => name = Floor::room_1x1_secret(self.random),
        }
        let zero = zero_position_with(
            BlockPos::new(1, 0, 0),
            Mirror::None,
            piece_rotation,
            (7, 0, 7),
        );
        let piece_rotation = piece_rotation.then(rotation);
        let turned = rotate_pos(zero, rotation);
        let pos = offset(room_pos, turned.x, 0, turned.z);
        self.add(&name, pos, piece_rotation);
    }

    /// `addRoom1x2`.
    #[allow(clippy::too_many_arguments, reason = "the vanilla method's parameters")]
    fn room_1x2(
        &mut self,
        room_pos: BlockPos,
        rotation: Rotation,
        room_dir: Option<Direction>,
        door: Direction,
        floor: Floor,
        stairs: bool,
    ) {
        use Direction::{East, North, South, Up, West};
        let e = rotation.rotate_direction(East);
        let s = rotation.rotate_direction(South);
        let n = rotation.rotate_direction(North);
        let w = rotation.rotate_direction(West);
        let cw90 = rotation.then(Rotation::Clockwise90);
        let cw180 = rotation.then(Rotation::Clockwise180);
        let ccw90 = rotation.then(Rotation::Counterclockwise90);
        let Some(room_dir) = room_dir else { return };
        let (pos, side, piece_rotation, mirror) = match (door, room_dir) {
            (East, South) => (rel(room_pos, e, 1), Some(true), rotation, Mirror::None),
            (East, North) => (
                rel(rel(room_pos, e, 1), s, 6),
                Some(true),
                rotation,
                Mirror::LeftRight,
            ),
            (West, North) => (
                rel(rel(room_pos, e, 7), s, 6),
                Some(true),
                cw180,
                Mirror::None,
            ),
            (West, South) => (rel(room_pos, e, 7), Some(true), rotation, Mirror::FrontBack),
            (South, East) => (rel(room_pos, e, 1), Some(true), cw90, Mirror::LeftRight),
            (South, West) => (rel(room_pos, e, 7), Some(true), cw90, Mirror::None),
            (North, West) => (
                rel(rel(room_pos, e, 7), s, 6),
                Some(true),
                cw90,
                Mirror::FrontBack,
            ),
            (North, East) => (
                rel(rel(room_pos, e, 1), s, 6),
                Some(true),
                ccw90,
                Mirror::None,
            ),
            (South, North) => (
                rel(rel(room_pos, e, 1), n, 8),
                Some(false),
                rotation,
                Mirror::None,
            ),
            (North, South) => (
                rel(rel(room_pos, e, 7), s, 14),
                Some(false),
                cw180,
                Mirror::None,
            ),
            (West, East) => (rel(room_pos, e, 15), Some(false), cw90, Mirror::None),
            (East, West) => (
                rel(rel(room_pos, w, 7), s, 6),
                Some(false),
                ccw90,
                Mirror::None,
            ),
            (Up, East) => (rel(room_pos, e, 15), None, cw90, Mirror::None),
            (Up, South) => (rel(rel(room_pos, e, 1), n, 0), None, rotation, Mirror::None),
            _ => return,
        };
        let name = match side {
            Some(true) => floor.room_1x2_side(self.random, stairs),
            Some(false) => floor.room_1x2_front(self.random, stairs),
            None => floor.room_1x2_secret(self.random),
        };
        self.add_mirrored(&name, pos, piece_rotation, mirror);
    }

    /// `addRoom2x2`.
    fn room_2x2(
        &mut self,
        room_pos: BlockPos,
        rotation: Rotation,
        room_dir: Direction,
        door: Direction,
        floor: Floor,
    ) {
        use Direction::{East, North, South, West};
        let cw90 = rotation.then(Rotation::Clockwise90);
        let cw180 = rotation.then(Rotation::Clockwise180);
        let ccw90 = rotation.then(Rotation::Counterclockwise90);
        let (east, south, piece_rotation, mirror) = match (door, room_dir) {
            (East, South) => (-7, 0, rotation, Mirror::None),
            (East, North) => (-7, 6, rotation, Mirror::LeftRight),
            (North, East) => (1, 14, ccw90, Mirror::None),
            (North, West) => (7, 14, ccw90, Mirror::LeftRight),
            (South, West) => (7, -8, cw90, Mirror::None),
            (South, East) => (1, -8, cw90, Mirror::LeftRight),
            (West, North) => (15, 6, cw180, Mirror::None),
            (West, South) => (15, 0, rotation, Mirror::FrontBack),
            _ => (0, 0, rotation, Mirror::None),
        };
        let pos = rel(room_pos, rotation.rotate_direction(East), east);
        let pos = rel(pos, rotation.rotate_direction(South), south);
        let name = floor.room_2x2(self.random);
        self.add_mirrored(&name, pos, piece_rotation, mirror);
    }

    /// `addRoom2x2Secret`.
    fn room_2x2_secret(&mut self, room_pos: BlockPos, rotation: Rotation) {
        let pos = rel(room_pos, rotation.rotate_direction(Direction::East), 1);
        self.add("2x2_s1", pos, rotation);
    }
}

// ---------------------------------------------------------------------------------------------
// The piece

/// `WoodlandMansionPiece`: a `woodland_mansion/` template placed with a rotation and mirror,
/// without its entities and without structure blocks. Data markers become chests and mobs.
#[derive(Debug, Clone)]
pub struct MansionPiece {
    header: PieceHeader,
    template: TemplatePiece,
    entities: Vec<Compound>,
}

impl MansionPiece {
    /// The template `name` (after `woodland_mansion/`) at `position`; `None` when the
    /// template is not one of the mansion's.
    fn new(name: &str, position: BlockPos, rotation: Rotation, mirror: Mirror) -> Option<Self> {
        let template = templates().ok()?.get(name).cloned()?;
        let settings = PlaceSettings {
            ignore_entities: true,
            rotation,
            mirror,
            processors: vec![Processor::ignore_structure_blocks()],
            ..PlaceSettings::default()
        };
        let template = TemplatePiece {
            template_name: name.to_owned(),
            template,
            settings,
            position,
        };
        let header = template.header(MANSION_PIECE, 0);
        Some(Self {
            header,
            template,
            entities: Vec::new(),
        })
    }

    /// `templateName`: the template's name after `woodland_mansion/` (`1x1_a1`).
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }

    /// `templatePosition`.
    pub const fn template_position(&self) -> BlockPos {
        self.template.position
    }

    /// The rotation the template is placed with.
    pub const fn rotation(&self) -> Rotation {
        self.template.settings.rotation
    }

    /// The mirror the template is placed with.
    pub const fn mirror(&self) -> Mirror {
        self.template.settings.mirror
    }

    /// The mobs the data markers spawned so far, as entity NBT (evokers, vindicators and
    /// allays), emptied by the call.
    pub fn take_entities(&mut self) -> Vec<Compound> {
        std::mem::take(&mut self.entities)
    }
}

impl Piece for MansionPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let rotation = self.template.settings.rotation;
        let mut entities = Vec::new();
        self.template
            .post_process(&mut self.header, context, |marker, pos, context| {
                handle_data_marker(marker, pos, rotation, context, &mut entities);
            });
        self.entities.append(&mut entities);
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("Rot", self.template.settings.rotation.nbt_name());
        tag.insert("Mi", self.template.settings.mirror.nbt_name());
    }

    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.header.bbox.move_by(dx, dy, dz);
        self.template.move_by(dx, dy, dz);
    }
}

/// `handleDataMarker`: `Chest*` markers place a chest (facing the marker's direction turned
/// by the piece's rotation) with the mansion loot table; `Mage`, `Warrior` and
/// `Group of Allays` spawn one evoker, one vindicator or one to three allays and clear the
/// marker's block.
fn handle_data_marker(
    marker: &str,
    pos: BlockPos,
    rotation: Rotation,
    context: &mut PostProcessContext<'_, '_>,
    entities: &mut Vec<Compound>,
) {
    if marker.starts_with("Chest") {
        let facing = match marker {
            "ChestWest" => Some(Direction::West),
            "ChestEast" => Some(Direction::East),
            "ChestSouth" => Some(Direction::South),
            "ChestNorth" => Some(Direction::North),
            _ => None,
        };
        let chest = facing.map_or(known().chest, |facing| {
            with_property(
                known().chest,
                "facing",
                direction_name(rotation.rotate_direction(facing)),
            )
        });
        let chunk_box = context.chunk_box;
        create_chest_at(
            context.level,
            &chunk_box,
            context.random,
            pos,
            MANSION_LOOT,
            Some(chest),
        );
        return;
    }
    let mobs: Vec<MobKind> = match marker {
        "Mage" => vec![MobKind::Evoker],
        "Warrior" => vec![MobKind::Vindicator],
        "Group of Allays" => {
            let count = context.level.region_random().next_int_bounded(3) + 1;
            (0..count).map(|_| MobKind::Allay).collect()
        }
        _ => return,
    };
    for mob in mobs {
        entities.push(spawn_mob(context.level, mob, pos));
        context.level.set_block(pos, known().air, 2);
    }
}

/// The mobs a mansion's data markers spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MobKind {
    Evoker,
    Vindicator,
    Allay,
}

/// A mob spawned at `pos` by a data marker: persistent, at the block's bottom centre, after
/// its `finalizeSpawn` (`crate::structure::spawn`). It also goes into the chunk being
/// decorated.
fn spawn_mob(level: &mut FeatureLevel<'_>, kind: MobKind, pos: BlockPos) -> Compound {
    let id = match kind {
        MobKind::Evoker => "minecraft:evoker",
        MobKind::Vindicator => "minecraft:vindicator",
        MobKind::Allay => "minecraft:allay",
    };
    let mob = crate::structure::spawn::structure_mob(
        level,
        id,
        pos,
        crate::structure::spawn::Place::Elsewhere,
    );
    level.add_entity(mob.clone());
    mob
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use plank_nbt::Tag;
    use plank_types::ChunkPos;

    use super::*;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::StartCache;
    use crate::structure::nbt::{canonical_hash, piece_tag, start_tag};

    /// The oracle's `ST` lines for mansions (`dev-notes/oracle/data/structure-starts-*.txt`):
    /// every start within 128 chunks of the origin plus the case chunks, as start chunk,
    /// piece count, box and the canonical hash of the start tag.
    const ORACLE: &[(i64, &str)] = &[
        (
            0,
            "-221 -52 531 -3548 63 -836 -3488 93 -758 5329401764894253076",
        ),
        (
            0,
            "-305 434 580 -4914 62 6884 -4854 92 6962 8707250380391510880",
        ),
        (
            1_234_567,
            "-194 -35 578 -3138 65 -620 -3078 95 -542 319248457413111504",
        ),
        (
            1_234_567,
            "195 257 608 3116 63 4078 3194 93 4138 -7105754587252382106",
        ),
    ];

    fn start_line(
        cache: &StartCache,
        generator: &OverworldGenerator,
        x: i32,
        z: i32,
    ) -> Option<String> {
        let env = generator.structure_env();
        let mansion = env.registry.structure("minecraft:mansion").unwrap().index;
        let start = cache.start(&env, ChunkPos::new(x, z), mansion)?;
        let start = start.lock().unwrap();
        let bbox = start.bbox().unwrap().to_array();
        let hash = canonical_hash(&Tag::Compound(start_tag(&start)));
        Some(format!(
            "{x} {z} {} {} {} {} {} {} {} {}",
            start.pieces.len(),
            bbox[0],
            bbox[1],
            bbox[2],
            bbox[3],
            bbox[4],
            bbox[5],
            hash.cast_signed()
        ))
    }

    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for seed in [0, 1_234_567] {
            let generator = OverworldGenerator::new(seed).unwrap();
            let cache = StartCache::new();
            for (_, line) in ORACLE.iter().filter(|(s, _)| *s == seed) {
                let mut parts = line.split(' ');
                let x: i32 = parts.next().unwrap().parse().unwrap();
                let z: i32 = parts.next().unwrap().parse().unwrap();
                assert_eq!(
                    start_line(&cache, &generator, x, z).as_deref(),
                    Some(*line),
                    "seed {seed}"
                );
            }
        }
    }

    /// The oracle's mansion lines of `structure-blocks-<seed>.txt`, case 7: per decorated
    /// chunk of the 3 × 3 around the start chunk the mansion's block writes and their hash
    /// (`G`), then the centre chunk's block hash (`C`) and its mansion chests with their loot
    /// seeds (`E`).
    const BLOCKS: &[(i64, (i32, i32), &str)] = &[
        (0, (-221, -52), "-222 -53 376 -3843805035969165596"),
        (0, (-221, -52), "-221 -53 936 -8745338228277605711"),
        (0, (-221, -52), "-220 -53 816 -7390258782618398621"),
        (0, (-221, -52), "-222 -52 4374 -5438434581393517513"),
        (0, (-221, -52), "-221 -52 5436 -2520691170916444623"),
        (0, (-221, -52), "-220 -52 5744 7528877811301252889"),
        (0, (-221, -52), "-222 -51 4496 -5700906595773962971"),
        (0, (-221, -52), "-221 -51 5179 -7531331426880962591"),
        (0, (-221, -52), "-220 -51 7891 5981783874834041388"),
        (1_234_567, (-194, -35), "-195 -36 8806 5000017041271412815"),
        (1_234_567, (-194, -35), "-194 -36 6824 7094840525971944436"),
        (1_234_567, (-194, -35), "-193 -36 3646 -1508344299511251451"),
        (1_234_567, (-194, -35), "-195 -35 7541 -1556566203388206653"),
        (1_234_567, (-194, -35), "-194 -35 7319 5760536850019102792"),
        (1_234_567, (-194, -35), "-193 -35 3924 767854696313563850"),
        (1_234_567, (-194, -35), "-195 -34 608 -4453392052769593175"),
        (1_234_567, (-194, -35), "-194 -34 797 5439535414985928750"),
        (1_234_567, (-194, -35), "-193 -34 46 193306291761452774"),
        (0, (-221, -52), "C -3316236585714115493"),
        (0, (-221, -52), "E -3534 69 -817 4505323998143608577"),
        (1_234_567, (-194, -35), "C 8686105105753964088"),
    ];

    /// The mansion's writes in each decorated chunk around `center`, as the oracle's `G`
    /// lines print them (without the case index and structure id).
    fn block_lines(seed: i64, center: (i32, i32)) -> Vec<String> {
        let generator = OverworldGenerator::new(seed).unwrap().with_structures(true);
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut trace = crate::feature::level::Trace::default();
        let center = ChunkPos::new(center.0, center.1);
        let chunks = generator.decorate_around(center, dimension, Some(&mut trace), "7", None);
        trace.finish();
        let mut lines: Vec<String> = trace
            .entries
            .iter()
            .filter(|(_, feature, writes, _)| feature == "minecraft:mansion" && *writes > 0)
            .map(|(label, _, writes, hash)| {
                format!("{} {writes} {hash}", label.trim_start_matches("7 "))
            })
            .collect();
        let chunk = &chunks[&center].chunk;
        lines.push(format!("C {}", crate::pipeline::chunk_block_hash(chunk)));
        for (pos, entity) in chunk.block_entities().live() {
            if entity.nbt.string("LootTable") == Some(MANSION_LOOT) {
                let seed = match entity.nbt.get("LootTableSeed") {
                    Some(Tag::Long(seed)) => *seed,
                    _ => 0,
                };
                let x = center.x * 16 + i32::from(pos.x);
                let z = center.z * 16 + i32::from(pos.z);
                lines.push(format!("E {x} {} {z} {seed}", pos.y));
            }
        }
        lines
    }

    #[test]
    #[ignore = "slow: terrain, starts and decoration around two mansions; run in release"]
    fn blocks_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (seed, center) in [(0, (-221, -52)), (1_234_567, (-194, -35))] {
            let expected: Vec<&str> = BLOCKS
                .iter()
                .filter(|(s, c, _)| *s == seed && *c == center)
                .map(|(_, _, line)| *line)
                .collect();
            assert_eq!(block_lines(seed, center), expected, "seed {seed}");
        }
    }

    #[test]
    fn grid_walls_close_and_rooms_have_ids() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::legacy(42);
        let grid = MansionGrid::new(&mut random);
        for y in 0..11 {
            for x in 0..11 {
                if grid.base.get(x, y) == ROOM {
                    assert!(grid.rooms[0].get(x, y) & ROOM_ID_MASK >= 10);
                }
            }
        }
        let pieces = generate_mansion(BlockPos::new(0, 70, 0), Rotation::None, &mut random);
        assert_eq!(pieces[0].template_name(), "entrance");
        assert!(
            pieces
                .iter()
                .any(|piece| piece.template_name() == "wall_corner")
        );
    }

    /// `clean_edges`: three house neighbours convert outright; exactly two convert only
    /// with at most one house diagonal; the scan is in place, so a cell converted
    /// earlier in the row counts as a house neighbour for the next cell.
    #[test]
    fn clean_edges_thresholds_and_in_place_scan() {
        // Three orthogonal house neighbours: converts.
        let mut grid = SimpleGrid::new(3, 3, BLOCKED);
        for (x, y) in [(0, 1), (2, 1), (1, 0)] {
            grid.set(x, y, ROOM);
        }
        assert!(clean_edges(&mut grid));
        assert_eq!(grid.get(1, 1), ROOM);

        // Exactly two orthogonal and two diagonal house neighbours: stays clear,
        // and nothing in this grid changes.
        let mut grid = SimpleGrid::new(3, 3, BLOCKED);
        for (x, y) in [(0, 1), (2, 1), (0, 0), (2, 0)] {
            grid.set(x, y, ROOM);
        }
        assert!(!clean_edges(&mut grid));
        assert_eq!(grid.get(1, 1), CLEAR);

        // In place: (1, 1) has two house neighbours (west and north) and no house
        // diagonal, so it converts; (2, 1) then sees it as a house neighbour and
        // reaches two orthogonal neighbours with one house diagonal, so it
        // converts too in the same pass. Without the in-place update (2, 1) would
        // have only one house neighbour.
        let mut grid = SimpleGrid::new(5, 3, BLOCKED);
        for (x, y) in [(0, 1), (1, 0), (3, 1)] {
            grid.set(x, y, ROOM);
        }
        assert!(clean_edges(&mut grid));
        assert_eq!(grid.get(1, 1), ROOM);
        assert_eq!(grid.get(2, 1), ROOM);
    }

    /// `recursive_corridor` with no depth left draws nothing and writes nothing.
    #[test]
    fn recursive_corridor_without_depth_draws_nothing() {
        let mut grid = SimpleGrid::new(5, 5, BLOCKED);
        let mut random = Random::legacy(7);
        let before = random.clone();
        recursive_corridor(&mut random, &mut grid, 2, 2, Direction::East, 0);
        assert_eq!(random, before);
        assert_eq!(grid.get(2, 2), CLEAR);
    }

    /// The eight extension attempts draw a direction each; a boolean is drawn only
    /// when the drawn direction is east (east is not the opposite of the east
    /// heading). With every target blocked no attempt recurses, so the consumed
    /// draws are exactly those.
    #[test]
    fn recursive_corridor_draws_boolean_only_for_east() {
        for seed in 0..100 {
            let mut probe = Random::legacy(seed);
            let mut saw_east = false;
            for _ in 0..8 {
                if probe.next_int_bounded(4) == 3 {
                    saw_east = true;
                    probe.next_boolean();
                }
            }
            if !saw_east {
                continue;
            }
            let mut grid = SimpleGrid::new(9, 9, BLOCKED);
            grid.fill(0, 0, 8, 8, BLOCKED);
            grid.set(4, 4, CLEAR);
            let mut random = Random::legacy(seed);
            recursive_corridor(&mut random, &mut grid, 4, 4, Direction::East, 3);
            assert_eq!(random, probe, "seed {seed}");
            assert_eq!(grid.get(4, 4), CORRIDOR);
            return;
        }
        panic!("no seed in 0..100 drew east in eight attempts");
    }

    /// `identify_rooms` on a single room cell next to a corridor: the cell becomes a
    /// 1x1 room with id 10, a door and the origin flag; exactly two booleans are
    /// drawn (the door corner's x then y picks), the one-cell shuffle draws none.
    #[test]
    fn identify_rooms_single_room_door_and_draws() {
        let mut from = SimpleGrid::new(3, 3, BLOCKED);
        from.set(1, 1, ROOM);
        from.set(2, 1, CORRIDOR);
        let mut rooms = SimpleGrid::new(3, 3, BLOCKED);
        let mut random = Random::legacy(11);
        let mut expected = random.clone();
        expected.next_boolean();
        expected.next_boolean();
        identify_rooms(&mut random, &from, &mut rooms);
        assert_eq!(
            rooms.get(1, 1),
            ROOM_ORIGIN_FLAG | ROOM_DOOR_FLAG | ROOM_1X1 | 0xA
        );
        assert_eq!(random, expected);
    }

    #[test]
    fn save_writes_rotation_and_mirror() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let piece = MansionPiece::new(
            "1x2_a1",
            BlockPos::new(1, 2, 3),
            Rotation::Clockwise90,
            Mirror::LeftRight,
        )
        .unwrap();
        let tag = piece_tag(&piece);
        assert_eq!(tag.string("Template"), Some("1x2_a1"));
        assert_eq!(tag.string("Rot"), Some("CLOCKWISE_90"));
        assert_eq!(tag.string("Mi"), Some("LEFT_RIGHT"));
        assert_eq!(tag.get("TPX"), Some(&Tag::Int(1)));
        assert_eq!(tag.get("O"), Some(&Tag::Int(2)));
    }
}
