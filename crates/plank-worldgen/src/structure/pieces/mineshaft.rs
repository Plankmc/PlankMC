//! Mineshafts (normal and mesa): rooms, corridors, crossings and stairs
//! (`MineshaftStructure`, `MineshaftPieces`).
//!
//! The pieces are built while the generation point is found: a dirt room at the chunk's
//! corner, then a recursive walk that grows corridors, crossings and stairs out of it, up to
//! depth 8 and 80 blocks from the room. A normal mineshaft is then moved below sea level, a
//! mesa mineshaft towards the surface. When placed, each piece first checks it is not in
//! liquid nor in a `#mineshaft_blocking` biome; corridors carry the supports, rails, cobwebs,
//! cave spider spawners and chest minecarts.
//!
//! Chest minecarts are entities: after the rail shape and the loot seed are drawn, the
//! minecart ([`chest_minecart_nbt`]) is stored in the chunk being decorated.

use plank_data::game_data::PerVersion;
use std::sync::{Arc, OnceLock};

use plank_data::physics::{self, SupportType};
use plank_data::shapes::Face;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;
use plank_world::HeightmapKind;
use serde_json::Value;

use crate::feature::blockset::{block_index, block_named};
use crate::feature::level::{FeatureLevel, UPDATE_CLIENTS};
use crate::feature::provider::with_property;
use crate::random::Random;
use crate::structure::bbox::BoundingBox;
use crate::structure::piece::{PieceExt, is_replaceable_by_structures};
use crate::structure::types::{
    GenerationContext, GenerationStub, Piece, PieceHeader, PiecesBuilder, PostProcessContext,
    data_2d, structure_error,
};
use crate::structure::{StructureError, StructureGenerator, StructureType};

/// The piece id of a room.
pub const ROOM: &str = "minecraft:msroom";
/// The piece id of a corridor.
pub const CORRIDOR: &str = "minecraft:mscorridor";
/// The piece id of a crossing.
pub const CROSSING: &str = "minecraft:mscrossing";
/// The piece id of a staircase.
pub const STAIRS: &str = "minecraft:msstairs";

/// `MAX_DEPTH`: the deepest generation depth a piece may branch from.
const MAX_DEPTH: i32 = 8;
/// `MAGIC_START_Y`: the room's floor before the mineshaft is moved.
const START_Y: i32 = 50;
/// How far (in blocks, on x and on z) a piece's foot may be from the room's corner.
const MAX_DISTANCE: i32 = 80;
/// `MAX_PILLAR_HEIGHT`.
const MAX_PILLAR_HEIGHT: i32 = 20;
/// `MAX_CHAIN_HEIGHT`.
const MAX_CHAIN_HEIGHT: i32 = 50;
/// `BuiltInLootTables.ABANDONED_MINESHAFT`.
const LOOT_TABLE: &str = "minecraft:chests/abandoned_mineshaft";

/// `MineshaftStructure.Type`: the wood a mineshaft is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MineshaftType {
    /// `normal`: oak.
    Normal,
    /// `mesa`: dark oak.
    Mesa,
}

impl MineshaftType {
    /// The codec name (`normal`, `mesa`).
    pub fn decode(name: &str) -> Option<Self> {
        match name {
            "normal" => Some(Self::Normal),
            "mesa" => Some(Self::Mesa),
            _ => None,
        }
    }

    /// The ordinal (`MST`).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Normal => 0,
            Self::Mesa => 1,
        }
    }

    fn wood(self) -> &'static Wood {
        match self {
            Self::Normal => &known().oak,
            Self::Mesa => &known().dark_oak,
        }
    }
}

/// The wood states of one mineshaft type, and their block ids.
#[derive(Debug)]
struct Wood {
    log: u16,
    planks: u16,
    fence: u16,
    log_block: u32,
    planks_block: u32,
    fence_block: u32,
}

/// The states and ids the pieces use, resolved once.
#[derive(Debug)]
struct Known {
    oak: Wood,
    dark_oak: Wood,
    cave_air: u16,
    cobweb: u16,
    rail: u16,
    wall_torch: u16,
    spawner: u16,
    iron_chain: u16,
    iron_chain_block: u32,
    lava_block: u32,
}

fn known() -> &'static Known {
    static KNOWN: PerVersion<Known> = PerVersion::new();
    KNOWN.get_or_init(|| {
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        let block = |name: &str| block_named(name).unwrap_or(u32::MAX);
        let wood = |log: &str, planks: &str, fence: &str| Wood {
            log: state(log),
            planks: state(planks),
            fence: state(fence),
            log_block: block(log),
            planks_block: block(planks),
            fence_block: block(fence),
        };
        Known {
            oak: wood(
                "minecraft:oak_log",
                "minecraft:oak_planks",
                "minecraft:oak_fence",
            ),
            dark_oak: wood(
                "minecraft:dark_oak_log",
                "minecraft:dark_oak_planks",
                "minecraft:dark_oak_fence",
            ),
            cave_air: state("minecraft:cave_air"),
            cobweb: state("minecraft:cobweb"),
            rail: state("minecraft:rail"),
            wall_torch: state("minecraft:wall_torch"),
            spawner: state("minecraft:spawner"),
            iron_chain: state("minecraft:iron_chain"),
            iron_chain_block: block("minecraft:iron_chain"),
            lava_block: block("minecraft:lava"),
        }
    })
}

/// The biomes a mineshaft may not generate in, resolved once per release so a 26.3 session
/// and a 26.4 session in one process each get their own id space.
fn blocking_biomes() -> &'static [u32] {
    static CACHE: [OnceLock<Vec<u32>>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = match plank_data::game_data::current() {
        plank_data::GameVersion::V26_3 => &CACHE[0],
        plank_data::GameVersion::V26_4 => &CACHE[1],
    };
    slot.get_or_init(|| {
        plank_data::tags::canonical_tag_ids(
            plank_data::game_data::current(),
            "minecraft:worldgen/biome",
            "minecraft:mineshaft_blocking",
        )
        .unwrap_or_default()
    })
}

/// The generator of a structure of type `kind` configured by the structure entry `config`.
pub(crate) fn generator(
    _kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    let name = config
        .get("mineshaft_type")
        .and_then(Value::as_str)
        .ok_or_else(|| structure_error("mineshaft without mineshaft_type"))?;
    let kind = MineshaftType::decode(name)
        .ok_or_else(|| structure_error(format!("unknown mineshaft_type '{name}'")))?;
    Ok(Some(Arc::new(MineshaftGenerator { kind })))
}

/// `MineshaftStructure`.
#[derive(Debug)]
struct MineshaftGenerator {
    kind: MineshaftType,
}

impl StructureGenerator for MineshaftGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        context.random.next_double();
        let chunk = context.chunk;
        let mut builder = PiecesBuilder::new();
        let dy = self.generate_pieces_and_adjust(&mut builder, context);
        let pieces = builder.pieces;
        Some(GenerationStub {
            position: BlockPos::new(chunk.x * 16 + 8, START_Y + dy, chunk.z * 16),
            generator: Box::new(move |builder, _| builder.pieces.extend(pieces)),
        })
    }
}

