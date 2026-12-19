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
                    grow_piece_from_foot(start, builder, random, (x, y, z), direction, depth);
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
        grow_piece_from_foot(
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
                        grow_piece_from_foot(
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
                        grow_piece_from_foot(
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
                        grow_piece_from_foot(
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
                        grow_piece_from_foot(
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
            grow_piece_from_foot(start, builder, random, foot, side, depth);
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
                    grow_piece_from_foot(start, builder, random, foot, side, depth);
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
        grow_piece_from_foot(start, builder, random, foot, orientation, depth);
    }
}

/// Grows one random piece from its foot at generation depth `depth + 1`, inserts it, then
/// grows its children; returns the piece's box. The reach guards run before any creation
/// draw: nothing past depth 8, and nothing more than 80 blocks (sideways or along) from
/// the room's corner. A foot where no piece fits grows nothing and inserts nothing.
fn grow_piece_from_foot(
    anchor: &Start,
    placed: &mut PiecesBuilder,
    draws: &mut Random,
    foot: (i32, i32, i32),
    facing: Direction,
    depth: i32,
) -> Option<BoundingBox> {
    if !foot_within_reach(anchor, foot, depth) {
        return None;
    }
    // Creation before insertion before children: the piece is drafted first, and only a
    // successfully drafted piece is placed and then grown from.
    let grown_piece =
        create_random_shaft_piece(placed, draws, foot, facing, depth + 1, anchor.kind)?;
    Some(insert_piece_and_grow_children(
        placed,
        &grown_piece,
        anchor,
        draws,
    ))
}

/// Whether a foot at `depth` is within reach: not past the depth cap, and not more than
/// `MAX_DISTANCE` blocks from the room's corner on either horizontal axis.
fn foot_within_reach(anchor: &Start, foot: (i32, i32, i32), depth: i32) -> bool {
    let too_deep = depth > MAX_DEPTH;
    let sideways_gap = (foot.0 - anchor.min_x).abs();
    let along_gap = (foot.2 - anchor.min_z).abs();
    !too_deep && sideways_gap <= MAX_DISTANCE && along_gap <= MAX_DISTANCE
}

/// Inserts a drafted piece among the placed pieces, grows its children, and reports the
/// box the drafted piece occupies.
fn insert_piece_and_grow_children(
    placed: &mut PiecesBuilder,
    drafted: &MineshaftPiece,
    anchor: &Start,
    draws: &mut Random,
) -> BoundingBox {
    let placed_box = drafted.header.bbox;
    placed.add(Box::new(drafted.clone()));
    drafted.add_children(anchor, placed, draws);
    placed_box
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
        let bbox = plan_crossing_box(builder, random, foot, direction)?;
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
        let bbox = plan_corridor_box(builder, random, foot, direction)?;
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

/// Plans a corridor at `foot`: between two and four five-block sections, drawn once, then
/// shortened one section at a time until the box touches no placed piece. Draw order
/// matters: the single length draw comes before every collision test.
fn plan_corridor_box(
    placed: &PiecesBuilder,
    draws: &mut Random,
    foot: (i32, i32, i32),
    facing: Direction,
) -> Option<BoundingBox> {
    let drawn_sections = draws.next_int_bounded(3) + 2;
    (1..=drawn_sections)
        .rev()
        .map(|sections_left| corridor_box_for(sections_left, foot, facing))
        .find(|candidate| !builder_touches(placed, candidate))
}

/// The box of a corridor of `sections` five-block sections running from `foot` towards
/// `facing`: three blocks wide and three high at the foot, reaching to the far edge.
fn corridor_box_for(sections: i32, foot: (i32, i32, i32), facing: Direction) -> BoundingBox {
    let reach = sections * 5;
    let relative = match facing {
        Direction::South => (0, 0, 0, 2, 2, reach - 1),
        Direction::West => (-(reach - 1), 0, 0, 0, 2, 2),
        Direction::East => (0, 0, 0, reach - 1, 2, 2),
        _ => (0, 0, -(reach - 1), 2, 2, 0),
    };
    at_foot(relative, foot)
}

/// Plans a 5 by 5 crossing at `foot`, two floored one time in four. Draw order matters:
/// the height draw is spent before the collision test, collision or not.
fn plan_crossing_box(
    placed: &PiecesBuilder,
    draws: &mut Random,
    foot: (i32, i32, i32),
    facing: Direction,
) -> Option<BoundingBox> {
    let height_draw = draws.next_int_bounded(4);
    // Only a zero draw takes the tall form; every other draw takes the short one.
    let top_offset = [6, 2, 2, 2]
        .get(usize::try_from(height_draw).unwrap_or(0))
        .copied()
        .unwrap_or(2);
    let candidate = at_foot(crossing_relative_span(facing, top_offset), foot);
    (!builder_touches(placed, &candidate)).then_some(candidate)
}

/// The crossing's span relative to its foot, for the direction it is entered from.
fn crossing_relative_span(facing: Direction, top_offset: i32) -> (i32, i32, i32, i32, i32, i32) {
    match facing {
        Direction::South => (-1, 0, 0, 3, top_offset, 4),
        Direction::West => (-4, 0, -1, 0, top_offset, 3),
        Direction::East => (0, 0, -1, 4, top_offset, 3),
        _ => (-1, 0, -4, 3, top_offset, 0),
    }
}

/// Whether any placed piece's box touches `candidate`.
fn builder_touches(placed: &PiecesBuilder, candidate: &BoundingBox) -> bool {
    placed.find_collision(candidate).is_some()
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
        if self.location_is_unsuitable(level, &chunk_box) {
            return;
        }
        match self.variant {
            Variant::Room { .. } => self.carve_room_interior(level, &chunk_box),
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

/// The corners of a room carve: its main box and its upper dome, low and high.
struct RoomCarveCorners {
    main_low: (i32, i32, i32),
    main_high: (i32, i32, i32),
    dome_low: (i32, i32, i32),
    dome_high: (i32, i32, i32),
}

impl MineshaftPiece {
    /// Whether this piece's spot is unsuitable: the piece's box, grown by one block on
    /// every side and clipped to the writable chunk, is centred in a biome a mineshaft
    /// may not generate in, or carries liquid on any of its six faces.
    fn location_is_unsuitable(&self, world: &FeatureLevel<'_>, writable: &BoundingBox) -> bool {
        let surround = self.clipped_surround(writable);
        let (low_corner, high_corner) = surround;
        if blocking_biomes().contains(&world.biome(surround_centre(low_corner, high_corner))) {
            return true;
        }
        // Exactly the six faces of the grown box, in face-table order.
        Face::ALL
            .iter()
            .any(|face| surround_face_has_liquid(world, low_corner, high_corner, *face))
    }

    /// The piece's box grown by one block on every side, clipped to the writable box, as
    /// its low and high corners.
    fn clipped_surround(&self, writable: &BoundingBox) -> ((i32, i32, i32), (i32, i32, i32)) {
        let piece_box = self.header.bbox;
        (
            (
                (piece_box.min_x - 1).max(writable.min_x),
                (piece_box.min_y - 1).max(writable.min_y),
                (piece_box.min_z - 1).max(writable.min_z),
            ),
            (
                (piece_box.max_x + 1).min(writable.max_x),
                (piece_box.max_y + 1).min(writable.max_y),
                (piece_box.max_z + 1).min(writable.max_z),
            ),
        )
    }

    /// Whether every block of the row just above the beam height at `along_run` is solid.
    fn row_above_is_solid(
        &self,
        world: &FeatureLevel<'_>,
        writable: &BoundingBox,
        west_end: i32,
        east_end: i32,
        beam_height: i32,
        along_run: i32,
    ) -> bool {
        (west_end..=east_end).all(|sideways| {
            !is_air(self.get_block(world, sideways, beam_height + 1, along_run, writable))
        })
    }

    /// Fills the span between two local corners, putting `edge_state` on the surface of the
    /// span and `inner_state` inside it, never skipping air.
    #[allow(
        clippy::too_many_arguments,
        reason = "a span fill needs both corners and both states"
    )]
    fn fill_span(
        &self,
        world: &mut FeatureLevel<'_>,
        writable: &BoundingBox,
        low_corner: (i32, i32, i32),
        high_corner: (i32, i32, i32),
        edge_state: u16,
        inner_state: u16,
    ) {
        self.generate_box(
            world,
            writable,
            low_corner,
            high_corner,
            edge_state,
            inner_state,
            false,
        );
    }

    /// Lays a floor plank at a local position, but only where the position is interior and
    /// the block already there has no fully sturdy top face to rest it on.
    fn lay_floor_plank_where_open(
        &self,
        world: &mut FeatureLevel<'_>,
        writable: &BoundingBox,
        plank_state: u16,
        local_position: (i32, i32, i32),
    ) {
        if let Some(floor_position) = self.open_floor_position(world, writable, local_position) {
            world.set_block(floor_position, plank_state, UPDATE_CLIENTS);
        }
    }

    /// The world position of a local floor cell that can take a plank: interior positions
    /// only, read for sturdiness only once interior.
    fn open_floor_position(
        &self,
        world: &FeatureLevel<'_>,
        writable: &BoundingBox,
        (sideways, height, along_run): (i32, i32, i32),
    ) -> Option<BlockPos> {
        if !self.is_interior(world, sideways, height, along_run, writable) {
            return None;
        }
        let floor_position = self.header.world_pos(sideways, height, along_run);
        (!sturdy(world.block(floor_position), Face::Up, SupportType::Full))
            .then_some(floor_position)
    }

    /// Carves a room open: the main box (one above the floor, capped at three above it or
    /// the room top, whichever comes first), then each entrance box over its top three
    /// rows, then the upper dome starting four above the room bottom. Carve order stays
    /// main, entrances, dome — each placement reads the blocks the earlier carves wrote.
    fn carve_room_interior(&self, world: &mut FeatureLevel<'_>, writable: &BoundingBox) {
        let cavern_air = known().cave_air;
        let corners = self.room_carve_corners();
        let (main_low, main_high, dome_low, dome_high) = (
            corners.main_low,
            corners.main_high,
            corners.dome_low,
            corners.dome_high,
        );
        self.fill_span(world, writable, main_low, main_high, cavern_air, cavern_air);
        let openings: &[BoundingBox] = match &self.variant {
            Variant::Room { entrances } => entrances,
            _ => &[],
        };
        for opening in openings {
            self.fill_span(
                world,
                writable,
                (opening.min_x, opening.max_y - 2, opening.min_z),
                (opening.max_x, opening.max_y, opening.max_z),
                cavern_air,
                cavern_air,
            );
        }
        self.generate_upper_half_sphere(world, writable, dome_low, dome_high, cavern_air, false);
    }

    /// The corners of the room's main carve and of its upper dome: the main carve runs
    /// from one above the room bottom to three above it, capped at the room top; the dome
    /// starts four above the bottom and runs to the room top.
    fn room_carve_corners(&self) -> RoomCarveCorners {
        let room_box = self.header.bbox;
        let main_top = (room_box.min_y + 3).min(room_box.max_y);
        RoomCarveCorners {
            main_low: (room_box.min_x, room_box.min_y + 1, room_box.min_z),
            main_high: (room_box.max_x, main_top, room_box.max_z),
            dome_low: (room_box.min_x, room_box.min_y + 4, room_box.min_z),
            dome_high: (room_box.max_x, room_box.max_y, room_box.max_z),
        }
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
                self.lay_floor_plank_where_open(level, chunk_box, planks, (x, y, z));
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
            self.build_fence_support(level, chunk_box, random, z);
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
                self.lay_floor_plank_where_open(level, chunk_box, wood.planks, (x, -1, z));
            }
        }
        self.underpin_both_floor_edges(level, chunk_box, 0, -1, 2);
        if num_sections > 1 {
            self.underpin_both_floor_edges(level, chunk_box, 0, -1, length - 2);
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

    /// Builds the fence support across the corridor at one section: two fence posts hold a
    /// plank beam, with a rare wall torch on each side of the beam's middle. One time in
    /// four there is no beam, only a lone plank on each post. Nothing is built (or drawn)
    /// unless the row above the beam is solid.
    fn build_fence_support(
        &self,
        world: &mut FeatureLevel<'_>,
        writable: &BoundingBox,
        draws: &mut Random,
        along_run: i32,
    ) {
        let west_column = 0;
        let east_column = 2;
        let floor_height = 0;
        let beam_height = 2;
        // The ceiling test gates every placement and draw below.
        if !self.row_above_is_solid(
            world,
            writable,
            west_column,
            east_column,
            beam_height,
            along_run,
        ) {
            return;
        }
        let materials = known();
        let cavern_air = materials.cave_air;
        let timber = self.kind.wood();
        let west_fence = with_property(timber.fence, "west", "true");
        let east_fence = with_property(timber.fence, "east", "true");
        // Fences first, west before east: placement order matters where spans overlap.
        for (column, fence_state) in [(west_column, west_fence), (east_column, east_fence)] {
            self.fill_span(
                world,
                writable,
                (column, floor_height, along_run),
                (column, beam_height - 1, along_run),
                fence_state,
                cavern_air,
            );
        }
        // Draw order matters: the beam-or-lone-planks draw comes after both fences.
        if draws.next_int_bounded(4) == 0 {
            for column in [west_column, east_column] {
                self.fill_span(
                    world,
                    writable,
                    (column, beam_height, along_run),
                    (column, beam_height, along_run),
                    timber.planks,
                    cavern_air,
                );
            }
        } else {
            self.fill_span(
                world,
                writable,
                (west_column, beam_height, along_run),
                (east_column, beam_height, along_run),
                timber.planks,
                cavern_air,
            );
            let south_torch = with_property(materials.wall_torch, "facing", "south");
            let north_torch = with_property(materials.wall_torch, "facing", "north");
            let beam_middle = west_column + 1;
            // Torch attempts in south, north order; each attempt draws once.
            for (torch_run, torch_state) in
                [(along_run - 1, south_torch), (along_run + 1, north_torch)]
            {
                self.maybe_generate_block(
                    world,
                    writable,
                    draws,
                    0.05,
                    beam_middle,
                    beam_height,
                    torch_run,
                    torch_state,
                );
            }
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
            && self.sturdy_neighbour_quota_met(level, chunk_box, (x, y, z), 2)
        {
            self.place_block(level, known().cobweb, x, y, z, chunk_box);
        }
    }

    /// Whether at least `required` neighbours of the local position have a sturdy face
    /// turned towards it. Neighbours are taken in face-table order and counting stops the
    /// moment the quota is met; a neighbour outside the writable box never counts. A
    /// quota of zero is met by the first sturdy neighbour, not before any is found.
    fn sturdy_neighbour_quota_met(
        &self,
        world: &FeatureLevel<'_>,
        writable: &BoundingBox,
        (sideways, height, along_run): (i32, i32, i32),
        required: usize,
    ) -> bool {
        let centre_position = self.header.world_pos(sideways, height, along_run);
        NEIGHBOUR_STEPS
            .iter()
            .filter(|step| {
                neighbour_is_sturdy_towards_centre(world, writable, centre_position, **step)
            })
            .scan(0_usize, |counted, _step| {
                *counted += 1;
                Some(*counted)
            })
            .any(|counted| counted >= required)
    }

    /// Underpins both edges of a corridor floor, two blocks apart: an edge made of planks
    /// gets a log pillar down to the ground below it, or a fence and chain up to a ceiling
    /// when no ground is near. Each edge is read and finished in turn — the first edge's
    /// fill completes before the second edge is read.
    fn underpin_both_floor_edges(
        &self,
        world: &mut FeatureLevel<'_>,
        writable: &BoundingBox,
        sideways: i32,
        base_height: i32,
        along_run: i32,
    ) {
        let timber = self.kind.wood();
        for side_offset in [0, 2] {
            let side_column = (sideways + side_offset, base_height, along_run);
            if self.floor_side_is_planked(world, writable, side_column, timber.planks_block) {
                self.brace_floor_below_or_hang_chain(world, timber.log, side_column, writable);
            }
        }
    }

    /// Whether the floor block at a local column is made of the given planks block.
    fn floor_side_is_planked(
        &self,
        world: &mut FeatureLevel<'_>,
        writable: &BoundingBox,
        (sideways, base_height, along_run): (i32, i32, i32),
        planks_block: u32,
    ) -> bool {
        block_index(self.get_block(world, sideways, base_height, along_run, writable))
            == planks_block
    }

    /// Braces a floor from below with a pillar standing on the first sturdy top found under
    /// it (searching through replaceable blocks other than lava, at most
    /// `MAX_PILLAR_HEIGHT` blocks down), or hangs a fence and chain from the first ceiling
    /// that can hold them (at most `MAX_CHAIN_HEIGHT` blocks up). The downward probe runs
    /// before the upward probe at each reach, so a support below at the same distance as a
    /// ceiling above wins; the first hit fills its column and ends the search.
    fn brace_floor_below_or_hang_chain(
        &self,
        world: &mut FeatureLevel<'_>,
        pillar_state: u16,
        (sideways, base_height, along_run): (i32, i32, i32),
        writable: &BoundingBox,
    ) {
        let anchor = self.header.world_pos(sideways, base_height, along_run);
        if !writable.is_inside(anchor) {
            return;
        }
        let materials = known();
        let floor_height = anchor.y;
        let mut reach = 1;
        let mut downward_open = true;
        let mut upward_open = true;
        while downward_open || upward_open {
            if downward_open {
                match probe_downward(
                    world,
                    anchor.x,
                    anchor.z,
                    floor_height,
                    reach,
                    materials.lava_block,
                ) {
                    SearchProbe::Anchored(support_top) => {
                        for fill_height in support_top + 1..floor_height {
                            world.set_block(
                                BlockPos::new(anchor.x, fill_height, anchor.z),
                                pillar_state,
                                UPDATE_CLIENTS,
                            );
                        }
                        return;
                    }
                    SearchProbe::StillSearching => {}
                    SearchProbe::Stopped => downward_open = false,
                }
            }
            if upward_open {
                match probe_upward(world, anchor.x, anchor.z, floor_height, reach) {
                    SearchProbe::Anchored(ceiling_height) => {
                        hang_chain_below_ceiling(
                            world,
                            anchor.x,
                            anchor.z,
                            floor_height,
                            ceiling_height,
                            self.kind.wood().fence,
                            materials.iron_chain,
                        );
                        return;
                    }
                    SearchProbe::StillSearching => {}
                    SearchProbe::Stopped => upward_open = false,
                }
            }
            reach += 1;
        }
    }
}

/// What one step of the pillar-or-chain search found in a column.
enum SearchProbe {
    /// A usable support at this height: a sturdy top below, a hangable ceiling above.
    Anchored(i32),
    /// Open space: the search may continue one block further in this direction.
    StillSearching,
    /// Not usable, and the search in this direction is over.
    Stopped,
}

/// Probes the block `reach` below `floor_height` in one column: a sturdy top in open space
/// anchors a pillar, lava counts as neither open space nor support.
fn probe_downward(
    world: &mut FeatureLevel<'_>,
    column_x: i32,
    column_z: i32,
    floor_height: i32,
    reach: i32,
    lava_block: u32,
) -> SearchProbe {
    let candidate_height = floor_height - reach;
    let candidate = world.block(BlockPos::new(column_x, candidate_height, column_z));
    let open_space =
        is_replaceable_by_structures(candidate) && block_index(candidate) != lava_block;
    if !open_space && sturdy(candidate, Face::Up, SupportType::Full) {
        return SearchProbe::Anchored(candidate_height);
    }
    if reach <= MAX_PILLAR_HEIGHT && open_space && candidate_height > world.min_y() + 1 {
        SearchProbe::StillSearching
    } else {
        SearchProbe::Stopped
    }
}

/// Probes the block `reach` above `floor_height` in one column: a block that can hold a
/// chain underneath anchors a hanging chain.
fn probe_upward(
    world: &mut FeatureLevel<'_>,
    column_x: i32,
    column_z: i32,
    floor_height: i32,
    reach: i32,
) -> SearchProbe {
    let candidate_height = floor_height + reach;
    let candidate = world.block(BlockPos::new(column_x, candidate_height, column_z));
    let open_space = is_replaceable_by_structures(candidate);
    if !open_space && can_hang_chain_below(candidate) {
        return SearchProbe::Anchored(candidate_height);
    }
    if reach <= MAX_CHAIN_HEIGHT && open_space && candidate_height < world.max_y() - 1 {
        SearchProbe::StillSearching
    } else {
        SearchProbe::Stopped
    }
}

/// Hangs a fence just under the floor position and chain links up to the ceiling block.
fn hang_chain_below_ceiling(
    world: &mut FeatureLevel<'_>,
    column_x: i32,
    column_z: i32,
    floor_height: i32,
    ceiling_height: i32,
    fence_state: u16,
    chain_state: u16,
) {
    world.set_block(
        BlockPos::new(column_x, floor_height + 1, column_z),
        fence_state,
        UPDATE_CLIENTS,
    );
    for chain_height in floor_height + 2..ceiling_height {
        world.set_block(
            BlockPos::new(column_x, chain_height, column_z),
            chain_state,
            UPDATE_CLIENTS,
        );
    }
}

/// The offsets of the six neighbours in face order (down, up, north, south, west, east),
/// each paired with the face that neighbour turns towards the centre position.
const NEIGHBOUR_STEPS: [((i32, i32, i32), Face); 6] = [
    ((0, -1, 0), Face::Up),
    ((0, 1, 0), Face::Down),
    ((0, 0, -1), Face::South),
    ((0, 0, 1), Face::North),
    ((-1, 0, 0), Face::East),
    ((1, 0, 0), Face::West),
];

/// Whether the neighbour of `centre_position` reached by one face-table step lies inside
/// the writable box and has a fully sturdy face turned towards the centre. The inside
/// test comes first and short-circuits, so a neighbour outside the box is never read.
fn neighbour_is_sturdy_towards_centre(
    world: &FeatureLevel<'_>,
    writable: &BoundingBox,
    centre_position: BlockPos,
    ((step_sideways, step_height, step_along), face_towards_centre): ((i32, i32, i32), Face),
) -> bool {
    let neighbour = BlockPos::new(
        centre_position.x + step_sideways,
        centre_position.y + step_height,
        centre_position.z + step_along,
    );
    writable.is_inside(neighbour)
        && sturdy(
            world.block(neighbour),
            face_towards_centre,
            SupportType::Full,
        )
}

/// The centre of a surround box: half of each corner sum. The halving is plain integer
/// division, which truncates towards zero — that truncation is part of where the centre
/// lands for boxes spanning negative coordinates, so it stays.
fn surround_centre(low_corner: (i32, i32, i32), high_corner: (i32, i32, i32)) -> BlockPos {
    #[allow(
        clippy::manual_midpoint,
        reason = "the truncating halving above is the wanted centre"
    )]
    BlockPos::new(
        (low_corner.0 + high_corner.0) / 2,
        (low_corner.1 + high_corner.1) / 2,
        (low_corner.2 + high_corner.2) / 2,
    )
}

/// Whether any block of one face of a surround box is liquid. The two varying axes are
/// swept in the order the face name implies (the first varying axis outermost).
fn surround_face_has_liquid(
    world: &FeatureLevel<'_>,
    low_corner: (i32, i32, i32),
    high_corner: (i32, i32, i32),
    face: Face,
) -> bool {
    let (first_span, second_span) = match face {
        Face::Down | Face::Up => (low_corner.0..=high_corner.0, low_corner.2..=high_corner.2),
        Face::North | Face::South => (low_corner.0..=high_corner.0, low_corner.1..=high_corner.1),
        Face::West | Face::East => (low_corner.2..=high_corner.2, low_corner.1..=high_corner.1),
    };
    let fixed_coordinate = match face {
        Face::Down => low_corner.1,
        Face::Up => high_corner.1,
        Face::North => low_corner.2,
        Face::South => high_corner.2,
        Face::West => low_corner.0,
        Face::East => high_corner.0,
    };
    for first in first_span {
        for second in second_span.clone() {
            let position = match face {
                Face::Down | Face::Up => BlockPos::new(first, fixed_coordinate, second),
                Face::North | Face::South => BlockPos::new(first, second, fixed_coordinate),
                Face::West | Face::East => BlockPos::new(fixed_coordinate, second, first),
            };
            if is_liquid(world.block(position)) {
                return true;
            }
        }
    }
    false
}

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
    use crate::feature::level::ProtoChunk;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::nbt::{fnv1a_64, piece_tag, start_tag};
    use plank_types::ChunkPos;
    use plank_world::Chunk;
    use rustc_hash::FxHashMap;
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

    /// An empty 3 by 3 neighbourhood of chunks with one uniform biome, centred on (0, 0).
    fn test_chunk_map(biome: u32) -> FxHashMap<ChunkPos, ProtoChunk> {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        for chunk_x in -1..=1 {
            for chunk_z in -1..=1 {
                let pos = ChunkPos::new(chunk_x, chunk_z);
                chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, biome)));
            }
        }
        chunks
    }

    /// The writable box of chunk (0, 0) over the full build height.
    fn chunk_box() -> BoundingBox {
        BoundingBox::writable_area(ChunkPos::new(0, 0), -64, 384)
    }

    fn state_named(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap_or(0)
    }

    fn corridor_piece(bbox: BoundingBox, orientation: Option<Direction>) -> MineshaftPiece {
        MineshaftPiece::new(
            CORRIDOR,
            0,
            MineshaftType::Normal,
            bbox,
            orientation,
            Variant::Corridor {
                has_rails: false,
                spider_corridor: false,
                has_placed_spider: false,
                num_sections: 1,
            },
        )
    }

    fn room_piece(bbox: BoundingBox, entrances: Vec<BoundingBox>) -> MineshaftPiece {
        MineshaftPiece::new(
            ROOM,
            0,
            MineshaftType::Normal,
            bbox,
            None,
            Variant::Room { entrances },
        )
    }

    fn read_block(chunks: &FxHashMap<ChunkPos, ProtoChunk>, pos: BlockPos) -> u16 {
        let local = |value: i32| usize::try_from(value & 15).unwrap_or(0);
        chunks[&pos.chunk()]
            .chunk
            .block(local(pos.x), pos.y, local(pos.z))
    }

    /// Runs `run` on a level over empty chunks carrying `blocks`, then returns the chunks.
    fn with_blocks(
        biome: u32,
        blocks: &[((i32, i32, i32), u16)],
        run: impl FnOnce(&mut FeatureLevel<'_>),
    ) -> FxHashMap<ChunkPos, ProtoChunk> {
        let mut chunks = test_chunk_map(biome);
        {
            let fallback = |_: i32, _: i32, _: i32| biome;
            let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
            for &((x, y, z), state) in blocks {
                level.set_block(BlockPos::new(x, y, z), state, UPDATE_CLIENTS);
            }
            run(&mut level);
        }
        chunks
    }

    /// The crossing size is drawn once, before the collision test: a zero draw makes the
    /// taller form, any other draw the short one, and a collision still spends the draw.
    #[test]
    fn crossing_plan_draws_once_before_the_collision_test() {
        let foot = (10, 20, 20);
        for seed in 0_i64..8 {
            let mut probe = Random::legacy(seed);
            let top = if probe.next_int_bounded(4) == 0 {
                26
            } else {
                22
            };
            let expected_after = probe.next_int_bounded(1000);
            let expected = [
                (Direction::South, BoundingBox::new(9, 20, 20, 13, top, 24)),
                (Direction::West, BoundingBox::new(6, 20, 19, 10, top, 23)),
                (Direction::East, BoundingBox::new(10, 20, 19, 14, top, 23)),
                (Direction::North, BoundingBox::new(9, 20, 16, 13, top, 20)),
            ];
            for (direction, want) in expected {
                let builder = PiecesBuilder::new();
                let mut draws = Random::legacy(seed);
                assert_eq!(
                    plan_crossing_box(&builder, &mut draws, foot, direction),
                    Some(want)
                );
                assert_eq!(
                    draws.next_int_bounded(1000),
                    expected_after,
                    "one draw for {direction:?} seed {seed}"
                );
            }
        }
        let mut builder = PiecesBuilder::new();
        builder.add(Box::new(room_piece(
            BoundingBox::new(9, 20, 20, 13, 26, 24),
            Vec::new(),
        )));
        let mut probe = Random::legacy(0);
        probe.next_int_bounded(4);
        let mut draws = Random::legacy(0);
        assert_eq!(
            plan_crossing_box(&builder, &mut draws, foot, Direction::South),
            None
        );
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// The corridor length is drawn once up front; the longest form is tried first and the
    /// plan shortens by one section only after a collision.
    #[test]
    fn corridor_plan_draws_once_and_shortens_after_collisions() {
        let foot = (10, 20, 20);
        for seed in 0_i64..6 {
            let mut probe = Random::legacy(seed);
            let length = (probe.next_int_bounded(3) + 2) * 5;
            let expected_after = probe.next_int_bounded(1000);
            let expected = [
                (
                    Direction::South,
                    BoundingBox::new(10, 20, 20, 12, 22, 19 + length),
                ),
                (
                    Direction::West,
                    BoundingBox::new(11 - length, 20, 20, 10, 22, 22),
                ),
                (
                    Direction::East,
                    BoundingBox::new(10, 20, 20, 9 + length, 22, 22),
                ),
                (
                    Direction::North,
                    BoundingBox::new(10, 20, 21 - length, 12, 22, 20),
                ),
            ];
            for (direction, want) in expected {
                let builder = PiecesBuilder::new();
                let mut draws = Random::legacy(seed);
                assert_eq!(
                    plan_corridor_box(&builder, &mut draws, foot, direction),
                    Some(want)
                );
                assert_eq!(
                    draws.next_int_bounded(1000),
                    expected_after,
                    "one draw for {direction:?} seed {seed}"
                );
            }
            // A blocker over only the far section: the next shorter form fits.
            let mut builder = PiecesBuilder::new();
            builder.add(Box::new(room_piece(
                BoundingBox::new(10, 20, 15 + length, 12, 22, 19 + length),
                Vec::new(),
            )));
            let mut draws = Random::legacy(seed);
            assert_eq!(
                plan_corridor_box(&builder, &mut draws, foot, Direction::South),
                Some(BoundingBox::new(10, 20, 20, 12, 22, 14 + length))
            );
            // A blocker over every form: nothing fits, still only the one draw spent.
            let mut builder = PiecesBuilder::new();
            builder.add(Box::new(room_piece(
                BoundingBox::new(10, 20, 20, 12, 22, 19 + length),
                Vec::new(),
            )));
            let mut draws = Random::legacy(seed);
            assert_eq!(
                plan_corridor_box(&builder, &mut draws, foot, Direction::South),
                None
            );
            assert_eq!(draws.next_int_bounded(1000), expected_after);
        }
    }

    /// The depth and distance guards refuse before any creation draw; a grown piece is
    /// inserted (with its box returned) before its children are grown.
    #[test]
    fn piece_growth_guards_run_before_any_draw() {
        let start = Start {
            min_x: 0,
            min_z: 0,
            kind: MineshaftType::Normal,
        };
        for (foot, depth) in [((0, 0, 0), 9), ((81, 0, 0), 0), ((0, 0, -81), 0)] {
            let mut builder = PiecesBuilder::new();
            let mut draws = Random::legacy(3);
            assert_eq!(
                grow_piece_from_foot(
                    &start,
                    &mut builder,
                    &mut draws,
                    foot,
                    Direction::South,
                    depth
                ),
                None
            );
            assert!(builder.pieces.is_empty());
            let mut probe = Random::legacy(3);
            assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        }
        let mut grown = false;
        for seed in 0_i64..64 {
            let mut builder = PiecesBuilder::new();
            let mut draws = Random::legacy(seed);
            let placed = grow_piece_from_foot(
                &start,
                &mut builder,
                &mut draws,
                (2, 2, 2),
                Direction::South,
                0,
            );
            if let Some(placed) = placed
                && builder.pieces.len() > 1
            {
                assert_eq!(builder.pieces[0].bbox(), placed);
                assert_eq!(builder.pieces[0].header().gen_depth, 1);
                grown = true;
                break;
            }
        }
        assert!(grown, "some seed grows a piece with children");
    }

    /// Below is probed before above at each distance: a floor found underneath wins over a
    /// ceiling at the same distance, lava stops the downward search, and the searches end
    /// at their reach caps.
    #[test]
    fn pillar_and_chain_searches_alternate_below_then_above() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state_named("minecraft:stone");
        let lava = state_named("minecraft:lava");
        let log = known().oak.log;
        let fence = known().oak.fence;
        let chain = known().iron_chain;
        let probe = |blocks: &[((i32, i32, i32), u16)], at: (i32, i32, i32)| {
            let piece = corridor_piece(BoundingBox::new(0, 0, 0, 0, 0, 0), None);
            with_blocks(crate::plains_biome_id(), blocks, |level| {
                piece.brace_floor_below_or_hang_chain(level, log, at, &chunk_box());
            })
        };
        let at = |pos: (i32, i32, i32)| BlockPos::new(pos.0, pos.1, pos.2);
        // Stone three below: logs fill the two cells above it, not the floor cell.
        let chunks = probe(&[((5, 47, 5), stone)], (5, 50, 5));
        assert_eq!(read_block(&chunks, at((5, 48, 5))), log);
        assert_eq!(read_block(&chunks, at((5, 49, 5))), log);
        assert!(is_air(read_block(&chunks, at((5, 50, 5)))));
        // Stone three above: a fence under it, chain between fence and ceiling.
        let chunks = probe(&[((5, 53, 5), stone)], (5, 50, 5));
        assert_eq!(read_block(&chunks, at((5, 51, 5))), fence);
        assert_eq!(read_block(&chunks, at((5, 52, 5))), chain);
        // Supports at the same distance both ways: the pillar below wins.
        let chunks = probe(&[((5, 48, 5), stone), ((5, 52, 5), stone)], (5, 50, 5));
        assert_eq!(read_block(&chunks, at((5, 49, 5))), log);
        assert!(is_air(read_block(&chunks, at((5, 51, 5)))));
        // Lava just below ends the downward search before the stone under it.
        let chunks = probe(&[((5, 49, 5), lava), ((5, 47, 5), stone)], (5, 50, 5));
        assert!(is_air(read_block(&chunks, at((5, 48, 5)))));
        assert_eq!(read_block(&chunks, at((5, 49, 5))), lava);
        // Reach cap: stone 21 below is still reached, stone 22 below is not.
        let chunks = probe(&[((5, 29, 5), stone)], (5, 50, 5));
        assert_eq!(read_block(&chunks, at((5, 49, 5))), log);
        let chunks = probe(&[((5, 28, 5), stone)], (5, 50, 5));
        assert!(is_air(read_block(&chunks, at((5, 49, 5)))));
        // A foot outside the writable box is refused outright.
        let chunks = probe(&[((20, 47, 5), stone)], (20, 50, 5));
        assert_eq!(read_block(&chunks, at((20, 48, 5))), 0);
    }

    /// Each floor side is read and underpinned in turn: a planked side gets its pillar (or
    /// hanging chain), an unplanked side stays untouched.
    #[test]
    fn double_support_fills_each_planked_side_in_turn() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state_named("minecraft:stone");
        let planks = known().oak.planks;
        let log = known().oak.log;
        let fence = known().oak.fence;
        let chain = known().iron_chain;
        let run = |blocks: &[((i32, i32, i32), u16)]| {
            let piece = corridor_piece(BoundingBox::new(0, 0, 0, 0, 0, 0), None);
            with_blocks(crate::plains_biome_id(), blocks, |level| {
                piece.underpin_both_floor_edges(level, &chunk_box(), 5, 50, 5);
            })
        };
        let at = |pos: (i32, i32, i32)| BlockPos::new(pos.0, pos.1, pos.2);
        // Both sides planked, stone below each: both pillars are built.
        let chunks = run(&[
            ((5, 50, 5), planks),
            ((7, 50, 5), planks),
            ((5, 47, 5), stone),
            ((7, 48, 5), stone),
        ]);
        assert_eq!(read_block(&chunks, at((5, 48, 5))), log);
        assert_eq!(read_block(&chunks, at((5, 49, 5))), log);
        assert_eq!(read_block(&chunks, at((7, 49, 5))), log);
        // Only the far side planked: only its pillar is built.
        let chunks = run(&[
            ((5, 50, 5), stone),
            ((7, 50, 5), planks),
            ((5, 47, 5), stone),
            ((7, 48, 5), stone),
        ]);
        assert_eq!(read_block(&chunks, at((5, 50, 5))), stone);
        assert!(is_air(read_block(&chunks, at((5, 49, 5)))));
        assert_eq!(read_block(&chunks, at((7, 49, 5))), log);
        // A planked side with a ceiling above and air below hangs a chain instead.
        let chunks = run(&[((5, 50, 5), planks), ((5, 53, 5), stone)]);
        assert_eq!(read_block(&chunks, at((5, 51, 5))), fence);
        assert_eq!(read_block(&chunks, at((5, 52, 5))), chain);
    }

    /// The support needs a solid ceiling row before anything is placed or drawn; the fences
    /// then stand west before east, the branch draw follows them, and in the beam branch
    /// the south torch attempt is drawn before the north one.
    #[test]
    fn support_fences_draw_and_torch_order_stay_pinned() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state_named("minecraft:stone");
        let planks = known().oak.planks;
        let west_fence = with_property(known().oak.fence, "west", "true");
        let east_fence = with_property(known().oak.fence, "east", "true");
        let south_torch = with_property(known().wall_torch, "facing", "south");
        let north_torch = with_property(known().wall_torch, "facing", "north");
        let ceiling: [((i32, i32, i32), u16); 3] = [
            ((0, 43, 2), stone),
            ((1, 43, 2), stone),
            ((2, 43, 2), stone),
        ];
        let run_support = |blocks: &[((i32, i32, i32), u16)], seed: i64| {
            let piece =
                corridor_piece(BoundingBox::new(0, 40, 0, 2, 42, 4), Some(Direction::North));
            let mut draws = Random::legacy(seed);
            let chunks = with_blocks(crate::plains_biome_id(), blocks, |level| {
                piece.build_fence_support(level, &chunk_box(), &mut draws, 2);
            });
            (chunks, draws.next_int_bounded(1000))
        };
        let at = |pos: (i32, i32, i32)| BlockPos::new(pos.0, pos.1, pos.2);
        // A gap in the ceiling row: nothing placed, nothing drawn.
        let gapped: [((i32, i32, i32), u16); 2] = [ceiling[0], ceiling[2]];
        let (chunks, after) = run_support(&gapped, 7);
        assert!(is_air(read_block(&chunks, at((0, 40, 2)))));
        assert!(is_air(read_block(&chunks, at((2, 40, 2)))));
        let mut probe = Random::legacy(7);
        assert_eq!(after, probe.next_int_bounded(1000));
        // A zero branch draw: two lone top planks instead of a beam, exactly one draw spent.
        let mut zero_seed = None;
        for seed in 0_i64..100_000 {
            let mut candidate = Random::legacy(seed);
            if candidate.next_int_bounded(4) == 0 {
                zero_seed = Some(seed);
                break;
            }
        }
        let seed = zero_seed.expect("a zero draw seed");
        let mut probe = Random::legacy(seed);
        probe.next_int_bounded(4);
        let expected_after = probe.next_int_bounded(1000);
        let (chunks, after) = run_support(&ceiling, seed);
        assert_eq!(read_block(&chunks, at((0, 40, 2))), west_fence);
        assert_eq!(read_block(&chunks, at((0, 41, 2))), west_fence);
        assert_eq!(read_block(&chunks, at((2, 40, 2))), east_fence);
        assert_eq!(read_block(&chunks, at((2, 41, 2))), east_fence);
        assert_eq!(read_block(&chunks, at((0, 42, 2))), planks);
        assert_eq!(read_block(&chunks, at((2, 42, 2))), planks);
        assert!(is_air(read_block(&chunks, at((1, 42, 2)))));
        assert_eq!(after, expected_after);
        // Beam branch: south attempt first, then north, each drawing once.
        for want_south in [true, false] {
            let mut picked = None;
            for seed in 0_i64..100_000 {
                let mut candidate = Random::legacy(seed);
                if candidate.next_int_bounded(4) == 0 {
                    continue;
                }
                let south_draw = candidate.next_float();
                let north_draw = candidate.next_float();
                if (south_draw < 0.05) == want_south && (north_draw < 0.05) != want_south {
                    picked = Some((seed, candidate.next_int_bounded(1000)));
                    break;
                }
            }
            let (seed, expected_after) = picked.expect("a torch order seed");
            let (chunks, after) = run_support(&ceiling, seed);
            assert_eq!(read_block(&chunks, at((0, 42, 2))), planks);
            assert_eq!(read_block(&chunks, at((1, 42, 2))), planks);
            assert_eq!(read_block(&chunks, at((2, 42, 2))), planks);
            assert_eq!(
                read_block(&chunks, at((1, 42, 3))),
                if want_south { south_torch } else { 0 },
                "south attempt, seed {seed}"
            );
            assert_eq!(
                read_block(&chunks, at((1, 42, 1))),
                if want_south { 0 } else { north_torch },
                "north attempt, seed {seed}"
            );
            assert_eq!(after, expected_after);
        }
    }

    /// Sturdy neighbours are counted in face order until the requested total is met; a
    /// neighbour outside the writable box never counts, however sturdy it is.
    #[test]
    fn sturdy_neighbour_count_stops_at_the_requested_total() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state_named("minecraft:stone");
        let reached = |blocks: &[((i32, i32, i32), u16)], at: (i32, i32, i32), required: usize| {
            let piece = corridor_piece(BoundingBox::new(0, 0, 0, 0, 0, 0), None);
            let mut seen = false;
            with_blocks(crate::plains_biome_id(), blocks, |level| {
                seen = piece.sturdy_neighbour_quota_met(level, &chunk_box(), at, required);
            });
            seen
        };
        assert!(reached(
            &[((5, 49, 5), stone), ((5, 51, 5), stone)],
            (5, 50, 5),
            2
        ));
        assert!(!reached(&[((5, 49, 5), stone)], (5, 50, 5), 2));
        assert!(!reached(
            &[((5, 49, 5), stone), ((5, 51, 5), stone)],
            (5, 50, 5),
            3
        ));
        // The last two faces in the table still count when they complete the total.
        assert!(reached(
            &[((4, 50, 5), stone), ((6, 50, 5), stone)],
            (5, 50, 5),
            2
        ));
        // East of the chunk edge is outside the writable box: not counted.
        assert!(!reached(&[((16, 50, 5), stone)], (15, 50, 5), 1));
        assert!(reached(
            &[((16, 50, 5), stone), ((14, 50, 5), stone)],
            (15, 50, 5),
            1
        ));
    }

    /// A floor plank is laid only at an interior position whose block has no sturdy top.
    #[test]
    fn floor_plank_needs_an_interior_non_sturdy_top() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let planks = known().oak.planks;
        let stone = state_named("minecraft:stone");
        // (piece floor height, block laid first, block expected afterwards)
        for (floor_y, first, want) in [(30, 0, planks), (30, stone, stone), (250, 0, 0)] {
            let mut chunks = FxHashMap::default();
            let centre = ChunkPos::new(0, 0);
            chunks.insert(
                centre,
                ProtoChunk::new(generator.terrain_chunk(centre, dimension)),
            );
            let env = generator.structure_env();
            let fallback = |x: i32, y: i32, z: i32| env.noise_biome(x, y, z);
            let mut level = FeatureLevel::new(&mut chunks, centre, 0, 63, &fallback);
            let target = BlockPos::new(1, floor_y - 1, 7);
            level.set_block(target, first, UPDATE_CLIENTS);
            let piece = corridor_piece(
                BoundingBox::new(0, floor_y, 0, 2, floor_y + 2, 9),
                Some(Direction::North),
            );
            piece.lay_floor_plank_where_open(&mut level, &chunk_box(), planks, (1, -1, 2));
            assert_eq!(read_block(&chunks, target), want, "floor_y {floor_y}");
        }
    }

    /// Liquid on any face of the grown, chunk-clipped box (or a blocking biome at its
    /// centre) disqualifies the spot; liquid inside the box or just outside it does not.
    #[test]
    fn disqualified_location_scans_all_clipped_faces_and_the_centre_biome() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let water = state_named("minecraft:water");
        let plains = crate::plains_biome_id();
        let disqualified = |bbox: BoundingBox, blocks: &[((i32, i32, i32), u16)], biome: u32| {
            let piece = corridor_piece(bbox, None);
            let mut seen = false;
            with_blocks(biome, blocks, |level| {
                seen = piece.location_is_unsuitable(level, &chunk_box());
            });
            seen
        };
        let bbox = BoundingBox::new(2, 10, 2, 5, 13, 5);
        assert!(!disqualified(bbox, &[], plains));
        for face_pos in [
            (3, 9, 3),
            (3, 14, 3),
            (3, 11, 1),
            (3, 11, 6),
            (1, 11, 3),
            (6, 11, 3),
        ] {
            assert!(
                disqualified(bbox, &[(face_pos, water)], plains),
                "face {face_pos:?}"
            );
        }
        assert!(!disqualified(bbox, &[((3, 11, 3), water)], plains));
        assert!(!disqualified(bbox, &[((3, 8, 3), water)], plains));
        // The grown box is clipped to the writable chunk: liquid past the edge is unseen,
        // liquid on the clipped face plane still counts.
        let edge = BoundingBox::new(12, 10, 12, 15, 13, 15);
        assert!(!disqualified(edge, &[((16, 11, 13), water)], plains));
        assert!(disqualified(edge, &[((15, 11, 13), water)], plains));
        // A blocking biome at the centre disqualifies on its own.
        let blocking = *blocking_biomes().first().expect("blocking biomes listed");
        assert!(disqualified(bbox, &[], blocking));
    }

    /// The room carve runs main box, then entrance boxes, then the upper dome: the main box
    /// stops at the room top, an entrance carves exactly its height span, and the dome
    /// starts four above the room bottom.
    #[test]
    fn room_carves_keep_main_entrance_and_dome_bounds() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state_named("minecraft:stone");
        let air = known().cave_air;
        let at = |pos: (i32, i32, i32)| BlockPos::new(pos.0, pos.1, pos.2);
        let fill = |chunks: &FxHashMap<ChunkPos, ProtoChunk>, pos: (i32, i32, i32)| {
            assert_eq!(read_block(chunks, at(pos)), air, "carved {pos:?}");
        };
        let keep = |chunks: &FxHashMap<ChunkPos, ProtoChunk>, pos: (i32, i32, i32)| {
            assert_eq!(read_block(chunks, at(pos)), stone, "kept {pos:?}");
        };
        let preset: [((i32, i32, i32), u16); 7] = [
            ((3, 31, 3), stone),
            ((3, 33, 3), stone),
            ((3, 34, 3), stone),
            ((0, 35, 0), stone),
            ((0, 36, 0), stone),
            ((0, 39, 0), stone),
            ((3, 30, 3), stone),
        ];
        let room = room_piece(
            BoundingBox::new(0, 30, 0, 7, 39, 7),
            vec![BoundingBox::new(0, 30, 0, 1, 38, 1)],
        );
        let chunks = with_blocks(crate::plains_biome_id(), &preset, |level| {
            room.carve_room_interior(level, &chunk_box());
        });
        fill(&chunks, (3, 31, 3));
        fill(&chunks, (3, 33, 3));
        fill(&chunks, (3, 34, 3));
        fill(&chunks, (0, 36, 0));
        keep(&chunks, (0, 35, 0));
        keep(&chunks, (0, 39, 0));
        keep(&chunks, (3, 30, 3));
        // A short room: the main carve is capped at the room top and the dome never starts.
        let short = room_piece(BoundingBox::new(0, 30, 0, 7, 31, 7), Vec::new());
        let preset: [((i32, i32, i32), u16); 2] = [((3, 31, 3), stone), ((3, 32, 3), stone)];
        let chunks = with_blocks(crate::plains_biome_id(), &preset, |level| {
            short.carve_room_interior(level, &chunk_box());
        });
        fill(&chunks, (3, 31, 3));
        keep(&chunks, (3, 32, 3));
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
