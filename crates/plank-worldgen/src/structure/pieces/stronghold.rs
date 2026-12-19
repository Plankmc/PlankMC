//! Strongholds (`StrongholdStructure`, `StrongholdPieces`): the weighted piece recursion from
//! a spiral staircase start, the portal room and libraries.
//!
//! # Generation
//!
//! The start chunk's large-feature random is reseeded with `seed + tries` for every attempt.
//! An attempt places the start staircase (a random horizontal facing, with its foot at block
//! 2, 2 of the chunk at y 64) and grows the stronghold from it:
//!
//! * the start imposes a five-way crossing as its first child;
//! * a piece adds children through its small doors (forward, left, right). Each child is drawn
//!   from the weight table below, by weight, at most five times; a draw fails when the type
//!   cannot be placed at that depth, repeats the previous type, or its box collides with a
//!   placed piece or reaches y 10 or lower (a failed draw falls through to the next types of
//!   the table, like vanilla's loop). When every draw fails, a filler corridor of one to three
//!   blocks joins the door to the piece in front of it, if any;
//! * children deeper than 50, or more than 112 blocks from the start on x or z, are dropped;
//! * pending pieces are expanded in random order (a random index into the pending list).
//!
//! The attempt ends by moving every piece below sea level (`moveBelowSeaLevel` with an offset
//! of 10). Attempts repeat until one holds a portal room.
//!
//! | Piece | Weight | Most placed | Extra rule |
//! |---|---|---|---|
//! | straight | 40 | any | |
//! | prison hall | 5 | 5 | |
//! | left turn | 20 | any | |
//! | right turn | 20 | any | |
//! | room crossing | 10 | 6 | |
//! | straight stairs down | 5 | 5 | |
//! | stairs down | 5 | 5 | |
//! | five crossing | 5 | 4 | |
//! | chest corridor | 5 | 4 | |
//! | library | 10 | 2 | depth above 4 |
//! | portal room | 20 | 1 | depth above 5 |
//!
//! A type that reaches its count leaves the table; the total weight still counts every type
//! left, and the table is exhausted once no capped type is left under its cap.
//!
//! # Post-processing
//!
//! Walls are drawn with the random stone brick selector (20% cracked, 30% mossy, 5% infested,
//! the rest plain; cave air inside). The portal room has twelve end portal frames, each with
//! an eye at 10%, and the portal itself when all twelve have one, plus a silverfish spawner.
//! Libraries, room crossings of type 2 and chest corridors get chests with a loot table and a
//! seed drawn from the decoration random.
//!
//! # Terrain
//!
//! Strongholds use the `bury` terrain adaptation. Their pieces are not jigsaw pieces, so the
//! beardifier sees each one as a rigid box with ground level delta 0.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::feature::level::{FeatureLevel, UPDATE_CLIENTS};
use crate::random::Random;
use crate::structure::bbox::BoundingBox;
use crate::structure::piece::make_bounding_box;
use crate::structure::types::random_horizontal;
use crate::structure::{
    BlockSelector, GenerationContext, GenerationStub, Piece, PieceExt, PieceHeader, PiecesBuilder,
    PostProcessContext, StructureError, StructureGenerator, StructureType,
};

/// `BuiltInLootTables.STRONGHOLD_CORRIDOR`.
const LOOT_CORRIDOR: &str = "minecraft:chests/stronghold_corridor";
/// `BuiltInLootTables.STRONGHOLD_CROSSING`.
const LOOT_CROSSING: &str = "minecraft:chests/stronghold_crossing";
/// `BuiltInLootTables.STRONGHOLD_LIBRARY`.
const LOOT_LIBRARY: &str = "minecraft:chests/stronghold_library";

/// `MAX_DEPTH`: children of deeper pieces are not generated.
const MAX_DEPTH: i32 = 50;
/// How far (x or z) from the start's corner a child's foot may be.
const MAX_REACH: i32 = 112;
/// `LOWEST_Y_POSITION`: a piece box must start above this y.
const LOWEST_Y: i32 = 10;
/// `MAGIC_START_Y`: the start staircase's bottom before the stronghold is moved down.
const START_Y: i32 = 64;

/// The generator of a structure of type `kind` configured by the structure entry
/// `config`.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the signature every family generator shares"
)]
pub(crate) fn generator(
    _kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok(Some(Arc::new(StrongholdGenerator)))
}

/// `StrongholdStructure`: the start is the start chunk's corner (only its biome is checked)
/// and the pieces come from [`generate_pieces`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StrongholdGenerator;

impl StructureGenerator for StrongholdGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let chunk = context.chunk;
        Some(GenerationStub {
            position: BlockPos::new(chunk.x * 16, 0, chunk.z * 16),
            generator: Box::new(generate_pieces),
        })
    }
}

/// `StrongholdStructure.generatePieces`: attempts with the large-feature random of
/// `seed + tries` until one holds a portal room.
pub fn generate_pieces(builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>) {
    let chunk = context.chunk;
    let heights = context.env.heights;
    let mut tries: i64 = 0;
    loop {
        builder.clear();
        context.random =
            crate::structure::large_feature_random(context.env.seed.wrapping_add(tries), chunk);
        tries += 1;
        let random = &mut context.random;
        let start = StrongholdPiece::start(random, chunk.x * 16 + 2, chunk.z * 16 + 2);
        let mut state = GenState::new(start.header.bbox);
        builder.add(Box::new(start));
        state.add_children(builder, random, 0);
        while !state.pending.is_empty() {
            let pick = random.next_int_bounded(i32::try_from(state.pending.len()).unwrap_or(1));
            let index = state.pending.remove(usize::try_from(pick).unwrap_or(0));
            state.add_children(builder, random, index);
        }
        builder.move_below_sea_level(heights.sea_level, heights.min_y, random, 10);
        if !builder.is_empty() && state.portal_room {
            return;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Piece model

/// `StrongholdPiece.SmallDoorType`: what fills a piece's entry door.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SmallDoor {
    /// `OPENING`: a 3×3 hole.
    #[default]
    Opening,
    /// `WOOD_DOOR`: an oak door in a stone brick frame.
    WoodDoor,
    /// `GRATES`: iron bars around a 1×2 hole.
    Grates,
    /// `IRON_DOOR`: an iron door with a button on each side.
    IronDoor,
}

impl SmallDoor {
    /// The enum constant name the `EntryDoor` tag stores.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Opening => "OPENING",
            Self::WoodDoor => "WOOD_DOOR",
            Self::Grates => "GRATES",
            Self::IronDoor => "IRON_DOOR",
        }
    }

    /// `randomSmallDoor`: openings 2 in 5, each door kind 1 in 5.
    fn random(random: &mut Random) -> Self {
        match random.next_int_bounded(5) {
            2 => Self::WoodDoor,
            3 => Self::Grates,
            4 => Self::IronDoor,
            _ => Self::Opening,
        }
    }
}

/// The piece types and their own fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    /// `StartPiece`: the spiral staircase the stronghold grows from (`Source` set).
    Start,
    /// `StairsDown`: a spiral staircase (`Source` clear).
    StairsDown,
    /// `Straight`: a corridor with optional side doors.
    Straight {
        /// `Left`.
        left: bool,
        /// `Right`.
        right: bool,
    },
    /// `PrisonHall`: a corridor with two cells.
    PrisonHall,
    /// `LeftTurn`.
    LeftTurn,
    /// `RightTurn`.
    RightTurn,
    /// `RoomCrossing`: a room with four doors and one of five centrepieces.
    RoomCrossing {
        /// `Type` (0 to 4).
        kind: i32,
    },
    /// `StraightStairsDown`: a straight staircase.
    StraightStairsDown,
    /// `FiveCrossing`: a two-level crossing.
    FiveCrossing {
        /// `leftLow`.
        left_low: bool,
        /// `leftHigh`.
        left_high: bool,
        /// `rightLow`.
        right_low: bool,
        /// `rightHigh`.
        right_high: bool,
    },
    /// `ChestCorridor`: a corridor with a chest on a slab altar.
    ChestCorridor {
        /// `Chest`: the chest was placed.
        has_chest: bool,
    },
    /// `Library`: one or two floors of bookshelves.
    Library {
        /// `Tall`: two floors.
        tall: bool,
    },
    /// `PortalRoom`: the end portal room.
    PortalRoom {
        /// `Mob`: the spawner was placed.
        has_spawner: bool,
    },
    /// `FillerCorridor`: a short corridor joining a door to the piece in front of it.
    FillerCorridor {
        /// `Steps`: its length.
        steps: i32,
    },
}

impl Room {
    /// The structure piece type id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Start => "minecraft:shstart",
            Self::StairsDown => "minecraft:shsd",
            Self::Straight { .. } => "minecraft:shs",
            Self::PrisonHall => "minecraft:shph",
            Self::LeftTurn => "minecraft:shlt",
            Self::RightTurn => "minecraft:shrt",
            Self::RoomCrossing { .. } => "minecraft:shrc",
            Self::StraightStairsDown => "minecraft:shssd",
            Self::FiveCrossing { .. } => "minecraft:sh5c",
            Self::ChestCorridor { .. } => "minecraft:shcc",
            Self::Library { .. } => "minecraft:shli",
            Self::PortalRoom { .. } => "minecraft:shpr",
            Self::FillerCorridor { .. } => "minecraft:shfc",
        }
    }
}

/// One stronghold piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrongholdPiece {
    /// The common fields.
    pub header: PieceHeader,
    /// `entryDoor`.
    pub entry_door: SmallDoor,
    /// The type and its fields.
    pub room: Room,
}