impl MineshaftGenerator {
    /// `generatePiecesAndAdjust`: the room and everything grown from it, then the vertical
    /// move; returns the move.
    fn generate_pieces_and_adjust(
        &self,
        builder: &mut PiecesBuilder,
        context: &mut GenerationContext<'_>,
    ) -> i32 {
        let chunk = context.chunk;
        let random = &mut context.random;
        let (west, north) = (chunk.x * 16 + 2, chunk.z * 16 + 2);
        let max_x = west + 7 + random.next_int_bounded(6);
        let max_y = 54 + random.next_int_bounded(6);
        let max_z = north + 7 + random.next_int_bounded(6);
        let room_box = BoundingBox::new(west, START_Y, north, max_x, max_y, max_z);
        let room = MineshaftPiece::new(
            ROOM,
            0,
            self.kind,
            room_box,
            None,
            Variant::Room {
                entrances: Vec::new(),
            },
        );
        let start = Start {
            min_x: west,
            min_z: north,
            kind: self.kind,
        };
        builder.add(Box::new(room.clone()));
        let entrances = room.add_children(&start, builder, random);
        if let Some(Variant::Room { entrances: slot }) = builder
            .pieces
            .first_mut()
            .and_then(|piece| piece.downcast_mut::<MineshaftPiece>())
            .map(|piece| &mut piece.variant)
        {
            *slot = entrances;
        }
        let heights = context.env.heights;
        let sea_level = heights.sea_level;
        if self.kind == MineshaftType::Mesa {
            let Some(bbox) = builder.bbox() else { return 0 };
            let center = bbox.center();
            let surface =
                context
                    .env
                    .base_height(center.x, center.z, HeightmapKind::WorldSurfaceWg);
            let target = if surface <= sea_level {
                sea_level
            } else {
                context.random.next_int_bounded(surface - sea_level + 1) + sea_level
            };
            let dy = target - center.y;
            builder.offset_vertically(dy);
            dy
        } else {
            builder.move_below_sea_level(sea_level, heights.min_y, &mut context.random, 10)
        }
    }
}

/// What every piece of one mineshaft reads from its start piece (the room).
#[derive(Debug, Clone, Copy)]
struct Start {
    min_x: i32,
    min_z: i32,
    kind: MineshaftType,
}

/// The type-specific state of a mineshaft piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Variant {
    /// `MineShaftRoom`: the boxes carved open where children leave the room.
    Room {
        /// `childEntranceBoxes` (`Entrances`).
        entrances: Vec<BoundingBox>,
    },
    /// `MineShaftCorridor`.
    Corridor {
        /// `hasRails` (`hr`).
        has_rails: bool,
        /// `spiderCorridor` (`sc`).
        spider_corridor: bool,
        /// `hasPlacedSpider` (`hps`).
        has_placed_spider: bool,
        /// `numSections` (`Num`).
        num_sections: i32,
    },
    /// `MineShaftCrossing`.
    Crossing {
        /// `direction` (`D`).
        direction: Direction,
        /// `isTwoFloored` (`tf`).
        two_floored: bool,
    },
    /// `MineShaftStairs`.
    Stairs,
}

/// A mineshaft piece (`MineShaftPiece` and its four subclasses).
#[derive(Debug, Clone)]
pub struct MineshaftPiece {
    header: PieceHeader,
    kind: MineshaftType,
    /// The type-specific state.
    pub variant: Variant,
}

impl MineshaftPiece {
    fn new(
        id: &'static str,
        gen_depth: i32,
        kind: MineshaftType,
        bbox: BoundingBox,
        orientation: Option<Direction>,
        variant: Variant,
    ) -> Self {
        let mut header = PieceHeader::new(id, gen_depth, bbox);
        header.set_orientation(orientation);
        Self {
            header,
            kind,
            variant,
        }
    }

    /// The mineshaft type (`MST`).
    pub const fn mineshaft_type(&self) -> MineshaftType {
        self.kind
    }

    /// `addChildren`; a room returns its entrance boxes, other pieces nothing.
    fn add_children(
        &self,
        start: &Start,
        builder: &mut PiecesBuilder,
        random: &mut Random,
    ) -> Vec<BoundingBox> {
        match &self.variant {
            Variant::Room { .. } => return self.room_children(start, builder, random),
            Variant::Corridor { .. } => self.corridor_children(start, builder, random),
            Variant::Crossing {
                direction,
                two_floored,
            } => self.crossing_children(start, builder, random, *direction, *two_floored),
            Variant::Stairs => self.stairs_children(start, builder, random),
        }
        Vec::new()
    }

    fn room_children(
        &self,
        start: &Start,
        builder: &mut PiecesBuilder,
        random: &mut Random,
    ) -> Vec<BoundingBox> {
        let bb = self.header.bbox;
        let depth = self.header.gen_depth;
        let height_space = (bb.y_span() - 3 - 1).max(1);
        let mut entrances = Vec::new();
        // North and south walls run along x, west and east walls along z.
        let walls = [
            (Direction::North, bb.x_span()),
            (Direction::South, bb.x_span()),
            (Direction::West, bb.z_span()),
            (Direction::East, bb.z_span()),
        ];
        for (direction, span) in walls {
            let mut pos = 0;
            while pos < span {
                pos += random.next_int_bounded(span);
                if pos + 3 > span {
                    break;
                }
                let y = bb.min_y + random.next_int_bounded(height_space) + 1;
                let (x, z) = match direction {
                    Direction::North => (bb.min_x + pos, bb.min_z - 1),
                    Direction::South => (bb.min_x + pos, bb.max_z + 1),
                    Direction::West => (bb.min_x - 1, bb.min_z + pos),
                    _ => (bb.max_x + 1, bb.min_z + pos),
                };
                let child =
                    generate_and_add_piece(start, builder, random, (x, y, z), direction, depth);
                if let Some(c) = child {
                    entrances.push(match direction {
                        Direction::North => BoundingBox::new(
                            c.min_x,
                            c.min_y,
                            bb.min_z,
                            c.max_x,
                            c.max_y,
                            bb.min_z + 1,
                        ),
                        Direction::South => BoundingBox::new(
                            c.min_x,
                            c.min_y,
                            bb.max_z - 1,
                            c.max_x,
                            c.max_y,
                            bb.max_z,
                        ),
                        Direction::West => BoundingBox::new(
                            bb.min_x,
                            c.min_y,
                            c.min_z,
                            bb.min_x + 1,
                            c.max_y,
                            c.max_z,
                        ),
                        _ => BoundingBox::new(
                            bb.max_x - 1,
                            c.min_y,
                            c.min_z,
                            bb.max_x,
                            c.max_y,
                            c.max_z,
                        ),
                    });
                }
                pos += 4;
            }
        }
        entrances
    }

    fn corridor_children(&self, start: &Start, builder: &mut PiecesBuilder, random: &mut Random) {
        let bb = self.header.bbox;
        let depth = self.header.gen_depth;
        let end_selection = random.next_int_bounded(4);
        let orientation = self.header.orientation().unwrap_or(Direction::North);
        // The end of the corridor: straight on (0 and 1) or turning to either side.
        let (foot, direction) = match orientation {
            Direction::South => match end_selection {
                0 | 1 => ((bb.min_x, bb.max_z + 1), orientation),
                2 => ((bb.min_x - 1, bb.max_z - 3), Direction::West),
                _ => ((bb.max_x + 1, bb.max_z - 3), Direction::East),
            },
            Direction::West => match end_selection {
                0 | 1 => ((bb.min_x - 1, bb.min_z), orientation),
                2 => ((bb.min_x, bb.min_z - 1), Direction::North),
                _ => ((bb.min_x, bb.max_z + 1), Direction::South),
            },
            Direction::East => match end_selection {
                0 | 1 => ((bb.max_x + 1, bb.min_z), orientation),
                2 => ((bb.max_x - 3, bb.min_z - 1), Direction::North),
                _ => ((bb.max_x - 3, bb.max_z + 1), Direction::South),
            },
            _ => match end_selection {
                0 | 1 => ((bb.min_x, bb.min_z - 1), orientation),
                2 => ((bb.min_x - 1, bb.min_z), Direction::West),
                _ => ((bb.max_x + 1, bb.min_z), Direction::East),
            },
        };
        let y = bb.min_y - 1 + random.next_int_bounded(3);
        generate_and_add_piece(
            start,
            builder,
            random,
            (foot.0, y, foot.1),
            direction,
            depth,
        );
        if depth >= MAX_DEPTH {
            return;
        }
        if matches!(orientation, Direction::North | Direction::South) {
            let mut z = bb.min_z + 3;
            while z + 3 <= bb.max_z {
                match random.next_int_bounded(5) {
                    0 => {
                        let foot = (bb.min_x - 1, bb.min_y, z);
                        generate_and_add_piece(
                            start,
                            builder,
                            random,
                            foot,
                            Direction::West,
                            depth + 1,
                        );
                    }
                    1 => {
                        let foot = (bb.max_x + 1, bb.min_y, z);
                        generate_and_add_piece(
                            start,
                            builder,
                            random,
                            foot,
                            Direction::East,
                            depth + 1,
                        );
                    }
                    _ => {}
                }
                z += 5;
            }
        } else {
            let mut x = bb.min_x + 3;
            while x + 3 <= bb.max_x {
                match random.next_int_bounded(5) {
                    0 => {
                        let foot = (x, bb.min_y, bb.min_z - 1);
                        generate_and_add_piece(
                            start,
                            builder,
                            random,
                            foot,
                            Direction::North,
                            depth + 1,
                        );
                    }
                    1 => {
                        let foot = (x, bb.min_y, bb.max_z + 1);
                        generate_and_add_piece(
                            start,
                            builder,
                            random,
                            foot,
                            Direction::South,
                            depth + 1,
                        );
                    }
                    _ => {}
                }
                x += 5;
            }
        }
    }

    fn crossing_children(
        &self,
        start: &Start,
        builder: &mut PiecesBuilder,
        random: &mut Random,
        direction: Direction,
        two_floored: bool,
    ) {
        let bb = self.header.bbox;
        let depth = self.header.gen_depth;
        let north = ((bb.min_x + 1, bb.min_y, bb.min_z - 1), Direction::North);
        let south = ((bb.min_x + 1, bb.min_y, bb.max_z + 1), Direction::South);
        let west = ((bb.min_x - 1, bb.min_y, bb.min_z + 1), Direction::West);
        let east = ((bb.max_x + 1, bb.min_y, bb.min_z + 1), Direction::East);
        // Every side except the one the crossing was entered from.
        let exits = match direction {
            Direction::South => [south, west, east],
            Direction::West => [north, south, west],
            Direction::East => [north, south, east],
            _ => [north, west, east],
        };
        for (foot, side) in exits {
            generate_and_add_piece(start, builder, random, foot, side, depth);
        }
        if two_floored {
            let y = bb.min_y + 3 + 1;
            let upper = [
                ((bb.min_x + 1, y, bb.min_z - 1), Direction::North),
                ((bb.min_x - 1, y, bb.min_z + 1), Direction::West),
                ((bb.max_x + 1, y, bb.min_z + 1), Direction::East),
                ((bb.min_x + 1, y, bb.max_z + 1), Direction::South),
            ];
            for (foot, side) in upper {
                if random.next_boolean() {
                    generate_and_add_piece(start, builder, random, foot, side, depth);
                }
            }
        }
    }

    fn stairs_children(&self, start: &Start, builder: &mut PiecesBuilder, random: &mut Random) {
        let bb = self.header.bbox;
        let depth = self.header.gen_depth;
        let Some(orientation) = self.header.orientation() else {
            return;
        };
        let foot = match orientation {
            Direction::South => (bb.min_x, bb.min_y, bb.max_z + 1),
            Direction::West => (bb.min_x - 1, bb.min_y, bb.min_z),
            Direction::East => (bb.max_x + 1, bb.min_y, bb.min_z),
            _ => (bb.min_x, bb.min_y, bb.min_z - 1),
        };
        generate_and_add_piece(start, builder, random, foot, orientation, depth);
    }
}

/// `generateAndAddPiece`: a random piece at depth `depth + 1` whose foot is `foot`, added
/// with its children; returns its box. Nothing past depth 8 or more than 80 blocks (on x or
/// z) from the room's corner.
fn generate_and_add_piece(
    start: &Start,
    builder: &mut PiecesBuilder,
    random: &mut Random,
    foot: (i32, i32, i32),
    direction: Direction,
    depth: i32,
) -> Option<BoundingBox> {
    if depth > MAX_DEPTH
        || (foot.0 - start.min_x).abs() > MAX_DISTANCE
        || (foot.2 - start.min_z).abs() > MAX_DISTANCE
    {
        return None;
    }
    let piece = create_random_shaft_piece(builder, random, foot, direction, depth + 1, start.kind)?;
    let bbox = piece.header.bbox;
    builder.add(Box::new(piece.clone()));
    piece.add_children(start, builder, random);
    Some(bbox)
}