impl StrongholdPiece {
    fn new(room: Room, depth: i32, bbox: BoundingBox, direction: Direction) -> Self {
        let mut header = PieceHeader::new(room.id(), depth, bbox);
        header.set_orientation(Some(direction));
        Self {
            header,
            entry_door: SmallDoor::Opening,
            room,
        }
    }

    /// `StartPiece(random, west, north)`.
    fn start(random: &mut Random, west: i32, north: i32) -> Self {
        let direction = random_horizontal(random);
        let bbox = make_bounding_box(west, START_Y, north, direction, 5, 11, 5);
        Self::new(Room::Start, 0, bbox, direction)
    }
}

impl Piece for StrongholdPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let mut ctx = Ctx {
            level: &mut *context.level,
            random: &mut *context.random,
            chunk_box: context.chunk_box,
        };
        match self.room {
            Room::Start | Room::StairsDown => self.post_stairs_down(&mut ctx),
            Room::Straight { left, right } => self.post_straight(&mut ctx, left, right),
            Room::PrisonHall => self.post_prison_hall(&mut ctx),
            Room::LeftTurn => self.post_turn(&mut ctx, true),
            Room::RightTurn => self.post_turn(&mut ctx, false),
            Room::RoomCrossing { kind } => self.post_room_crossing(&mut ctx, kind),
            Room::StraightStairsDown => self.post_straight_stairs_down(&mut ctx),
            Room::FiveCrossing { .. } => self.post_five_crossing(&mut ctx),
            Room::ChestCorridor { .. } => self.post_chest_corridor(&mut ctx),
            Room::Library { tall } => self.post_library(&mut ctx, tall),
            Room::PortalRoom { .. } => self.post_portal_room(&mut ctx),
            Room::FillerCorridor { steps } => self.post_filler_corridor(&mut ctx, steps),
        }
    }

    fn save(&self, tag: &mut Compound) {
        tag.insert("EntryDoor", self.entry_door.name());
        match self.room {
            Room::Start => {
                tag.insert("Source", true);
            }
            Room::StairsDown => {
                tag.insert("Source", false);
            }
            Room::Straight { left, right } => {
                tag.insert("Left", left);
                tag.insert("Right", right);
            }
            Room::RoomCrossing { kind } => {
                tag.insert("Type", kind);
            }
            Room::FiveCrossing {
                left_low,
                left_high,
                right_low,
                right_high,
            } => {
                tag.insert("leftLow", left_low);
                tag.insert("leftHigh", left_high);
                tag.insert("rightLow", right_low);
                tag.insert("rightHigh", right_high);
            }
            Room::ChestCorridor { has_chest } => {
                tag.insert("Chest", has_chest);
            }
            Room::Library { tall } => {
                tag.insert("Tall", tall);
            }
            Room::PortalRoom { has_spawner } => {
                tag.insert("Mob", has_spawner);
            }
            Room::FillerCorridor { steps } => {
                tag.insert("Steps", steps);
            }
            Room::PrisonHall | Room::LeftTurn | Room::RightTurn | Room::StraightStairsDown => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Generation

/// The piece types the weight table draws from (`PieceWeight.pieceClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Straight,
    PrisonHall,
    LeftTurn,
    RightTurn,
    RoomCrossing,
    StraightStairsDown,
    StairsDown,
    FiveCrossing,
    ChestCorridor,
    Library,
    PortalRoom,
}

/// `STRONGHOLD_PIECE_WEIGHTS`: type, weight and most placed (0 for no limit).
const WEIGHTS: [(Kind, i32, i32); 11] = [
    (Kind::Straight, 40, 0),
    (Kind::PrisonHall, 5, 5),
    (Kind::LeftTurn, 20, 0),
    (Kind::RightTurn, 20, 0),
    (Kind::RoomCrossing, 10, 6),
    (Kind::StraightStairsDown, 5, 5),
    (Kind::StairsDown, 5, 5),
    (Kind::FiveCrossing, 5, 4),
    (Kind::ChestCorridor, 5, 4),
    (Kind::Library, 10, 2),
    (Kind::PortalRoom, 20, 1),
];

/// `PieceWeight`.
#[derive(Debug, Clone, Copy)]
struct Weight {
    kind: Kind,
    value: i32,
    placed: i32,
    max: i32,
}

impl Weight {
    /// Whether this type may still be placed at `nesting`: below its cap, with the
    /// library and portal room reserved for deeper growth.
    const fn allowed_at_depth(&self, nesting: i32) -> bool {
        let below_cap = self.max == 0 || self.placed < self.max;
        match self.kind {
            Kind::Library => below_cap && nesting > 4,
            Kind::PortalRoom => below_cap && nesting > 5,
            _ => below_cap,
        }
    }

    /// Whether this type is still below its placement cap.
    const fn still_below_cap(&self) -> bool {
        self.max == 0 || self.placed < self.max
    }
}

/// The per-attempt state vanilla keeps in statics and on the start piece: the weight table,
/// the imposed next type, the previous type, the portal room flag and the pending pieces
/// (indices into the builder).
#[derive(Debug)]
struct GenState {
    weights: Vec<Weight>,
    total_weight: i32,
    imposed: Option<Kind>,
    previous: Option<Kind>,
    portal_room: bool,
    pending: Vec<usize>,
    start_box: BoundingBox,
}

/// Which door of a piece a child grows from.
#[derive(Debug, Clone, Copy)]
enum Side {
    Forward,
    Left,
    Right,
}

impl GenState {
    /// `resetPieces()`.
    fn new(start_box: BoundingBox) -> Self {
        Self {
            weights: WEIGHTS
                .iter()
                .map(|&(kind, value, max)| Weight {
                    kind,
                    value,
                    placed: 0,
                    max,
                })
                .collect(),
            total_weight: 0,
            imposed: None,
            previous: None,
            portal_room: false,
            pending: Vec::new(),
            start_box,
        }
    }

    /// Recomputes the summed table weight and reports whether a capped type is still
    /// below its cap.
    fn refresh_weight_total(&mut self) -> bool {
        let mut summed = 0;
        for entry in &self.weights {
            summed += entry.value;
        }
        self.total_weight = summed;
        self.weights
            .iter()
            .any(|entry| entry.max > 0 && entry.placed < entry.max)
    }

    /// `addChildren` of the piece at `index` in the builder.
    fn add_children(&mut self, builder: &mut PiecesBuilder, random: &mut Random, index: usize) {
        let Some(piece) = builder
            .pieces
            .get(index)
            .and_then(|piece| piece.downcast_ref::<StrongholdPiece>())
        else {
            return;
        };
        let (parent, room) = (piece.header.clone(), piece.room);
        let orientation = parent.orientation();
        let mut child = |state: &mut Self, side: Side, a: i32, b: i32| {
            state.small_door_child(builder, random, &parent, side, a, b);
        };
        match room {
            Room::Start => {
                self.imposed = Some(Kind::FiveCrossing);
                child(self, Side::Forward, 1, 1);
            }
            Room::StairsDown
            | Room::PrisonHall
            | Room::StraightStairsDown
            | Room::ChestCorridor { .. } => child(self, Side::Forward, 1, 1),
            Room::Straight { left, right } => {
                child(self, Side::Forward, 1, 1);
                if left {
                    child(self, Side::Left, 1, 2);
                }
                if right {
                    child(self, Side::Right, 1, 2);
                }
            }
            Room::LeftTurn | Room::RightTurn => {
                let north_or_east = matches!(orientation, Some(Direction::North | Direction::East));
                let left = matches!(room, Room::LeftTurn) == north_or_east;
                child(self, if left { Side::Left } else { Side::Right }, 1, 1);
            }
            Room::RoomCrossing { .. } => {
                child(self, Side::Forward, 4, 1);
                child(self, Side::Left, 1, 4);
                child(self, Side::Right, 1, 4);
            }
            Room::FiveCrossing {
                left_low,
                left_high,
                right_low,
                right_high,
            } => {
                let (mut z_low, mut z_high) = (3, 5);
                if matches!(orientation, Some(Direction::West | Direction::North)) {
                    z_low = 8 - z_low;
                    z_high = 8 - z_high;
                }
                child(self, Side::Forward, 5, 1);
                if left_low {
                    child(self, Side::Left, z_low, 1);
                }
                if left_high {
                    child(self, Side::Left, z_high, 7);
                }
                if right_low {
                    child(self, Side::Right, z_low, 1);
                }
                if right_high {
                    child(self, Side::Right, z_high, 7);
                }
            }
            Room::PortalRoom { .. } => self.portal_room = true,
            Room::Library { .. } | Room::FillerCorridor { .. } => {}
        }
    }

    /// `generateSmallDoorChildForward/Left/Right`. For the forward door `a` and `b` are the
    /// x and y offsets; for the side doors they are the y and z offsets.
    fn small_door_child(
        &mut self,
        builder: &mut PiecesBuilder,
        random: &mut Random,
        parent: &PieceHeader,
        side: Side,
        first: i32,
        second: i32,
    ) {
        let Some(orientation) = parent.orientation() else {
            return;
        };
        let bbox = parent.bbox;
        let depth = parent.gen_depth;
        let (foot_x, foot_y, foot_z, direction) = match (side, orientation) {
            (Side::Forward, Direction::North) => (
                bbox.min_x + first,
                bbox.min_y + second,
                bbox.min_z - 1,
                orientation,
            ),
            (Side::Forward, Direction::South) => (
                bbox.min_x + first,
                bbox.min_y + second,
                bbox.max_z + 1,
                orientation,
            ),
            (Side::Forward, Direction::West) => (
                bbox.min_x - 1,
                bbox.min_y + second,
                bbox.min_z + first,
                orientation,
            ),
            (Side::Forward, Direction::East) => (
                bbox.max_x + 1,
                bbox.min_y + second,
                bbox.min_z + first,
                orientation,
            ),
            (Side::Left, Direction::North | Direction::South) => (
                bbox.min_x - 1,
                bbox.min_y + first,
                bbox.min_z + second,
                Direction::West,
            ),
            (Side::Left, Direction::West | Direction::East) => (
                bbox.min_x + second,
                bbox.min_y + first,
                bbox.min_z - 1,
                Direction::North,
            ),
            (Side::Right, Direction::North | Direction::South) => (
                bbox.max_x + 1,
                bbox.min_y + first,
                bbox.min_z + second,
                Direction::East,
            ),
            (Side::Right, Direction::West | Direction::East) => (
                bbox.min_x + second,
                bbox.min_y + first,
                bbox.max_z + 1,
                Direction::South,
            ),
            _ => return,
        };
        self.grow_next_piece_from_small_door(
            builder,
            random,
            (foot_x, foot_y, foot_z),
            direction,
            depth,
        );
    }

    /// Grows the next piece beyond a small doorway and, when one is drafted, inserts it
    /// and records it for later expansion.
    ///
    /// Order matters: the depth and reach guards run before any creation draw, and the
    /// pending record follows insertion (its index is the inserted slot).
    fn grow_next_piece_from_small_door(
        &mut self,
        placed_pieces: &mut PiecesBuilder,
        draws: &mut Random,
        doorway: (i32, i32, i32),
        facing: Direction,
        nesting_depth: i32,
    ) {
        if doorway_beyond_limits(&self.start_box, doorway, nesting_depth) {
            return;
        }
        let drafted_piece = self.draft_piece_beyond_small_door(
            placed_pieces,
            draws,
            doorway,
            facing,
            nesting_depth + 1,
        );
        if let Some(fresh_piece) = drafted_piece {
            self.record_inserted_piece(placed_pieces, fresh_piece);
        }
    }

    /// Inserts a drafted piece among the placed pieces, then records its slot as pending
    /// so it is expanded later. Nothing is recorded for a missing piece.
    fn record_inserted_piece(
        &mut self,
        placed_pieces: &mut PiecesBuilder,
        drafted_piece: StrongholdPiece,
    ) {
        placed_pieces.add(Box::new(drafted_piece));
        let inserted_slot = placed_pieces.pieces.len() - 1;
        self.pending.push(inserted_slot);
    }

    /// Drafts the piece grown through the small doorway at `doorway`: a mandated type
    /// first, then weighted draws, then a short connecting corridor.
    ///
    /// Order matters: the mandated type is spent before any weighted draw, at most five
    /// weighted attempts follow, and the connecting corridor is built only after they fail.
    fn draft_piece_beyond_small_door(
        &mut self,
        placed_pieces: &PiecesBuilder,
        draws: &mut Random,
        doorway: (i32, i32, i32),
        facing: Direction,
        nesting_depth: i32,
    ) -> Option<StrongholdPiece> {
        if !self.refresh_weight_total() {
            return None;
        }
        if let Some(mandated_piece) =
            self.draft_mandated_piece(placed_pieces, draws, doorway, facing, nesting_depth)
        {
            return Some(mandated_piece);
        }
        for _attempt in 0..5 {
            if let Some(drafted_piece) =
                self.draft_one_weighted_piece(placed_pieces, draws, doorway, facing, nesting_depth)
            {
                return Some(drafted_piece);
            }
        }
        filler_corridor_at_doorway(placed_pieces, doorway, facing, nesting_depth)
    }

    /// Takes the mandated next type (spent whether or not its box fits) and builds its
    /// piece at the doorway. No weight bookkeeping follows a mandated piece.
    fn draft_mandated_piece(
        &mut self,
        placed_pieces: &PiecesBuilder,
        draws: &mut Random,
        doorway: (i32, i32, i32),
        facing: Direction,
        nesting_depth: i32,
    ) -> Option<StrongholdPiece> {
        let mandated_kind = self.imposed.take()?;
        create_piece(
            mandated_kind,
            placed_pieces,
            draws,
            doorway,
            facing,
            nesting_depth,
        )
    }

    /// One weighted attempt at the doorway: a single selection draw walks the table in
    /// order, subtracting each weight. The first entry that lands below zero is the
    /// selected one; if it may not be placed here or repeats the previous type, the scan
    /// stops. A drafted piece counts, becomes the previous type, and leaves the table
    /// when it reaches its cap.
    fn draft_one_weighted_piece(
        &mut self,
        placed_pieces: &PiecesBuilder,
        draws: &mut Random,
        doorway: (i32, i32, i32),
        facing: Direction,
        nesting_depth: i32,
    ) -> Option<StrongholdPiece> {
        let mut remaining = draws.next_int_bounded(self.total_weight);
        for slot in 0..self.weights.len() {
            let entry = self.weights[slot];
            remaining -= entry.value;
            if remaining >= 0 {
                continue;
            }
            if !entry.allowed_at_depth(nesting_depth) || Some(entry.kind) == self.previous {
                break;
            }
            let Some(drafted_piece) = create_piece(
                entry.kind,
                placed_pieces,
                draws,
                doorway,
                facing,
                nesting_depth,
            ) else {
                continue;
            };
            self.weights[slot].placed += 1;
            self.previous = Some(entry.kind);
            if !self.weights[slot].still_below_cap() {
                self.weights.remove(slot);
            }
            return Some(drafted_piece);
        }
        None
    }
}

/// The short corridor joining a doorway to the piece ahead of it, when that box sits
/// above the floor limit; its step count is its span along the facing axis.
fn filler_corridor_at_doorway(
    placed_pieces: &PiecesBuilder,
    doorway: (i32, i32, i32),
    facing: Direction,
    nesting_depth: i32,
) -> Option<StrongholdPiece> {
    let corridor_box = filler_box(placed_pieces, doorway, facing)?;
    (corridor_box.min_y > 1).then(|| {
        let span_steps = match facing {
            Direction::North | Direction::South => corridor_box.z_span(),
            _ => corridor_box.x_span(),
        };
        StrongholdPiece::new(
            Room::FillerCorridor { steps: span_steps },
            nesting_depth,
            corridor_box,
            facing,
        )
    })
}

/// Whether a doorway at `nesting_depth` lies beyond the growth limits: deeper than the
/// cap, or more than the reach from the start corner on either horizontal axis.
fn doorway_beyond_limits(
    start_corner: &BoundingBox,
    doorway: (i32, i32, i32),
    nesting_depth: i32,
) -> bool {
    let sideways_gap = (doorway.0 - start_corner.min_x).abs();
    let along_gap = (doorway.2 - start_corner.min_z).abs();
    nesting_depth > MAX_DEPTH || sideways_gap > MAX_REACH || along_gap > MAX_REACH
}

/// `isOkBox` and no collision with a placed piece.
fn fits(builder: &PiecesBuilder, bbox: &BoundingBox) -> bool {
    bbox.min_y > LOWEST_Y && builder.find_collision(bbox).is_none()
}

/// `findAndCreatePieceFactory`: the piece of type `kind` at the door, or `None` when its box
/// does not fit. The constructors draw the entry door, then their own fields.
fn create_piece(
    kind: Kind,
    builder: &PiecesBuilder,
    random: &mut Random,
    (x, y, z): (i32, i32, i32),
    direction: Direction,
    depth: i32,
) -> Option<StrongholdPiece> {
    let orient = |ox: i32, oy: i32, width: i32, height: i32, length: i32| {
        BoundingBox::orient_box(x, y, z, ox, oy, 0, width, height, length, direction)
    };
    let bbox = match kind {
        Kind::Straight | Kind::ChestCorridor => orient(-1, -1, 5, 5, 7),
        Kind::PrisonHall => orient(-1, -1, 9, 5, 11),
        Kind::LeftTurn | Kind::RightTurn => orient(-1, -1, 5, 5, 5),
        Kind::RoomCrossing => orient(-4, -1, 11, 7, 11),
        Kind::StraightStairsDown => orient(-1, -7, 5, 11, 8),
        Kind::StairsDown => orient(-1, -7, 5, 11, 5),
        Kind::FiveCrossing => orient(-4, -3, 10, 9, 11),
        Kind::Library => {
            let tall = orient(-4, -1, 14, 11, 15);
            if fits(builder, &tall) {
                tall
            } else {
                orient(-4, -1, 14, 6, 15)
            }
        }
        Kind::PortalRoom => orient(-4, -1, 11, 8, 16),
    };
    if !fits(builder, &bbox) {
        return None;
    }
    if kind == Kind::PortalRoom {
        let room = Room::PortalRoom { has_spawner: false };
        return Some(StrongholdPiece::new(room, depth, bbox, direction));
    }
    let entry_door = SmallDoor::random(random);
    let room = match kind {
        Kind::Straight => {
            let left = random.next_int_bounded(2) == 0;
            let right = random.next_int_bounded(2) == 0;
            Room::Straight { left, right }
        }
        Kind::PrisonHall => Room::PrisonHall,
        Kind::LeftTurn => Room::LeftTurn,
        Kind::RightTurn => Room::RightTurn,
        Kind::RoomCrossing => Room::RoomCrossing {
            kind: random.next_int_bounded(5),
        },
        Kind::StraightStairsDown => Room::StraightStairsDown,
        Kind::StairsDown => Room::StairsDown,
        Kind::FiveCrossing => {
            let left_low = random.next_boolean();
            let left_high = random.next_boolean();
            let right_low = random.next_boolean();
            let right_high = random.next_int_bounded(3) > 0;
            Room::FiveCrossing {
                left_low,
                left_high,
                right_low,
                right_high,
            }
        }
        Kind::ChestCorridor => Room::ChestCorridor { has_chest: false },
        Kind::Library | Kind::PortalRoom => Room::Library {
            tall: bbox.y_span() > 6,
        },
    };
    let mut piece = StrongholdPiece::new(room, depth, bbox, direction);
    piece.entry_door = entry_door;
    Some(piece)
}

/// `FillerCorridor.findPieceBox`: when a door faces a piece at the same floor height within
/// four blocks, the corridor up to it (one to three blocks long).
fn filler_box(
    builder: &PiecesBuilder,
    (x, y, z): (i32, i32, i32),
    direction: Direction,
) -> Option<BoundingBox> {
    let orient = |length: i32| BoundingBox::orient_box(x, y, z, -1, -1, 0, 5, 5, length, direction);
    let probe = orient(4);
    let collision = builder.find_collision(&probe)?.bbox();
    if collision.min_y == probe.min_y {
        for length in (1..=2).rev() {
            if !collision.intersects(&orient(length)) {
                return Some(orient(length + 1));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Post-processing

/// The arguments every block write of a piece takes.
struct Ctx<'c, 'a> {
    level: &'c mut FeatureLevel<'a>,
    random: &'c mut Random,
    chunk_box: BoundingBox,
}

/// `SmoothStoneSelector`: random stone bricks on the edge, cave air inside.
struct SmoothStoneSelector;

impl BlockSelector for SmoothStoneSelector {
    fn next(&mut self, random: &mut Random, _x: i32, _y: i32, _z: i32, edge: bool) -> u16 {
        let s = states();
        if !edge {
            return s.cave_air;
        }
        let selection = random.next_float();
        if selection < 0.2 {
            s.cracked_stone_bricks
        } else if selection < 0.5 {
            s.mossy_stone_bricks
        } else if selection < 0.55 {
            s.infested_stone_bricks
        } else {
            s.stone_bricks
        }
    }
}

type Pos = (i32, i32, i32);

impl StrongholdPiece {
    /// `placeBlock`.
    fn put(&self, c: &mut Ctx<'_, '_>, state: u16, x: i32, y: i32, z: i32) {
        self.place_block(c.level, state, x, y, z, &c.chunk_box);
    }

    /// `generateBox` with one state for edge and fill, air included.
    fn fill(&self, c: &mut Ctx<'_, '_>, from: Pos, to: Pos, state: u16) {
        self.generate_box(c.level, &c.chunk_box, from, to, state, state, false);
    }

    /// `generateBox` with the smooth stone selector.
    fn stones(&self, c: &mut Ctx<'_, '_>, from: Pos, to: Pos, skip_air: bool) {
        self.generate_box_with(
            c.level,
            &c.chunk_box,
            from,
            to,
            skip_air,
            c.random,
            &mut SmoothStoneSelector,
        );
    }

    /// `createChest` at a local position.
    fn chest(&self, c: &mut Ctx<'_, '_>, x: i32, y: i32, z: i32, loot_table: &str) {
        self.create_chest(c.level, &c.chunk_box, c.random, x, y, z, loot_table);
    }

    /// `generateSmallDoor`.
    #[allow(clippy::many_single_char_names, reason = "piece-local coordinates")]
    fn small_door(&self, c: &mut Ctx<'_, '_>, door: SmallDoor, x: i32, y: i32, z: i32) {
        let s = states();
        match door {
            SmallDoor::Opening => {
                self.fill(c, (x, y, z), (x + 2, y + 2, z), s.cave_air);
            }
            SmallDoor::WoodDoor | SmallDoor::IronDoor => {
                for (dx, dy) in [(0, 0), (0, 1), (0, 2), (1, 2), (2, 2), (2, 1), (2, 0)] {
                    self.put(c, s.stone_bricks, x + dx, y + dy, z);
                }
                let (lower, upper) = if door == SmallDoor::WoodDoor {
                    (s.oak_door, s.oak_door_upper)
                } else {
                    (s.iron_door, s.iron_door_upper)
                };
                self.put(c, lower, x + 1, y, z);
                self.put(c, upper, x + 1, y + 1, z);
                if door == SmallDoor::IronDoor {
                    self.put(c, s.button_north, x + 2, y + 1, z + 1);
                    self.put(c, s.button_south, x + 2, y + 1, z - 1);
                }
            }
            SmallDoor::Grates => {
                self.put(c, s.cave_air, x + 1, y, z);
                self.put(c, s.cave_air, x + 1, y + 1, z);
                self.put(c, s.bars_w, x, y, z);
                self.put(c, s.bars_w, x, y + 1, z);
                self.put(c, s.bars_we, x, y + 2, z);
                self.put(c, s.bars_we, x + 1, y + 2, z);
                self.put(c, s.bars_we, x + 2, y + 2, z);
                self.put(c, s.bars_e, x + 2, y + 1, z);
                self.put(c, s.bars_e, x + 2, y, z);
            }
        }
    }

    fn post_stairs_down(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.stones(c, (0, 0, 0), (4, 10, 4), true);
        self.small_door(c, self.entry_door, 1, 7, 0);
        self.small_door(c, SmallDoor::Opening, 1, 1, 4);
        let (bricks, slab) = (s.stone_bricks, s.smooth_stone_slab);
        for (state, x, y, z) in [
            (bricks, 2, 6, 1),
            (bricks, 1, 5, 1),
            (slab, 1, 6, 1),
            (bricks, 1, 5, 2),
            (bricks, 1, 4, 3),
            (slab, 1, 5, 3),
            (bricks, 2, 4, 3),
            (bricks, 3, 3, 3),
            (slab, 3, 4, 3),
            (bricks, 3, 3, 2),
            (bricks, 3, 2, 1),
            (slab, 3, 3, 1),
            (bricks, 2, 2, 1),
            (bricks, 1, 1, 1),
            (slab, 1, 2, 1),
            (bricks, 1, 1, 2),
            (slab, 1, 1, 3),
        ] {
            self.put(c, state, x, y, z);
        }
    }

    fn post_straight(&self, c: &mut Ctx<'_, '_>, left: bool, right: bool) {
        let s = states();
        self.stones(c, (0, 0, 0), (4, 4, 6), true);
        self.small_door(c, self.entry_door, 1, 1, 0);
        self.small_door(c, SmallDoor::Opening, 1, 1, 6);
        for (x, z, torch) in [
            (1, 1, s.wall_torch_east),
            (3, 1, s.wall_torch_west),
            (1, 5, s.wall_torch_east),
            (3, 5, s.wall_torch_west),
        ] {
            self.maybe_generate_block(c.level, &c.chunk_box, c.random, 0.1, x, 2, z, torch);
        }
        if left {
            self.fill(c, (0, 1, 2), (0, 3, 4), s.cave_air);
        }
        if right {
            self.fill(c, (4, 1, 2), (4, 3, 4), s.cave_air);
        }
    }

    fn post_prison_hall(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.stones(c, (0, 0, 0), (8, 4, 10), true);
        self.small_door(c, self.entry_door, 1, 1, 0);
        self.fill(c, (1, 1, 10), (3, 3, 10), s.cave_air);
        for z in [1, 3, 7, 9] {
            self.stones(c, (4, 1, z), (4, 3, z), false);
        }
        for y in 1..=3 {
            self.put(c, s.bars_ns, 4, y, 4);
            self.put(c, s.bars_nse, 4, y, 5);
            self.put(c, s.bars_ns, 4, y, 6);
            self.put(c, s.bars_we, 5, y, 5);
            self.put(c, s.bars_we, 6, y, 5);
            self.put(c, s.bars_we, 7, y, 5);
        }
        self.put(c, s.bars_ns, 4, 3, 2);
        self.put(c, s.bars_ns, 4, 3, 8);
        self.put(c, s.iron_door_west, 4, 1, 2);
        self.put(c, s.iron_door_west_upper, 4, 2, 2);
        self.put(c, s.iron_door_west, 4, 1, 8);
        self.put(c, s.iron_door_west_upper, 4, 2, 8);
    }

    /// Left and right turns: the side opening follows the turn and the orientation.
    fn post_turn(&self, c: &mut Ctx<'_, '_>, left_turn: bool) {
        let s = states();
        self.stones(c, (0, 0, 0), (4, 4, 4), true);
        self.small_door(c, self.entry_door, 1, 1, 0);
        let north_or_east = matches!(
            self.header.orientation(),
            Some(Direction::North | Direction::East)
        );
        let x = if left_turn == north_or_east { 0 } else { 4 };
        self.fill(c, (x, 1, 1), (x, 3, 3), s.cave_air);
    }

    fn post_room_crossing(&self, c: &mut Ctx<'_, '_>, kind: i32) {
        let s = states();
        self.stones(c, (0, 0, 0), (10, 6, 10), true);
        self.small_door(c, self.entry_door, 4, 1, 0);
        self.fill(c, (4, 1, 10), (6, 3, 10), s.cave_air);
        self.fill(c, (0, 1, 4), (0, 3, 6), s.cave_air);
        self.fill(c, (10, 1, 4), (10, 3, 6), s.cave_air);
        match kind {
            0 => {
                self.put(c, s.stone_bricks, 5, 1, 5);
                self.put(c, s.stone_bricks, 5, 2, 5);
                self.put(c, s.stone_bricks, 5, 3, 5);
                self.put(c, s.wall_torch_west, 4, 3, 5);
                self.put(c, s.wall_torch_east, 6, 3, 5);
                self.put(c, s.wall_torch_south, 5, 3, 4);
                self.put(c, s.wall_torch_north, 5, 3, 6);
                for (x, z) in [
                    (4, 4),
                    (4, 5),
                    (4, 6),
                    (6, 4),
                    (6, 5),
                    (6, 6),
                    (5, 4),
                    (5, 6),
                ] {
                    self.put(c, s.smooth_stone_slab, x, 1, z);
                }
            }
            1 => {
                for i in 0..5 {
                    self.put(c, s.stone_bricks, 3, 1, 3 + i);
                    self.put(c, s.stone_bricks, 7, 1, 3 + i);
                    self.put(c, s.stone_bricks, 3 + i, 1, 3);
                    self.put(c, s.stone_bricks, 3 + i, 1, 7);
                }
                self.put(c, s.stone_bricks, 5, 1, 5);
                self.put(c, s.stone_bricks, 5, 2, 5);
                self.put(c, s.stone_bricks, 5, 3, 5);
                self.put(c, s.water, 5, 4, 5);
            }
            2 => self.room_crossing_library(c),
            _ => {}
        }
    }

    /// The type 2 room crossing: a cobblestone pillar room with a plank gallery and a chest.
    fn room_crossing_library(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        let cobble = s.cobblestone;
        for z in 1..=9 {
            self.put(c, cobble, 1, 3, z);
            self.put(c, cobble, 9, 3, z);
        }
        for x in 1..=9 {
            self.put(c, cobble, x, 3, 1);
            self.put(c, cobble, x, 3, 9);
        }
        for (x, y, z) in [
            (5, 1, 4),
            (5, 1, 6),
            (5, 3, 4),
            (5, 3, 6),
            (4, 1, 5),
            (6, 1, 5),
            (4, 3, 5),
            (6, 3, 5),
        ] {
            self.put(c, cobble, x, y, z);
        }
        for y in 1..=3 {
            self.put(c, cobble, 4, y, 4);
            self.put(c, cobble, 6, y, 4);
            self.put(c, cobble, 4, y, 6);
            self.put(c, cobble, 6, y, 6);
        }
        self.put(c, s.wall_torch, 5, 3, 5);
        for z in 2..=8 {
            self.put(c, s.oak_planks, 2, 3, z);
            self.put(c, s.oak_planks, 3, 3, z);
            if z <= 3 || z >= 7 {
                self.put(c, s.oak_planks, 4, 3, z);
                self.put(c, s.oak_planks, 5, 3, z);
                self.put(c, s.oak_planks, 6, 3, z);
            }
            self.put(c, s.oak_planks, 7, 3, z);
            self.put(c, s.oak_planks, 8, 3, z);
        }
        self.put(c, s.ladder_west, 9, 1, 3);
        self.put(c, s.ladder_west, 9, 2, 3);
        self.put(c, s.ladder_west, 9, 3, 3);
        self.chest(c, 3, 4, 8, LOOT_CROSSING);
    }

    fn post_straight_stairs_down(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.stones(c, (0, 0, 0), (4, 10, 7), true);
        self.small_door(c, self.entry_door, 1, 7, 0);
        self.small_door(c, SmallDoor::Opening, 1, 1, 7);
        for i in 0..6 {
            for x in 1..=3 {
                self.put(c, s.cobblestone_stairs_south, x, 6 - i, 1 + i);
            }
            if i < 5 {
                for x in 1..=3 {
                    self.put(c, s.stone_bricks, x, 5 - i, 1 + i);
                }
            }
        }
    }

    fn post_five_crossing(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        let Room::FiveCrossing {
            left_low,
            left_high,
            right_low,
            right_high,
        } = self.room
        else {
            return;
        };
        self.stones(c, (0, 0, 0), (9, 8, 10), true);
        self.small_door(c, self.entry_door, 4, 3, 0);
        if left_low {
            self.fill(c, (0, 3, 1), (0, 5, 3), s.cave_air);
        }
        if right_low {
            self.fill(c, (9, 3, 1), (9, 5, 3), s.cave_air);
        }
        if left_high {
            self.fill(c, (0, 5, 7), (0, 7, 9), s.cave_air);
        }
        if right_high {
            self.fill(c, (9, 5, 7), (9, 7, 9), s.cave_air);
        }
        self.fill(c, (5, 1, 10), (7, 3, 10), s.cave_air);
        self.stones(c, (1, 2, 1), (8, 2, 6), false);
        self.stones(c, (4, 1, 5), (4, 4, 9), false);
        self.stones(c, (8, 1, 5), (8, 4, 9), false);
        self.stones(c, (1, 4, 7), (3, 4, 9), false);
        self.stones(c, (1, 3, 5), (3, 3, 6), false);
        self.fill(c, (1, 3, 4), (3, 3, 4), s.smooth_stone_slab);
        self.fill(c, (1, 4, 6), (3, 4, 6), s.smooth_stone_slab);
        self.stones(c, (5, 1, 7), (7, 1, 8), false);
        self.fill(c, (5, 1, 9), (7, 1, 9), s.smooth_stone_slab);
        self.fill(c, (5, 2, 7), (7, 2, 7), s.smooth_stone_slab);
        self.fill(c, (4, 5, 7), (4, 5, 9), s.smooth_stone_slab);
        self.fill(c, (8, 5, 7), (8, 5, 9), s.smooth_stone_slab);
        self.fill(c, (5, 5, 7), (7, 5, 9), s.smooth_stone_slab_double);
        self.put(c, s.wall_torch_south, 6, 5, 6);
    }

    fn post_chest_corridor(&mut self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.stones(c, (0, 0, 0), (4, 4, 6), true);
        self.small_door(c, self.entry_door, 1, 1, 0);
        self.small_door(c, SmallDoor::Opening, 1, 1, 6);
        self.fill(c, (3, 1, 2), (3, 1, 4), s.stone_bricks);
        self.put(c, s.stone_brick_slab, 3, 1, 1);
        self.put(c, s.stone_brick_slab, 3, 1, 5);
        self.put(c, s.stone_brick_slab, 3, 2, 2);
        self.put(c, s.stone_brick_slab, 3, 2, 4);
        for z in 2..=4 {
            self.put(c, s.stone_brick_slab, 2, 1, z);
        }
        let inside = c.chunk_box.is_inside(self.header.world_pos(3, 2, 3));
        if let Room::ChestCorridor { has_chest } = &mut self.room
            && !*has_chest
            && inside
        {
            *has_chest = true;
            self.chest(c, 3, 2, 3, LOOT_CORRIDOR);
        }
    }

    fn post_library(&self, c: &mut Ctx<'_, '_>, tall: bool) {
        let s = states();
        let height = if tall { 11 } else { 6 };
        self.stones(c, (0, 0, 0), (13, height - 1, 14), true);
        self.small_door(c, self.entry_door, 4, 1, 0);
        self.generate_maybe_box(
            c.level,
            &c.chunk_box,
            c.random,
            0.07,
            (2, 1, 1),
            (11, 4, 13),
            s.cobweb,
            s.cobweb,
            false,
            false,
        );
        for d in 1..=13 {
            if (d - 1) % 4 == 0 {
                self.fill(c, (1, 1, d), (1, 4, d), s.oak_planks);
                self.fill(c, (12, 1, d), (12, 4, d), s.oak_planks);
                self.put(c, s.wall_torch_east, 2, 3, d);
                self.put(c, s.wall_torch_west, 11, 3, d);
                if tall {
                    self.fill(c, (1, 6, d), (1, 9, d), s.oak_planks);
                    self.fill(c, (12, 6, d), (12, 9, d), s.oak_planks);
                }
            } else {
                self.fill(c, (1, 1, d), (1, 4, d), s.bookshelf);
                self.fill(c, (12, 1, d), (12, 4, d), s.bookshelf);
                if tall {
                    self.fill(c, (1, 6, d), (1, 9, d), s.bookshelf);
                    self.fill(c, (12, 6, d), (12, 9, d), s.bookshelf);
                }
            }
        }
        for d in (3..12).step_by(2) {
            self.fill(c, (3, 1, d), (4, 3, d), s.bookshelf);
            self.fill(c, (6, 1, d), (7, 3, d), s.bookshelf);
            self.fill(c, (9, 1, d), (10, 3, d), s.bookshelf);
        }
        if tall {
            self.library_gallery(c);
        }
        self.chest(c, 3, 3, 5, LOOT_LIBRARY);
        if tall {
            self.put(c, s.cave_air, 12, 9, 1);
            self.chest(c, 12, 8, 1, LOOT_LIBRARY);
        }
    }

    /// The upper floor of a tall library: the plank gallery, its fence rail, the ladder and
    /// the chandelier.
    fn library_gallery(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.fill(c, (1, 5, 1), (3, 5, 13), s.oak_planks);
        self.fill(c, (10, 5, 1), (12, 5, 13), s.oak_planks);
        self.fill(c, (4, 5, 1), (9, 5, 2), s.oak_planks);
        self.fill(c, (4, 5, 12), (9, 5, 13), s.oak_planks);
        self.put(c, s.oak_planks, 9, 5, 11);
        self.put(c, s.oak_planks, 8, 5, 11);
        self.put(c, s.oak_planks, 9, 5, 10);
        self.fill(c, (3, 6, 3), (3, 6, 11), s.fence_ns);
        self.fill(c, (10, 6, 3), (10, 6, 9), s.fence_ns);
        self.fill(c, (4, 6, 2), (9, 6, 2), s.fence_we);
        self.fill(c, (4, 6, 12), (7, 6, 12), s.fence_we);
        self.put(c, s.fence_ne, 3, 6, 2);
        self.put(c, s.fence_se, 3, 6, 12);
        self.put(c, s.fence_nw, 10, 6, 2);
        for i in 0..=2 {
            self.put(c, s.fence_sw, 8 + i, 6, 12 - i);
            if i != 2 {
                self.put(c, s.fence_ne, 8 + i, 6, 11 - i);
            }
        }
        for y in 1..=7 {
            self.put(c, s.ladder_south, 10, y, 13);
        }
        self.put(c, s.fence_e, 6, 9, 7);
        self.put(c, s.fence_w, 7, 9, 7);
        self.put(c, s.fence_e, 6, 8, 7);
        self.put(c, s.fence_w, 7, 8, 7);
        self.put(c, s.fence_nswe, 6, 7, 7);
        self.put(c, s.fence_nswe, 7, 7, 7);
        self.put(c, s.fence_e, 5, 7, 7);
        self.put(c, s.fence_w, 8, 7, 7);
        self.put(c, s.fence_ne, 6, 7, 6);
        self.put(c, s.fence_se, 6, 7, 8);
        self.put(c, s.fence_nw, 7, 7, 6);
        self.put(c, s.fence_sw, 7, 7, 8);
        for (x, z) in [(5, 7), (8, 7), (6, 6), (6, 8), (7, 6), (7, 8)] {
            self.put(c, s.torch, x, 8, z);
        }
    }

    fn post_portal_room(&mut self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.stones(c, (0, 0, 0), (10, 7, 15), false);
        self.small_door(c, SmallDoor::Grates, 4, 1, 0);
        self.stones(c, (1, 6, 1), (1, 6, 14), false);
        self.stones(c, (9, 6, 1), (9, 6, 14), false);
        self.stones(c, (2, 6, 1), (8, 6, 2), false);
        self.stones(c, (2, 6, 14), (8, 6, 14), false);
        self.stones(c, (1, 1, 1), (2, 1, 4), false);
        self.stones(c, (8, 1, 1), (9, 1, 4), false);
        self.fill(c, (1, 1, 1), (1, 1, 3), s.lava);
        self.fill(c, (9, 1, 1), (9, 1, 3), s.lava);
        self.stones(c, (3, 1, 8), (7, 1, 12), false);
        self.fill(c, (4, 1, 9), (6, 1, 11), s.lava);
        for z in (3..14).step_by(2) {
            self.fill(c, (0, 3, z), (0, 4, z), s.bars_ns);
            self.fill(c, (10, 3, z), (10, 4, z), s.bars_ns);
        }
        for x in (2..9).step_by(2) {
            self.fill(c, (x, 3, 15), (x, 4, 15), s.bars_we);
        }
        self.stones(c, (4, 1, 5), (6, 1, 7), false);
        self.stones(c, (4, 2, 6), (6, 2, 7), false);
        self.stones(c, (4, 3, 7), (6, 3, 7), false);
        for x in 4..=6 {
            self.put(c, s.stone_brick_stairs_north, x, 1, 4);
            self.put(c, s.stone_brick_stairs_north, x, 2, 5);
            self.put(c, s.stone_brick_stairs_north, x, 3, 6);
        }
        let mut eyes = [false; 12];
        let mut all_eyes = true;
        for eye in &mut eyes {
            *eye = c.random.next_float() > 0.9;
            all_eyes &= *eye;
        }
        // Facing index into `States::frames`: north, south, east, west.
        let frames: [(usize, i32, i32); 12] = [
            (0, 4, 8),
            (0, 5, 8),
            (0, 6, 8),
            (1, 4, 12),
            (1, 5, 12),
            (1, 6, 12),
            (2, 3, 9),
            (2, 3, 10),
            (2, 3, 11),
            (3, 7, 9),
            (3, 7, 10),
            (3, 7, 11),
        ];
        for ((facing, x, z), eye) in frames.into_iter().zip(eyes) {
            self.put(c, s.frames[facing][usize::from(eye)], x, 3, z);
        }
        if all_eyes {
            for z in 9..=11 {
                for x in 4..=6 {
                    self.put(c, s.end_portal, x, 3, z);
                }
            }
        }
        let pos = self.header.world_pos(5, 3, 6);
        if let Room::PortalRoom { has_spawner } = &mut self.room
            && !*has_spawner
            && c.chunk_box.is_inside(pos)
        {
            *has_spawner = true;
            c.level.set_block(pos, s.spawner, UPDATE_CLIENTS);
            set_spawner_mob(c.level, pos, "minecraft:silverfish");
        }
    }

    fn post_filler_corridor(&self, c: &mut Ctx<'_, '_>, steps: i32) {
        let s = states();
        for i in 0..steps {
            for x in 0..=4 {
                self.put(c, s.stone_bricks, x, 0, i);
            }
            for y in 1..=3 {
                self.put(c, s.stone_bricks, 0, y, i);
                self.put(c, s.cave_air, 1, y, i);
                self.put(c, s.cave_air, 2, y, i);
                self.put(c, s.cave_air, 3, y, i);
                self.put(c, s.stone_bricks, 4, y, i);
            }
            for x in 0..=4 {
                self.put(c, s.stone_bricks, x, 4, i);
            }
        }
    }
}

/// `SpawnerBlockEntity.setEntityId(type, random)` on a fresh spawner: the default spawner
/// fields with `SpawnData` naming `mob`. A fresh spawner has no spawn potentials, so no
/// random value is drawn.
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
    nbt.insert("SpawnData", Compound::new().with("entity", entity_tag));
    nbt.insert("SpawnPotentials", Tag::List(Vec::new()));
}

/// The block states the pieces place, resolved once.
struct States {
    stone_bricks: u16,
    cracked_stone_bricks: u16,
    mossy_stone_bricks: u16,
    infested_stone_bricks: u16,
    cave_air: u16,
    stone_brick_slab: u16,
    smooth_stone_slab: u16,
    smooth_stone_slab_double: u16,
    wall_torch: u16,
    wall_torch_north: u16,
    wall_torch_east: u16,
    wall_torch_south: u16,
    wall_torch_west: u16,
    torch: u16,
    oak_planks: u16,
    bookshelf: u16,
    cobweb: u16,
    cobblestone: u16,
    water: u16,
    lava: u16,
    fence_e: u16,
    fence_w: u16,
    fence_ns: u16,
    fence_we: u16,
    fence_ne: u16,
    fence_se: u16,
    fence_nw: u16,
    fence_sw: u16,
    fence_nswe: u16,
    bars_e: u16,
    bars_w: u16,
    bars_ns: u16,
    bars_we: u16,
    bars_nse: u16,
    ladder_south: u16,
    ladder_west: u16,
    oak_door: u16,
    oak_door_upper: u16,
    iron_door: u16,
    iron_door_upper: u16,
    iron_door_west: u16,
    iron_door_west_upper: u16,
    button_north: u16,
    button_south: u16,
    stone_brick_stairs_north: u16,
    cobblestone_stairs_south: u16,
    /// End portal frames by facing (north, south, east, west), then without and with an eye.
    frames: [[u16; 2]; 4],
    end_portal: u16,
    spawner: u16,
}

/// The state of block `name` with `properties` over its default state (0 when unknown).
fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(name)
        .and_then(|block| block.state_with(properties))
        .unwrap_or(0)
}

fn states() -> &'static States {
    static STATES: OnceLock<States> = OnceLock::new();
    STATES.get_or_init(|| {
        let plain = |name: &str| state(name, &[]);
        let facing = |name: &str, direction: &str| state(name, &[("facing", direction)]);
        let fence = |sides: &[&str]| {
            let properties: Vec<(&str, &str)> = sides.iter().map(|side| (*side, "true")).collect();
            state("minecraft:oak_fence", &properties)
        };
        let bars = |sides: &[&str]| {
            let properties: Vec<(&str, &str)> = sides.iter().map(|side| (*side, "true")).collect();
            state("minecraft:iron_bars", &properties)
        };
        let frame = |direction: &str, eye: &str| {
            state(
                "minecraft:end_portal_frame",
                &[("facing", direction), ("eye", eye)],
            )
        };
        let frames = ["north", "south", "east", "west"]
            .map(|direction| [frame(direction, "false"), frame(direction, "true")]);
        States {
            stone_bricks: plain("minecraft:stone_bricks"),
            cracked_stone_bricks: plain("minecraft:cracked_stone_bricks"),
            mossy_stone_bricks: plain("minecraft:mossy_stone_bricks"),
            infested_stone_bricks: plain("minecraft:infested_stone_bricks"),
            cave_air: plain("minecraft:cave_air"),
            stone_brick_slab: plain("minecraft:stone_brick_slab"),
            smooth_stone_slab: plain("minecraft:smooth_stone_slab"),
            smooth_stone_slab_double: state("minecraft:smooth_stone_slab", &[("type", "double")]),
            wall_torch: plain("minecraft:wall_torch"),
            wall_torch_north: facing("minecraft:wall_torch", "north"),
            wall_torch_east: facing("minecraft:wall_torch", "east"),
            wall_torch_south: facing("minecraft:wall_torch", "south"),
            wall_torch_west: facing("minecraft:wall_torch", "west"),
            torch: plain("minecraft:torch"),
            oak_planks: plain("minecraft:oak_planks"),
            bookshelf: plain("minecraft:bookshelf"),
            cobweb: plain("minecraft:cobweb"),
            cobblestone: plain("minecraft:cobblestone"),
            water: plain("minecraft:water"),
            lava: plain("minecraft:lava"),
            fence_e: fence(&["east"]),
            fence_w: fence(&["west"]),
            fence_ns: fence(&["north", "south"]),
            fence_we: fence(&["west", "east"]),
            fence_ne: fence(&["north", "east"]),
            fence_se: fence(&["south", "east"]),
            fence_nw: fence(&["north", "west"]),
            fence_sw: fence(&["south", "west"]),
            fence_nswe: fence(&["north", "south", "west", "east"]),
            bars_e: bars(&["east"]),
            bars_w: bars(&["west"]),
            bars_ns: bars(&["north", "south"]),
            bars_we: bars(&["west", "east"]),
            bars_nse: bars(&["north", "south", "east"]),
            ladder_south: facing("minecraft:ladder", "south"),
            ladder_west: facing("minecraft:ladder", "west"),
            oak_door: plain("minecraft:oak_door"),
            oak_door_upper: state("minecraft:oak_door", &[("half", "upper")]),
            iron_door: plain("minecraft:iron_door"),
            iron_door_upper: state("minecraft:iron_door", &[("half", "upper")]),
            iron_door_west: facing("minecraft:iron_door", "west"),
            iron_door_west_upper: state(
                "minecraft:iron_door",
                &[("facing", "west"), ("half", "upper")],
            ),
            button_north: facing("minecraft:stone_button", "north"),
            button_south: facing("minecraft:stone_button", "south"),
            stone_brick_stairs_north: facing("minecraft:stone_brick_stairs", "north"),
            cobblestone_stairs_south: facing("minecraft:cobblestone_stairs", "south"),
            frames,
            end_portal: plain("minecraft:end_portal"),
            spawner: plain("minecraft:spawner"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::beard::Beardifier;
    use crate::structure::nbt::{piece_tag, start_tag};
    use crate::structure::{StructureStart, TerrainAdaptation};
    use plank_types::ChunkPos;

    /// The oracle's `ST` lines for strongholds (`dev-notes/oracle/data/structure-starts-*`):
    /// start chunk, piece count, start box and the hash of the start's canonical tag.
    const ORACLE: [(i64, i32, i32, usize, [i32; 6], u64); 5] = [
        (
            0,
            -13,
            -106,
            226,
            [-269, -32, -1775, -114, 16, -1617],
            5_565_882_824_462_883_290,
        ),
        (
            0,
            125,
            57,
            107,
            [1943, -17, 831, 2105, 47, 981],
            (-7_514_252_718_921_645_809_i64).cast_unsigned(),
        ),
        (
            0,
            -87,
            71,
            142,
            [-1471, -39, 1069, -1322, 25, 1204],
            2_266_930_907_073_146_668,
        ),
        (
            1_234_567,
            -127,
            -62,
            182,
            [-2134, -9, -1060, -1961, 49, -914],
            (-3_669_851_731_924_506_767_i64).cast_unsigned(),
        ),
        (
            1_234_567,
            88,
            -60,
            142,
            [1346, -9, -1012, 1476, 47, -870],
            6_285_461_028_691_753_835,
        ),
    ];

    /// The oracle's canonical text (`StructureGolden.canon`): sorted bare keys, typed
    /// numbers (floats as raw bits), typed arrays, quoted strings.
    #[allow(clippy::format_push_string, reason = "test helper")]
    fn canon(tag: &Tag) -> String {
        fn string(out: &mut String, text: &str) {
            out.push('"');
            for c in text.chars() {
                if c == '"' || c == '\\' {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        }
        fn array<T: std::fmt::Display>(out: &mut String, kind: &str, values: &[T]) {
            let items: Vec<String> = values.iter().map(ToString::to_string).collect();
            out.push_str(&format!("[{kind};{}]", items.join(",")));
        }
        fn write(out: &mut String, tag: &Tag) {
            match tag {
                Tag::Byte(v) => out.push_str(&format!("{v}b")),
                Tag::Short(v) => out.push_str(&format!("{v}s")),
                Tag::Int(v) => out.push_str(&v.to_string()),
                Tag::Long(v) => out.push_str(&format!("{v}L")),
                Tag::Float(v) => out.push_str(&format!("{:08x}f", v.to_bits())),
                Tag::Double(v) => out.push_str(&format!("{:016x}d", v.to_bits())),
                Tag::ByteArray(values) => array(out, "B", values),
                Tag::IntArray(values) => array(out, "I", values),
                Tag::LongArray(values) => array(out, "L", values),
                Tag::String(text) => string(out, text),
                Tag::List(items) => {
                    out.push('[');
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        write(out, item);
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
                        write(out, value);
                    }
                    out.push('}');
                }
            }
        }
        let mut out = String::new();
        write(&mut out, tag);
        out
    }

    fn generate(generator: &OverworldGenerator, x: i32, z: i32) -> StructureStart {
        let env = generator.structure_env();
        let structure = env.registry.structure("minecraft:stronghold").unwrap();
        structure.generate(&env, ChunkPos::new(x, z), 0)
    }

    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut generators: Vec<(i64, OverworldGenerator)> = Vec::new();
        for (seed, x, z, count, bbox, hash) in ORACLE {
            if !generators.iter().any(|(s, _)| *s == seed) {
                generators.push((seed, OverworldGenerator::new(seed).unwrap()));
            }
            let generator = &generators.iter().find(|(s, _)| *s == seed).unwrap().1;
            let start = generate(generator, x, z);
            assert!(start.is_valid(), "seed {seed} chunk {x} {z}");
            if let Ok(path) = std::env::var("PLANK_STRONGHOLD_OUT") {
                use std::fmt::Write as _;
                let mut text = String::new();
                for (i, piece) in start.pieces.iter().enumerate() {
                    let tag = Tag::Compound(piece_tag(piece.as_ref()));
                    writeln!(text, "PC minecraft:stronghold {x} {z} {i} {}", canon(&tag)).unwrap();
                }
                std::fs::write(format!("{path}-{seed}-{x}-{z}.txt"), text).unwrap();
            }
            assert_eq!(start.pieces.len(), count, "seed {seed} chunk {x} {z}");
            assert_eq!(
                start.bbox().unwrap().to_array(),
                bbox,
                "seed {seed} chunk {x} {z}"
            );
            let tag = Tag::Compound(start_tag(&start));
            assert_eq!(
                crate::structure::nbt::canonical_hash(&tag),
                hash,
                "seed {seed} chunk {x} {z}"
            );
        }
    }

    #[test]
    fn portal_room_places_frames_and_a_silverfish_spawner() {
        use crate::feature::level::ProtoChunk;
        use rustc_hash::FxHashMap;
        plank_mojang::testing::install_templates().expect("official server jar");

        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let mut start = generate(&generator, -13, -106);
        let index = start
            .pieces
            .iter()
            .position(|piece| matches!(piece.header().kind, "minecraft:shpr"))
            .unwrap();
        let spawner_pos = start.pieces[index]
            .downcast_ref::<StrongholdPiece>()
            .unwrap()
            .header
            .world_pos(5, 3, 6);
        let center = ChunkPos::new(spawner_pos.x >> 4, spawner_pos.z >> 4);
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                chunks.insert(
                    pos,
                    ProtoChunk::new(generator.terrain_chunk(pos, dimension)),
                );
            }
        }
        let fallback = |_: i32, _: i32, _: i32| crate::plains_biome_id();
        let mut level = FeatureLevel::new(&mut chunks, center, 0, env.heights.sea_level, &fallback);
        let mut random = Random::legacy(1);
        let chunk_box = BoundingBox::writable_area(center, env.heights.min_y, env.heights.height);
        let mut context = PostProcessContext {
            level: &mut level,
            env,
            random: &mut random,
            chunk_box,
            chunk: center,
            reference_pos: BlockPos::new(0, 0, 0),
        };
        start.pieces[index].post_process(&mut context);
        let s = states();
        assert_eq!(level.block(spawner_pos), s.spawner);
        let entity = level.block_entity_mut(spawner_pos).unwrap();
        assert_eq!(
            canon(&entity.nbt.get("SpawnData").unwrap().clone()),
            "{entity:{id:\"minecraft:silverfish\"}}"
        );
        let piece = start.pieces[index]
            .downcast_ref::<StrongholdPiece>()
            .unwrap();
        assert_eq!(piece.room, Room::PortalRoom { has_spawner: true });
        let frame_block = plank_data::blocks::block_of_state(s.frames[0][0])
            .unwrap()
            .name;
        let frames = (0..16)
            .flat_map(|z| (0..11).map(move |x| (x, z)))
            .filter(|&(x, z)| {
                let pos = piece.header.world_pos(x, 3, z);
                chunk_box.is_inside(pos)
                    && plank_data::blocks::block_of_state(level.block(pos))
                        .is_some_and(|block| block.name == frame_block)
            })
            .count();
        assert!(frames > 0);
    }

    #[test]
    fn pieces_are_rigid_bury_boxes_for_the_beardifier() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let start = generate(&generator, -13, -106);
        let structure = start.structure.as_ref().unwrap();
        assert_eq!(structure.terrain_adaptation, TerrainAdaptation::Bury);
        let first = start.pieces[0].bbox();
        let chunk = ChunkPos::new(first.min_x >> 4, first.min_z >> 4);
        let beard = Beardifier::for_starts(chunk, [&start]);
        assert!(!beard.rigids().is_empty());
        assert!(beard.junctions().is_empty());
        assert!(beard.rigids().iter().all(|rigid| {
            rigid.adaptation == TerrainAdaptation::Bury && rigid.ground_level_delta == 0
        }));
        assert!(beard.rigids().iter().any(|rigid| rigid.bbox == first));
    }

    #[test]
    fn save_writes_the_entry_door_and_type_fields() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let bbox = BoundingBox::new(0, 20, 0, 4, 24, 6);
        let mut piece = StrongholdPiece::new(
            Room::Straight {
                left: true,
                right: false,
            },
            3,
            bbox,
            Direction::East,
        );
        piece.entry_door = SmallDoor::IronDoor;
        let tag = Tag::Compound(piece_tag(&piece));
        assert_eq!(
            canon(&tag),
            "{BB:[I;0,20,0,4,24,6],EntryDoor:\"IRON_DOOR\",GD:3,Left:1b,O:3,Right:0b,id:\"minecraft:shs\"}"
        );
    }

    #[test]
    fn every_state_resolves() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let s = states();
        for state in [
            s.stone_bricks,
            s.cave_air,
            s.smooth_stone_slab_double,
            s.fence_nswe,
            s.bars_nse,
            s.iron_door_west_upper,
            s.button_south,
            s.cobblestone_stairs_south,
            s.frames[3][1],
            s.end_portal,
            s.spawner,
        ] {
            assert_ne!(state, 0);
        }
        assert_ne!(s.smooth_stone_slab, s.smooth_stone_slab_double);
        assert_ne!(s.frames[0][0], s.frames[0][1]);
    }

    fn doorway_state() -> GenState {
        GenState::new(BoundingBox::new(0, 60, 0, 4, 70, 4))
    }

    fn single_weight(kind: Kind, value: i32, max: i32, placed: i32) -> Weight {
        Weight {
            kind,
            value,
            placed,
            max,
        }
    }

    /// The imposed type is tried before any weighted draw: its creation draws only the
    /// entry door, and a successful imposed piece does not touch the weight bookkeeping
    /// or the previous type.
    #[test]
    fn imposed_piece_precedes_weighted_draws_and_skips_bookkeeping() {
        let mut state = doorway_state();
        state.imposed = Some(Kind::PrisonHall);
        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(7);
        let piece = state
            .draft_piece_beyond_small_door(&builder, &mut draws, (20, 64, 20), Direction::South, 3)
            .expect("imposed prison hall fits the empty builder");
        assert_eq!(piece.room, Room::PrisonHall);
        assert_eq!(piece.header.gen_depth, 3);
        assert_eq!(piece.header.orientation(), Some(Direction::South));
        assert_eq!(piece.header.bbox, BoundingBox::new(19, 63, 20, 27, 67, 30));
        let mut probe = Random::legacy(7);
        let door_draw = probe.next_int_bounded(5);
        let expected_door = match door_draw {
            2 => SmallDoor::WoodDoor,
            3 => SmallDoor::Grates,
            4 => SmallDoor::IronDoor,
            _ => SmallDoor::Opening,
        };
        assert_eq!(piece.entry_door, expected_door);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        assert_eq!(state.imposed, None);
        assert_eq!(state.previous, None);
        assert!(state.weights.iter().all(|weight| weight.placed == 0));
    }

    /// A weighted success counts the placement, records the previous type, and removes
    /// the table entry once it reaches its cap.
    #[test]
    fn weighted_success_counts_records_previous_and_removes_at_cap() {
        let mut state = doorway_state();
        state.weights = vec![single_weight(Kind::PrisonHall, 10, 1, 0)];
        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(11);
        let piece = state
            .draft_piece_beyond_small_door(&builder, &mut draws, (20, 64, 20), Direction::South, 2)
            .expect("the only table entry is selected and fits");
        assert_eq!(piece.room, Room::PrisonHall);
        assert_eq!(state.previous, Some(Kind::PrisonHall));
        assert!(state.weights.is_empty());
        let mut probe = Random::legacy(11);
        probe.next_int_bounded(10);
        probe.next_int_bounded(5);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// A selected type that repeats the previous type, or that the depth rules out,
    /// spends one selection draw per attempt (five attempts) and creates nothing.
    #[test]
    fn repeat_and_depth_gated_selections_break_after_five_draws() {
        for (kind, depth, previous) in [
            (Kind::PrisonHall, 2, Some(Kind::PrisonHall)),
            (Kind::Library, 4, None),
        ] {
            let mut state = doorway_state();
            state.weights = vec![single_weight(kind, 10, 5, 0)];
            state.previous = previous;
            let builder = PiecesBuilder::new();
            let mut draws = Random::legacy(5);
            assert_eq!(
                state.draft_piece_beyond_small_door(
                    &builder,
                    &mut draws,
                    (20, 64, 20),
                    Direction::South,
                    depth
                ),
                None
            );
            assert_eq!(state.weights[0].placed, 0);
            let mut probe = Random::legacy(5);
            for _ in 0..5 {
                probe.next_int_bounded(10);
            }
            assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        }
    }

    /// When every weighted attempt breaks on the repeated type, the filler corridor to
    /// the piece ahead is the fallback, with its length read from the facing axis span.
    #[test]
    fn filler_corridor_follows_exhausted_weighted_attempts() {
        let mut state = doorway_state();
        state.weights = vec![single_weight(Kind::PrisonHall, 10, 5, 0)];
        state.previous = Some(Kind::PrisonHall);
        let mut builder = PiecesBuilder::new();
        builder.add(Box::new(StrongholdPiece::new(
            Room::Straight {
                left: false,
                right: false,
            },
            0,
            BoundingBox::new(19, 63, 23, 23, 67, 23),
            Direction::South,
        )));
        let mut draws = Random::legacy(5);
        let piece = state
            .draft_piece_beyond_small_door(&builder, &mut draws, (20, 64, 20), Direction::South, 2)
            .expect("a filler joins the door to the piece ahead");
        assert_eq!(piece.room, Room::FillerCorridor { steps: 3 });
        assert_eq!(piece.header.bbox, BoundingBox::new(19, 63, 20, 23, 67, 22));
        assert_eq!(piece.header.gen_depth, 2);
        let mut probe = Random::legacy(5);
        for _ in 0..5 {
            probe.next_int_bounded(10);
        }
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// A selected type whose box does not fit falls through to the next table entry in
    /// the same scan: the next entry is tried without a new selection draw, and the
    /// failed type is not counted.
    #[test]
    fn failed_creation_falls_through_in_the_same_scan() {
        let seed = (0_i64..200)
            .find(|seed| Random::legacy(*seed).next_int_bounded(20) < 10)
            .expect("a seed whose first selection lands on the first entry");
        let mut state = doorway_state();
        state.weights = vec![
            single_weight(Kind::PortalRoom, 10, 1, 0),
            single_weight(Kind::PrisonHall, 10, 5, 0),
        ];
        let mut builder = PiecesBuilder::new();
        builder.add(Box::new(StrongholdPiece::new(
            Room::Straight {
                left: false,
                right: false,
            },
            0,
            BoundingBox::new(-4, 63, 11, 6, 70, 15),
            Direction::South,
        )));
        let mut draws = Random::legacy(seed);
        let piece = state
            .draft_piece_beyond_small_door(&builder, &mut draws, (0, 64, 0), Direction::South, 6)
            .expect("the second entry fits after the first collides");
        assert_eq!(piece.room, Room::PrisonHall);
        assert_eq!(piece.header.bbox, BoundingBox::new(-1, 63, 0, 7, 67, 10));
        assert_eq!(state.weights[0].placed, 0);
        assert_eq!(state.weights[1].placed, 1);
        assert_eq!(state.previous, Some(Kind::PrisonHall));
        let mut probe = Random::legacy(seed);
        probe.next_int_bounded(20);
        let door_draw = probe.next_int_bounded(5);
        let expected_door = match door_draw {
            2 => SmallDoor::WoodDoor,
            3 => SmallDoor::Grates,
            4 => SmallDoor::IronDoor,
            _ => SmallDoor::Opening,
        };
        assert_eq!(piece.entry_door, expected_door);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// The doorway growth guards (depth and reach on both axes) run before any creation
    /// draw and before the imposed type is taken; the inclusive reach boundary grows a
    /// piece at the next depth, inserts it, and only then records it as pending.
    #[test]
    fn doorway_growth_guards_precede_draws_and_pending_follows_insertion() {
        for (foot, depth) in [
            ((20, 64, 20), MAX_DEPTH + 1),
            ((113, 64, 20), 0),
            ((20, 64, -113), 0),
        ] {
            let mut state = doorway_state();
            state.weights = vec![single_weight(Kind::PrisonHall, 10, 5, 0)];
            state.imposed = Some(Kind::Straight);
            let mut builder = PiecesBuilder::new();
            let mut draws = Random::legacy(3);
            state.grow_next_piece_from_small_door(
                &mut builder,
                &mut draws,
                foot,
                Direction::South,
                depth,
            );
            assert!(builder.pieces.is_empty());
            assert!(state.pending.is_empty());
            assert_eq!(state.imposed, Some(Kind::Straight));
            let mut probe = Random::legacy(3);
            assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        }

        let mut state = doorway_state();
        state.weights = vec![single_weight(Kind::PrisonHall, 10, 5, 0)];
        let mut builder = PiecesBuilder::new();
        let mut draws = Random::legacy(3);
        state.grow_next_piece_from_small_door(
            &mut builder,
            &mut draws,
            (112, 64, 0),
            Direction::South,
            0,
        );
        assert_eq!(builder.pieces.len(), 1);
        assert_eq!(state.pending, vec![0]);
        let grown = builder.pieces[0].downcast_ref::<StrongholdPiece>().unwrap();
        assert_eq!(grown.room, Room::PrisonHall);
        assert_eq!(grown.header.gen_depth, 1);
        assert_eq!(grown.header.bbox, BoundingBox::new(111, 63, 0, 119, 67, 10));
        assert_eq!(state.weights[0].placed, 1);
        assert_eq!(state.previous, Some(Kind::PrisonHall));
        let mut probe = Random::legacy(3);
        probe.next_int_bounded(10);
        probe.next_int_bounded(5);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));

        let mut state = doorway_state();
        state.weights = vec![single_weight(Kind::PrisonHall, 10, 5, 0)];
        state.previous = Some(Kind::PrisonHall);
        let mut builder = PiecesBuilder::new();
        let mut draws = Random::legacy(3);
        state.grow_next_piece_from_small_door(
            &mut builder,
            &mut draws,
            (20, 64, 20),
            Direction::South,
            0,
        );
        assert!(builder.pieces.is_empty());
        assert!(state.pending.is_empty());
        let mut probe = Random::legacy(3);
        for _ in 0..5 {
            probe.next_int_bounded(10);
        }
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }
}