/// `createRandomShaftPiece`: a crossing (20%), stairs (10%) or a corridor (70%) that fits
/// without touching an existing piece.
fn create_random_shaft_piece(
    builder: &PiecesBuilder,
    random: &mut Random,
    foot: (i32, i32, i32),
    direction: Direction,
    gen_depth: i32,
    kind: MineshaftType,
) -> Option<MineshaftPiece> {
    let selection = random.next_int_bounded(100);
    if selection >= 80 {
        let bbox = find_crossing(builder, random, foot, direction)?;
        Some(MineshaftPiece::new(
            CROSSING,
            gen_depth,
            kind,
            bbox,
            None,
            Variant::Crossing {
                direction,
                two_floored: bbox.y_span() > 3,
            },
        ))
    } else if selection >= 70 {
        let bbox = find_stairs(builder, foot, direction)?;
        Some(MineshaftPiece::new(
            STAIRS,
            gen_depth,
            kind,
            bbox,
            Some(direction),
            Variant::Stairs,
        ))
    } else {
        let bbox = find_corridor_size(builder, random, foot, direction)?;
        let has_rails = random.next_int_bounded(3) == 0;
        let spider_corridor = !has_rails && random.next_int_bounded(23) == 0;
        let num_sections = if matches!(direction, Direction::North | Direction::South) {
            bbox.z_span() / 5
        } else {
            bbox.x_span() / 5
        };
        Some(MineshaftPiece::new(
            CORRIDOR,
            gen_depth,
            kind,
            bbox,
            Some(direction),
            Variant::Corridor {
                has_rails,
                spider_corridor,
                has_placed_spider: false,
                num_sections,
            },
        ))
    }
}

/// A box given relative to the foot, moved to it.
const fn at_foot(
    (x0, y0, z0, x1, y1, z1): (i32, i32, i32, i32, i32, i32),
    (x, y, z): (i32, i32, i32),
) -> BoundingBox {
    BoundingBox::new(x0 + x, y0 + y, z0 + z, x1 + x, y1 + y, z1 + z)
}

/// `findCorridorSize`: the longest corridor of 2 to 4 sections (drawn, then shortened until
/// it fits) that touches no piece.
fn find_corridor_size(
    builder: &PiecesBuilder,
    random: &mut Random,
    foot: (i32, i32, i32),
    direction: Direction,
) -> Option<BoundingBox> {
    let mut sections = random.next_int_bounded(3) + 2;
    while sections > 0 {
        let length = sections * 5;
        let relative = match direction {
            Direction::South => (0, 0, 0, 2, 2, length - 1),
            Direction::West => (-(length - 1), 0, 0, 0, 2, 2),
            Direction::East => (0, 0, 0, length - 1, 2, 2),
            _ => (0, 0, -(length - 1), 2, 2, 0),
        };
        let bbox = at_foot(relative, foot);
        if builder.find_collision(&bbox).is_none() {
            return Some(bbox);
        }
        sections -= 1;
    }
    None
}

/// `findCrossing`: a 5×5 crossing, two floored one time in four.
fn find_crossing(
    builder: &PiecesBuilder,
    random: &mut Random,
    foot: (i32, i32, i32),
    direction: Direction,
) -> Option<BoundingBox> {
    let y1 = if random.next_int_bounded(4) == 0 {
        6
    } else {
        2
    };
    let relative = match direction {
        Direction::South => (-1, 0, 0, 3, y1, 4),
        Direction::West => (-4, 0, -1, 0, y1, 3),
        Direction::East => (0, 0, -1, 4, y1, 3),
        _ => (-1, 0, -4, 3, y1, 0),
    };
    let bbox = at_foot(relative, foot);
    builder.find_collision(&bbox).is_none().then_some(bbox)
}

/// `findStairs`: a staircase going five blocks down over nine.
fn find_stairs(
    builder: &PiecesBuilder,
    foot: (i32, i32, i32),
    direction: Direction,
) -> Option<BoundingBox> {
    let relative = match direction {
        Direction::South => (0, -5, 0, 2, 2, 8),
        Direction::West => (-8, -5, 0, 0, 2, 2),
        Direction::East => (0, -5, 0, 8, 2, 2),
        _ => (0, -5, -8, 2, 2, 0),
    };
    let bbox = at_foot(relative, foot);
    builder.find_collision(&bbox).is_none().then_some(bbox)
}

/// The NBT of the chest minecart a corridor places (`MinecartChest` at the block centre with
/// its loot table), as vanilla saves it.
pub fn chest_minecart_nbt(pos: BlockPos, loot_table: &str, seed: i64) -> Compound {
    crate::structure::spawn::chest_minecart(pos, loot_table, seed)
}

// ---------------------------------------------------------------------------------------------
// Placement

impl Piece for MineshaftPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let level = &mut *context.level;
        let random = &mut *context.random;
        let chunk_box = context.chunk_box;
        if self.is_in_invalid_location(level, &chunk_box) {
            return;
        }
        match self.variant {
            Variant::Room { .. } => self.place_room(level, &chunk_box),
            Variant::Corridor { .. } => self.place_corridor(level, random, &chunk_box),
            Variant::Crossing { two_floored, .. } => {
                self.place_crossing(level, &chunk_box, two_floored);
            }
            Variant::Stairs => self.place_stairs(level, &chunk_box),
        }
    }

    fn save(&self, tag: &mut Compound) {
        tag.insert("MST", self.kind.ordinal());
        match &self.variant {
            Variant::Room { entrances } => {
                let boxes = entrances
                    .iter()
                    .map(|bbox| Tag::IntArray(bbox.to_array().to_vec()))
                    .collect();
                tag.insert("Entrances", Tag::List(boxes));
            }
            Variant::Corridor {
                has_rails,
                spider_corridor,
                has_placed_spider,
                num_sections,
            } => {
                tag.insert("hr", Tag::Byte(i8::from(*has_rails)));
                tag.insert("sc", Tag::Byte(i8::from(*spider_corridor)));
                tag.insert("hps", Tag::Byte(i8::from(*has_placed_spider)));
                tag.insert("Num", *num_sections);
            }
            Variant::Crossing {
                direction,
                two_floored,
            } => {
                tag.insert("tf", Tag::Byte(i8::from(*two_floored)));
                #[allow(clippy::cast_possible_truncation)] // a 2D data value is 0 to 3
                tag.insert("D", Tag::Byte(data_2d(*direction) as i8));
            }
            Variant::Stairs => {}
        }
    }

    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.header.bbox.move_by(dx, dy, dz);
        if let Variant::Room { entrances } = &mut self.variant {
            for bbox in entrances {
                bbox.move_by(dx, dy, dz);
            }
        }
    }

    fn can_be_replaced(
        &self,
        level: &FeatureLevel<'_>,
        x: i32,
        y: i32,
        z: i32,
        chunk_box: &BoundingBox,
    ) -> bool {
        let block = block_index(self.get_block(level, x, y, z, chunk_box));
        let wood = self.kind.wood();
        block != wood.planks_block
            && block != wood.log_block
            && block != wood.fence_block
            && block != known().iron_chain_block
    }
}

impl MineshaftPiece {
    /// `isInInvalidLocation`: the piece's box grown by one (clipped to the chunk) is centred
    /// in a `#mineshaft_blocking` biome or has a liquid on one of its faces.
    fn is_in_invalid_location(&self, level: &FeatureLevel<'_>, chunk_box: &BoundingBox) -> bool {
        let bb = self.header.bbox;
        let x0 = (bb.min_x - 1).max(chunk_box.min_x);
        let y0 = (bb.min_y - 1).max(chunk_box.min_y);
        let z0 = (bb.min_z - 1).max(chunk_box.min_z);
        let x1 = (bb.max_x + 1).min(chunk_box.max_x);
        let y1 = (bb.max_y + 1).min(chunk_box.max_y);
        let z1 = (bb.max_z + 1).min(chunk_box.max_z);
        #[allow(
            clippy::manual_midpoint,
            reason = "vanilla's division truncates towards zero"
        )]
        let center = BlockPos::new((x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2);
        if blocking_biomes().contains(&level.biome(center)) {
            return true;
        }
        let liquid = |x: i32, y: i32, z: i32| is_liquid(level.block(BlockPos::new(x, y, z)));
        for x in x0..=x1 {
            for z in z0..=z1 {
                if liquid(x, y0, z) || liquid(x, y1, z) {
                    return true;
                }
            }
        }
        for x in x0..=x1 {
            for y in y0..=y1 {
                if liquid(x, y, z0) || liquid(x, y, z1) {
                    return true;
                }
            }
        }
        for z in z0..=z1 {
            for y in y0..=y1 {
                if liquid(x0, y, z) || liquid(x1, y, z) {
                    return true;
                }
            }
        }
        false
    }

    /// `isSupportingBox`: every block of the row above the local `y1` at `z` is solid.
    fn is_supporting_box(
        &self,
        level: &FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        x0: i32,
        x1: i32,
        y1: i32,
        z: i32,
    ) -> bool {
        (x0..=x1).all(|x| !is_air(self.get_block(level, x, y1 + 1, z, chunk_box)))
    }

    /// `setPlanksBlock`: a floor plank where the local position is interior and the block
    /// there has no sturdy top.
    fn set_planks_block(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        planks: u16,
        (x, y, z): (i32, i32, i32),
    ) {
        if !self.is_interior(level, x, y, z, chunk_box) {
            return;
        }
        let pos = self.header.world_pos(x, y, z);
        if !sturdy(level.block(pos), Face::Up, SupportType::Full) {
            level.set_block(pos, planks, UPDATE_CLIENTS);
        }
    }

    fn place_room(&self, level: &mut FeatureLevel<'_>, chunk_box: &BoundingBox) {
        let air = known().cave_air;
        let bb = self.header.bbox;
        self.generate_box(
            level,
            chunk_box,
            (bb.min_x, bb.min_y + 1, bb.min_z),
            (bb.max_x, (bb.min_y + 3).min(bb.max_y), bb.max_z),
            air,
            air,
            false,
        );
        if let Variant::Room { entrances } = &self.variant {
            for entrance in entrances {
                self.generate_box(
                    level,
                    chunk_box,
                    (entrance.min_x, entrance.max_y - 2, entrance.min_z),
                    (entrance.max_x, entrance.max_y, entrance.max_z),
                    air,
                    air,
                    false,
                );
            }
        }
        self.generate_upper_half_sphere(
            level,
            chunk_box,
            (bb.min_x, bb.min_y + 4, bb.min_z),
            (bb.max_x, bb.max_y, bb.max_z),
            air,
            false,
        );
    }

    fn place_crossing(&self, level: &mut FeatureLevel<'_>, chunk_box: &BoundingBox, two: bool) {
        let air = known().cave_air;
        let planks = self.kind.wood().planks;
        let bb = self.header.bbox;
        let carve = |level: &mut FeatureLevel<'_>, from: (i32, i32, i32), to: (i32, i32, i32)| {
            self.generate_box(level, chunk_box, from, to, air, air, false);
        };
        if two {
            let top = bb.min_y + 3 - 1;
            carve(
                level,
                (bb.min_x + 1, bb.min_y, bb.min_z),
                (bb.max_x - 1, top, bb.max_z),
            );
            carve(
                level,
                (bb.min_x, bb.min_y, bb.min_z + 1),
                (bb.max_x, top, bb.max_z - 1),
            );
            carve(
                level,
                (bb.min_x + 1, bb.max_y - 2, bb.min_z),
                (bb.max_x - 1, bb.max_y, bb.max_z),
            );
            carve(
                level,
                (bb.min_x, bb.max_y - 2, bb.min_z + 1),
                (bb.max_x, bb.max_y, bb.max_z - 1),
            );
            carve(
                level,
                (bb.min_x + 1, bb.min_y + 3, bb.min_z + 1),
                (bb.max_x - 1, bb.min_y + 3, bb.max_z - 1),
            );
        } else {
            carve(
                level,
                (bb.min_x + 1, bb.min_y, bb.min_z),
                (bb.max_x - 1, bb.max_y, bb.max_z),
            );
            carve(
                level,
                (bb.min_x, bb.min_y, bb.min_z + 1),
                (bb.max_x, bb.max_y, bb.max_z - 1),
            );
        }
        for (x, z) in [
            (bb.min_x + 1, bb.min_z + 1),
            (bb.min_x + 1, bb.max_z - 1),
            (bb.max_x - 1, bb.min_z + 1),
            (bb.max_x - 1, bb.max_z - 1),
        ] {
            // `placeSupportPillar`: a plank column where the block above the top is not air.
            if !is_air(self.get_block(level, x, bb.max_y + 1, z, chunk_box)) {
                self.generate_box(
                    level,
                    chunk_box,
                    (x, bb.min_y, z),
                    (x, bb.max_y, z),
                    planks,
                    air,
                    false,
                );
            }
        }
        let y = bb.min_y - 1;
        for x in bb.min_x..=bb.max_x {
            for z in bb.min_z..=bb.max_z {
                self.set_planks_block(level, chunk_box, planks, (x, y, z));
            }
        }
    }

    fn place_stairs(&self, level: &mut FeatureLevel<'_>, chunk_box: &BoundingBox) {
        let air = known().cave_air;
        self.generate_box(level, chunk_box, (0, 5, 0), (2, 7, 1), air, air, false);
        self.generate_box(level, chunk_box, (0, 0, 7), (2, 2, 8), air, air, false);
        for i in 0..5 {
            let bottom = 5 - i - i32::from(i < 4);
            self.generate_box(
                level,
                chunk_box,
                (0, bottom, 2 + i),
                (2, 7 - i, 2 + i),
                air,
                air,
                false,
            );
        }
    }

    fn place_corridor(
        &mut self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        chunk_box: &BoundingBox,
    ) {
        let Variant::Corridor {
            has_rails,
            spider_corridor,
            num_sections,
            ..
        } = self.variant
        else {
            return;
        };
        let known = known();
        let air = known.cave_air;
        let wood = self.kind.wood();
        let length = num_sections * 5 - 1;
        self.generate_box(level, chunk_box, (0, 0, 0), (2, 1, length), air, air, false);
        self.generate_maybe_box(
            level,
            chunk_box,
            random,
            0.8,
            (0, 2, 0),
            (2, 2, length),
            air,
            air,
            false,
            false,
        );
        if spider_corridor {
            self.generate_maybe_box(
                level,
                chunk_box,
                random,
                0.6,
                (0, 0, 0),
                (2, 1, length),
                known.cobweb,
                air,
                false,
                true,
            );
        }
        for section in 0..num_sections {
            let z = 2 + section * 5;
            self.place_support(level, chunk_box, random, z);
            for (probability, x, dz) in [
                (0.1, 0, -1),
                (0.1, 2, -1),
                (0.1, 0, 1),
                (0.1, 2, 1),
                (0.05, 0, -2),
                (0.05, 2, -2),
                (0.05, 0, 2),
                (0.05, 2, 2),
            ] {
                self.maybe_place_cobweb(level, chunk_box, random, probability, (x, 2, z + dz));
            }
            if random.next_int_bounded(100) == 0 {
                self.create_minecart_chest(level, chunk_box, random, (2, 0, z - 1));
            }
            if random.next_int_bounded(100) == 0 {
                self.create_minecart_chest(level, chunk_box, random, (0, 0, z + 1));
            }
            if spider_corridor && !self.has_placed_spider() {
                let spawner_z = z - 1 + random.next_int_bounded(3);
                let pos = self.header.world_pos(1, 0, spawner_z);
                if chunk_box.is_inside(pos) && self.is_interior(level, 1, 0, spawner_z, chunk_box) {
                    if let Variant::Corridor {
                        has_placed_spider, ..
                    } = &mut self.variant
                    {
                        *has_placed_spider = true;
                    }
                    level.set_block(pos, known.spawner, UPDATE_CLIENTS);
                    set_spawner_mob(level, pos, "minecraft:cave_spider");
                }
            }
        }
        for x in 0..=2 {
            for z in 0..=length {
                self.set_planks_block(level, chunk_box, wood.planks, (x, -1, z));
            }
        }
        self.place_double_lower_or_upper_support(level, chunk_box, 0, -1, 2);
        if num_sections > 1 {
            self.place_double_lower_or_upper_support(level, chunk_box, 0, -1, length - 2);
        }
        if has_rails {
            let rail = with_property(known.rail, "shape", "north_south");
            for z in 0..=length {
                let floor = self.get_block(level, 1, -1, z, chunk_box);
                if !is_air(floor) && is_solid_render(floor) {
                    let probability = if self.is_interior(level, 1, 0, z, chunk_box) {
                        0.7
                    } else {
                        0.9
                    };
                    self.maybe_generate_block(level, chunk_box, random, probability, 1, 0, z, rail);
                }
            }
        }
    }

    const fn has_placed_spider(&self) -> bool {
        matches!(
            self.variant,
            Variant::Corridor {
                has_placed_spider: true,
                ..
            }
        )
    }

    /// The corridor's `createChest`: a rail with a chest minecart on it, where the local
    /// position is air above a non-air block.
    fn create_minecart_chest(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        (x, y, z): (i32, i32, i32),
    ) -> bool {
        let pos = self.header.world_pos(x, y, z);
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        if !chunk_box.is_inside(pos) || !is_air(level.block(pos)) || is_air(level.block(below)) {
            return false;
        }
        let shape = if random.next_boolean() {
            "north_south"
        } else {
            "east_west"
        };
        self.place_block(
            level,
            with_property(known().rail, "shape", shape),
            x,
            y,
            z,
            chunk_box,
        );
        level.add_entity(chest_minecart_nbt(pos, LOOT_TABLE, random.next_long()));
        true
    }

    /// `placeSupport`: two fences under a plank beam (or two lone planks one time in four)
    /// where the ceiling above is solid, with rare torches on the beam.
    fn place_support(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        z: i32,
    ) {
        let (x0, y0, x1, y1) = (0, 0, 2, 2);
        if !self.is_supporting_box(level, chunk_box, x0, x1, y1, z) {
            return;
        }
        let known = known();
        let air = known.cave_air;
        let wood = self.kind.wood();
        let west_fence = with_property(wood.fence, "west", "true");
        let east_fence = with_property(wood.fence, "east", "true");
        self.generate_box(
            level,
            chunk_box,
            (x0, y0, z),
            (x0, y1 - 1, z),
            west_fence,
            air,
            false,
        );
        self.generate_box(
            level,
            chunk_box,
            (x1, y0, z),
            (x1, y1 - 1, z),
            east_fence,
            air,
            false,
        );
        if random.next_int_bounded(4) == 0 {
            self.generate_box(
                level,
                chunk_box,
                (x0, y1, z),
                (x0, y1, z),
                wood.planks,
                air,
                false,
            );
            self.generate_box(
                level,
                chunk_box,
                (x1, y1, z),
                (x1, y1, z),
                wood.planks,
                air,
                false,
            );
        } else {
            self.generate_box(
                level,
                chunk_box,
                (x0, y1, z),
                (x1, y1, z),
                wood.planks,
                air,
                false,
            );
            let south = with_property(known.wall_torch, "facing", "south");
            let north = with_property(known.wall_torch, "facing", "north");
            self.maybe_generate_block(level, chunk_box, random, 0.05, x0 + 1, y1, z - 1, south);
            self.maybe_generate_block(level, chunk_box, random, 0.05, x0 + 1, y1, z + 1, north);
        }
    }

    /// `maybePlaceCobWeb`: a cobweb at an interior position with at least two sturdy
    /// neighbours.
    fn maybe_place_cobweb(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        random: &mut Random,
        probability: f32,
        (x, y, z): (i32, i32, i32),
    ) {
        if self.is_interior(level, x, y, z, chunk_box)
            && random.next_float() < probability
            && self.has_sturdy_neighbours(level, chunk_box, (x, y, z), 2)
        {
            self.place_block(level, known().cobweb, x, y, z, chunk_box);
        }
    }

    /// `hasSturdyNeighbours`: at least `count` neighbours (inside the chunk, in direction
    /// order) have a sturdy face towards the position.
    fn has_sturdy_neighbours(
        &self,
        level: &FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        (x, y, z): (i32, i32, i32),
        count: usize,
    ) -> bool {
        let pos = self.header.world_pos(x, y, z);
        let mut sturdy_neighbours = 0;
        for ((dx, dy, dz), opposite) in NEIGHBOURS {
            let neighbour = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
            if chunk_box.is_inside(neighbour)
                && sturdy(level.block(neighbour), opposite, SupportType::Full)
            {
                sturdy_neighbours += 1;
                if sturdy_neighbours >= count {
                    return true;
                }
            }
        }
        false
    }

    /// `placeDoubleLowerOrUpperSupport`: a log pillar down (or a chain up) under each side of
    /// the corridor floor that is a plank.
    fn place_double_lower_or_upper_support(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk_box: &BoundingBox,
        x: i32,
        y: i32,
        z: i32,
    ) {
        let wood = self.kind.wood();
        if block_index(self.get_block(level, x, y, z, chunk_box)) == wood.planks_block {
            self.fill_pillar_down_or_chain_up(level, wood.log, (x, y, z), chunk_box);
        }
        if block_index(self.get_block(level, x + 2, y, z, chunk_box)) == wood.planks_block {
            self.fill_pillar_down_or_chain_up(level, wood.log, (x + 2, y, z), chunk_box);
        }
    }

    /// `fillPillarDownOrChainUp`: searches down (up to 20 blocks, through replaceable blocks
    /// other than lava) for a sturdy top to stand a pillar on, and up (up to 50 blocks) for a
    /// ceiling to hang a fence and chain from, alternating; the first hit wins.
    fn fill_pillar_down_or_chain_up(
        &self,
        level: &mut FeatureLevel<'_>,
        pillar: u16,
        (x, y, z): (i32, i32, i32),
        chunk_box: &BoundingBox,
    ) {
        let pos = self.header.world_pos(x, y, z);
        if !chunk_box.is_inside(pos) {
            return;
        }
        let known = known();
        let world_y = pos.y;
        let at = |y: i32| BlockPos::new(pos.x, y, pos.z);
        let mut distance = 1;
        let mut check_below = true;
        let mut check_above = true;
        while check_below || check_above {
            if check_below {
                let below_y = world_y - distance;
                let below = level.block(at(below_y));
                let empty_below =
                    is_replaceable_by_structures(below) && block_index(below) != known.lava_block;
                if !empty_below && sturdy(below, Face::Up, SupportType::Full) {
                    for pillar_y in below_y + 1..world_y {
                        level.set_block(at(pillar_y), pillar, UPDATE_CLIENTS);
                    }
                    return;
                }
                check_below =
                    distance <= MAX_PILLAR_HEIGHT && empty_below && below_y > level.min_y() + 1;
            }
            if check_above {
                let above_y = world_y + distance;
                let above = level.block(at(above_y));
                let empty_above = is_replaceable_by_structures(above);
                if !empty_above && can_hang_chain_below(above) {
                    level.set_block(at(world_y + 1), self.kind.wood().fence, UPDATE_CLIENTS);
                    for chain_y in world_y + 2..above_y {
                        level.set_block(at(chain_y), known.iron_chain, UPDATE_CLIENTS);
                    }
                    return;
                }
                // `getMaxY()` is the highest buildable y.
                check_above =
                    distance <= MAX_CHAIN_HEIGHT && empty_above && above_y < level.max_y() - 1;
            }
            distance += 1;
        }
    }
}

/// The offsets of the six neighbours in `Direction.values()` order, with the face each
/// neighbour turns towards the position.
const NEIGHBOURS: [((i32, i32, i32), Face); 6] = [
    ((0, -1, 0), Face::Up),
    ((0, 1, 0), Face::Down),
    ((0, 0, -1), Face::South),
    ((0, 0, 1), Face::North),
    ((-1, 0, 0), Face::East),
    ((1, 0, 0), Face::West),
];

/// `isFaceSturdy(face, support)`; unknown states are not sturdy.
fn sturdy(state: u16, face: Face, support: SupportType) -> bool {
    physics::state(state).is_some_and(|facts| facts.is_face_sturdy(face, support))
}

/// `canHangChainBelow`: the bottom face holds a block in its centre and the block does not
/// fall (`FallingBlock`; brushable blocks are not falling blocks).
fn can_hang_chain_below(state: u16) -> bool {
    use plank_game::blocks::reactor::{FallingKind, Reactor, reactor};
    let falling =
        matches!(reactor(state), Reactor::Falling(kind) if kind != FallingKind::Brushable);
    sturdy(state, Face::Down, SupportType::Center) && !falling
}

/// `BlockState.liquid()`.
fn is_liquid(state: u16) -> bool {
    physics::block_of_state(state).is_some_and(|facts| facts.liquid)
}

fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

/// `isSolidRender`: the occlusion shape is the full cube.
fn is_solid_render(state: u16) -> bool {
    physics::state(state).is_some_and(|facts| {
        plank_game::blocks::support::is_shape_full_block(facts.occlusion_shape())
    })
}

/// `SpawnerBlockEntity.setEntityId(type, random)` on a fresh spawner: its saved fields with
/// `SpawnData` set to `mob`. A fresh spawner has no spawn potentials, so no random is drawn.
fn set_spawner_mob(level: &mut FeatureLevel<'_>, pos: BlockPos, mob: &str) {
    let Some(entity) = level.block_entity_mut(pos) else {
        return;
    };
    if plank_game::blocks::families::block_entity::kind_name(entity.kind) != "minecraft:mob_spawner"
    {
        return;
    }
    let nbt = &mut entity.nbt;
    nbt.insert("Delay", Tag::Short(20));
    nbt.insert("MinSpawnDelay", Tag::Short(200));
    nbt.insert("MaxSpawnDelay", Tag::Short(800));
    nbt.insert("SpawnCount", Tag::Short(4));
    nbt.insert("MaxNearbyEntities", Tag::Short(6));
    nbt.insert("RequiredPlayerRange", Tag::Short(16));
    nbt.insert("SpawnRange", Tag::Short(4));
    let entity_tag = Compound::new().with("id", mob);
    nbt.insert(
        "SpawnData",
        Tag::Compound(Compound::new().with("entity", Tag::Compound(entity_tag))),
    );
    nbt.insert("SpawnPotentials", Tag::List(Vec::new()));
}

#[cfg(test)]
#[allow(clippy::print_stderr, reason = "mismatch reports")]
mod tests {
    use super::*;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::nbt::{fnv1a_64, piece_tag, start_tag};
    use plank_types::ChunkPos;
    use std::fmt::Write as _;

    /// The oracle's canonical text (`StructureGolden.canon`): sorted bare keys, typed
    /// numbers, floats and doubles as their raw bits in hex. `nbt::canonical_snbt` quotes
    /// keys, so its hashes differ from the oracle's.
    fn oracle_canon(tag: &Tag) -> String {
        let mut out = String::new();
        write_canon(&mut out, tag);
        out
    }

    fn write_canon(out: &mut String, tag: &Tag) {
        let join = |out: &mut String, kind: &str, values: Vec<String>| {
            let _ = write!(out, "[{kind};{}]", values.join(","));
        };
        match tag {
            Tag::Byte(v) => drop(write!(out, "{v}b")),
            Tag::Short(v) => drop(write!(out, "{v}s")),
            Tag::Int(v) => drop(write!(out, "{v}")),
            Tag::Long(v) => drop(write!(out, "{v}L")),
            Tag::Float(v) => drop(write!(out, "{:08x}f", v.to_bits())),
            Tag::Double(v) => drop(write!(out, "{:016x}d", v.to_bits())),
            Tag::ByteArray(values) => {
                join(out, "B", values.iter().map(ToString::to_string).collect());
            }
            Tag::IntArray(values) => {
                join(out, "I", values.iter().map(ToString::to_string).collect());
            }
            Tag::LongArray(values) => {
                join(out, "L", values.iter().map(ToString::to_string).collect());
            }
            Tag::String(text) => {
                out.push('"');
                for c in text.chars() {
                    if c == '"' || c == '\\' {
                        out.push('\\');
                    }
                    out.push(c);
                }
                out.push('"');
            }
            Tag::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_canon(out, item);
                }
                out.push(']');
            }
            Tag::Compound(compound) => {
                let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
                entries.sort_by(|a, b| a.0.cmp(b.0));
                out.push('{');
                for (i, (key, value)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(key);
                    out.push(':');
                    write_canon(out, value);
                }
                out.push('}');
            }
        }
    }

    /// Rebuilds `ST` lines of the oracle's `starts` mode (structure, start chunk, piece
    /// count, box and the hash of the start's canonical SNBT) and returns the mismatches as
    /// (expected, actual, piece SNBT lines).
    fn mismatches(seed: i64, lines: &str) -> Vec<(String, String, Vec<String>)> {
        let generator = OverworldGenerator::new(seed).unwrap();
        let env = generator.structure_env();
        let mut out = Vec::new();
        for line in lines.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let structure = env.registry.structure(fields[1]).unwrap();
            let chunk = ChunkPos::new(fields[2].parse().unwrap(), fields[3].parse().unwrap());
            let start = structure.generate(&env, chunk, 0);
            let actual = start.bbox().map_or_else(
                || "invalid".to_owned(),
                |bbox| {
                    let [x0, y0, z0, x1, y1, z1] = bbox.to_array();
                    let text = oracle_canon(&Tag::Compound(start_tag(&start)));
                    let hash = fnv1a_64(text.as_bytes()).cast_signed();
                    format!(
                        "ST {} {} {} {} {x0} {y0} {z0} {x1} {y1} {z1} {hash}",
                        fields[1],
                        chunk.x,
                        chunk.z,
                        start.pieces.len()
                    )
                },
            );
            if actual != line {
                let pieces = start
                    .pieces
                    .iter()
                    .map(|piece| oracle_canon(&Tag::Compound(piece_tag(piece.as_ref()))))
                    .collect();
                out.push((line.to_owned(), actual, pieces));
            }
        }
        out
    }

    fn check_starts(seed: i64, lines: &str) {
        let bad = mismatches(seed, lines);
        if let Some((_, _, pieces)) = bad.first() {
            for piece in pieces {
                eprintln!("{piece}");
            }
        }
        let summary: Vec<(String, String)> = bad.into_iter().map(|(e, a, _)| (e, a)).collect();
        assert!(summary.is_empty(), "{summary:#?}");
    }

    #[test]
    fn starts_match_the_oracle_seed_0() {
        plank_mojang::testing::install_templates().expect("official server jar");
        check_starts(
            0,
            "ST minecraft:mineshaft -61 -127 168 -1037 -4 -2120 -897 23 -1961 -117230857980392632
             ST minecraft:mineshaft -14 -127 53 -302 -40 -2069 -188 -20 -1968 -8746230668334246078
             ST minecraft:mineshaft 32 -121 144 439 12 -2010 551 31 -1850 4514482427939797707
             ST minecraft:mineshaft_mesa 31 -110 180 427 67 -1843 555 93 -1662 -6191147571648196779
             ST minecraft:mineshaft_mesa 36 -104 238 499 67 -1748 665 86 -1576 4873357272259352485",
        );
    }

    #[test]
    fn starts_match_the_oracle_seed_1234567() {
        plank_mojang::testing::install_templates().expect("official server jar");
        check_starts(
            1_234_567,
            "ST minecraft:mineshaft -97 -128 208 -1641 -16 -2112 -1483 16 -1953 3183929483596161562
             ST minecraft:mineshaft 75 -124 116 1151 -42 -2031 1278 -21 -1926 2997716369369633464
             ST minecraft:mineshaft_mesa -170 -172 27 -2758 60 -2795 -2672 74 -2723 -3625663574656472141
             ST minecraft:mineshaft_mesa -162 -174 166 -2676 84 -2867 -2511 114 -2738 3745412417164900958",
        );
    }

    /// Placing a start's pieces over real terrain (no oracle yet): the room's chunk gets
    /// carved.
    #[test]
    fn places_the_room_over_terrain() {
        use crate::feature::level::ProtoChunk;
        use rustc_hash::FxHashMap;
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let structure = env.registry.structure("minecraft:mineshaft").unwrap();
        let mut start = structure.generate(&env, ChunkPos::new(-14, -127), 0);
        let room = start.pieces[0].bbox();
        let center = ChunkPos::new(room.min_x >> 4, room.min_z >> 4);
        let mut chunks = FxHashMap::default();
        chunks.insert(
            center,
            ProtoChunk::new(generator.terrain_chunk(center, dimension)),
        );
        let fallback = |x: i32, y: i32, z: i32| env.noise_biome(x, y, z);
        let mut level = FeatureLevel::new(&mut chunks, center, 0, 63, &fallback);
        let mut random = Random::legacy(1);
        let heights = env.heights;
        let mut context = PostProcessContext {
            level: &mut level,
            env,
            random: &mut random,
            chunk_box: BoundingBox::writable_area(center, heights.min_y, heights.height),
            chunk: center,
            reference_pos: BlockPos::new(0, 0, 0),
        };
        start.place_in_chunk(&mut context);
        let air = known().cave_air;
        let inside = BlockPos::new(
            room.min_x.max(center.x * 16),
            room.min_y + 1,
            room.min_z.max(center.z * 16),
        );
        assert_eq!(level.block(inside), air);
    }

    /// Every mineshaft `ST` line of an oracle `starts` file: the file is named by
    /// `PLANK_MINESHAFT_ORACLE` and its seed by `PLANK_MINESHAFT_SEED`.
    #[test]
    #[ignore = "reads an oracle file named by PLANK_MINESHAFT_ORACLE"]
    fn starts_match_an_oracle_file() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let path = std::env::var("PLANK_MINESHAFT_ORACLE").unwrap();
        let seed = std::env::var("PLANK_MINESHAFT_SEED")
            .unwrap()
            .parse()
            .unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let lines = text
            .lines()
            .filter(|line| line.starts_with("ST minecraft:mineshaft"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let bad = mismatches(seed, &lines);
        eprintln!("{} lines, {} mismatches", lines.lines().count(), bad.len());
        for (expected, actual, pieces) in bad.iter().take(20) {
            eprintln!("expected {expected}");
            eprintln!("actual   {actual}");
            if let Ok(prefix) = std::env::var("PLANK_MINESHAFT_DUMP")
                && expected.contains(&prefix)
            {
                for (i, piece) in pieces.iter().enumerate() {
                    eprintln!("PIECE {i} {piece}");
                }
            }
        }
        assert!(bad.is_empty());
    }

    #[test]
    fn decodes_both_types() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let config = serde_json::json!({"mineshaft_type": "mesa"});
        assert!(
            generator(StructureType::Mineshaft, &config)
                .unwrap()
                .is_some()
        );
        let bad = serde_json::json!({"mineshaft_type": "deep"});
        assert!(generator(StructureType::Mineshaft, &bad).is_err());
    }
}
