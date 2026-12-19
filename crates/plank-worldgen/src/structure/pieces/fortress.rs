//! Nether fortresses (`NetherFortressStructure`, `NetherFortressPieces`): bridges and the
//! castle grown from a bridge crossing, with blaze spawners, nether wart and loot chests.
//!
//! # Generation
//!
//! The start is a bridge crossing (19×10×19, a random horizontal facing) with its corner at
//! block 2, 2 of the start chunk and its bottom at y 64; only the biome at the start chunk's
//! corner at y 64 is checked. Pieces grow through their exits (forward, left, right), each
//! exit drawing a child from one of two weight tables: bridge exits from the bridge table,
//! castle exits from the castle table. A child is drawn by weight at most five times; a draw
//! fails when the type reached its count, or when it repeats the previous type (shared by both
//! tables) without being allowed in a row. A failed placement falls through to the next types
//! of the table, like vanilla's loop. When every draw fails, or the generation depth passed 30,
//! or no capped type is left under its cap, the exit gets a bridge end filler if it fits.
//! Boxes fit when their bottom is above y 10 and they hit no placed piece. Exits more than 112
//! blocks (x or z) from the start's corner only build a filler, which is then dropped (vanilla
//! creates it, drawing its seed, and never adds it). Pending pieces are expanded in random
//! order (a random index into the pending list). Finally every piece moves so that the
//! fortress lies between y 48 and 70 (`moveInsideHeights`).
//!
//! | Table | Piece | Weight | Most placed | In a row |
//! |---|---|---|---|---|
//! | bridge | straight bridge | 30 | any | yes |
//! | bridge | bridge crossing | 10 | 4 | |
//! | bridge | room crossing | 10 | 4 | |
//! | bridge | stairs room | 10 | 3 | |
//! | bridge | monster throne | 5 | 2 | |
//! | bridge | castle entrance | 5 | 1 | |
//! | castle | small corridor | 25 | any | yes |
//! | castle | small corridor crossing | 15 | 5 | |
//! | castle | small corridor right turn | 5 | 10 | |
//! | castle | small corridor left turn | 5 | 10 | |
//! | castle | corridor stairs | 10 | 3 | yes |
//! | castle | corridor T balcony | 7 | 2 | |
//! | castle | stalk room | 5 | 2 | |
//!
//! A type that reaches its count leaves its table.
//!
//! # Post-processing
//!
//! Pieces are nether bricks, nether brick fences and stairs, with brick columns filled down
//! from below each floor through air and liquids. The monster throne places one blaze spawner;
//! a third of the corridor turns hold a `nether_bridge` chest, its loot seed drawn from the
//! decoration random; stalk rooms grow nether wart on soul sand; the castle entrance has a lava
//! well. The fortress reads none of the generator's heights: its start, height range and
//! columns are fixed or bounded by the level.
//!
//! # Terrain
//!
//! Fortresses have no terrain adaptation.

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
    GenerationContext, GenerationStub, Piece, PieceExt, PieceHeader, PiecesBuilder,
    PostProcessContext, StructureError, StructureGenerator, StructureType,
};

/// `BuiltInLootTables.NETHER_BRIDGE`.
const LOOT_NETHER_BRIDGE: &str = "minecraft:chests/nether_bridge";

/// `MAX_DEPTH`: no weighted child is drawn deeper than this.
const MAX_DEPTH: i32 = 30;
/// How far (x or z) from the start's corner a child's foot may be.
const MAX_REACH: i32 = 112;
/// `LOWEST_Y_POSITION`: a piece box must start above this y.
const LOWEST_Y: i32 = 10;
/// `MAGIC_START_Y`: the start's bottom before the fortress is moved.
const START_Y: i32 = 64;
/// The range `moveInsideHeights` moves the fortress into.
const HEIGHT_RANGE: (i32, i32) = (48, 70);

/// The generator of a structure of type `kind` (fortress). The type has no fields beyond the
/// common structure settings.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the signature every family generator shares"
)]
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok((kind == StructureType::Fortress)
        .then(|| Arc::new(FortressGenerator) as Arc<dyn StructureGenerator>))
}

/// `NetherFortressStructure`: the start is the start chunk's corner at y 64 (only its biome is
/// checked) and the pieces come from [`generate_pieces`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FortressGenerator;

impl StructureGenerator for FortressGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let chunk = context.chunk;
        Some(GenerationStub {
            position: BlockPos::new(chunk.x * 16, START_Y, chunk.z * 16),
            generator: Box::new(generate_pieces),
        })
    }
}

/// `NetherFortressStructure.generatePieces`: the start crossing, its children, the pending
/// pieces in random order, then the move into y 48 to 70.
pub fn generate_pieces(builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>) {
    let chunk = context.chunk;
    let random = &mut context.random;
    let start = FortressPiece::start(random, chunk.x * 16 + 2, chunk.z * 16 + 2);
    let mut state = GenState::new(start.header.bbox);
    builder.add(Box::new(start));
    state.add_children(builder, random, 0);
    while !state.pending.is_empty() {
        let pick = random.next_int_bounded(i32::try_from(state.pending.len()).unwrap_or(1));
        let index = state.pending.remove(usize::try_from(pick).unwrap_or(0));
        state.add_children(builder, random, index);
    }
    builder.move_inside_heights(random, HEIGHT_RANGE.0, HEIGHT_RANGE.1);
}

// ---------------------------------------------------------------------------------------------
// Piece model

/// The piece types and their own fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    /// `BridgeCrossing`; the start piece is one too (with the same id).
    BridgeCrossing,
    /// `BridgeEndFiller`: a ragged bridge end.
    BridgeEndFiller {
        /// `Seed`: the seed of the piece's own random.
        seed: i32,
    },
    /// `BridgeStraight`.
    BridgeStraight,
    /// `CastleCorridorStairsPiece`.
    CorridorStairs,
    /// `CastleCorridorTBalconyPiece`.
    CorridorTBalcony,
    /// `CastleEntrance`: the entrance hall with the lava well.
    CastleEntrance,
    /// `CastleSmallCorridorCrossingPiece`.
    SmallCorridorCrossing,
    /// `CastleSmallCorridorLeftTurnPiece`.
    SmallCorridorLeftTurn {
        /// `Chest`: the chest is still to be placed.
        needs_chest: bool,
    },
    /// `CastleSmallCorridorPiece`.
    SmallCorridor,
    /// `CastleSmallCorridorRightTurnPiece`.
    SmallCorridorRightTurn {
        /// `Chest`: the chest is still to be placed.
        needs_chest: bool,
    },
    /// `CastleStalkRoom`: the nether wart room.
    StalkRoom,
    /// `MonsterThrone`: the blaze spawner balcony.
    MonsterThrone {
        /// `Mob`: the spawner was placed.
        has_spawner: bool,
    },
    /// `RoomCrossing`.
    RoomCrossing,
    /// `StairsRoom`.
    StairsRoom,
}

impl Room {
    /// The structure piece type id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::BridgeCrossing => "minecraft:nebcr",
            Self::BridgeEndFiller { .. } => "minecraft:nebef",
            Self::BridgeStraight => "minecraft:nebs",
            Self::CorridorStairs => "minecraft:neccs",
            Self::CorridorTBalcony => "minecraft:nectb",
            Self::CastleEntrance => "minecraft:nece",
            Self::SmallCorridorCrossing => "minecraft:nescsc",
            Self::SmallCorridorLeftTurn { .. } => "minecraft:nesclt",
            Self::SmallCorridor => "minecraft:nesc",
            Self::SmallCorridorRightTurn { .. } => "minecraft:nescrt",
            Self::StalkRoom => "minecraft:necsr",
            Self::MonsterThrone { .. } => "minecraft:nemt",
            Self::RoomCrossing => "minecraft:nerc",
            Self::StairsRoom => "minecraft:nesr",
        }
    }
}

/// One fortress piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FortressPiece {
    /// The common fields.
    pub header: PieceHeader,
    /// The type and its fields.
    pub room: Room,
}

impl FortressPiece {
    fn new(room: Room, depth: i32, bbox: BoundingBox, direction: Direction) -> Self {
        let mut header = PieceHeader::new(room.id(), depth, bbox);
        header.set_orientation(Some(direction));
        Self { header, room }
    }

    /// `StartPiece(random, west, north)`: a bridge crossing at y 64.
    fn start(random: &mut Random, west: i32, north: i32) -> Self {
        let direction = random_horizontal(random);
        let bbox = make_bounding_box(west, START_Y, north, direction, 19, 10, 19);
        Self::new(Room::BridgeCrossing, 0, bbox, direction)
    }
}

impl Piece for FortressPiece {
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
            Room::BridgeCrossing => self.post_bridge_crossing(&mut ctx),
            Room::BridgeEndFiller { seed } => self.post_bridge_end_filler(&mut ctx, seed),
            Room::BridgeStraight => self.post_bridge_straight(&mut ctx),
            Room::CorridorStairs => self.post_corridor_stairs(&mut ctx),
            Room::CorridorTBalcony => self.post_corridor_t_balcony(&mut ctx),
            Room::CastleEntrance => self.post_castle_entrance(&mut ctx),
            Room::SmallCorridorCrossing => self.post_small_corridor_crossing(&mut ctx),
            Room::SmallCorridorLeftTurn { .. } => self.post_small_corridor_turn(&mut ctx, true),
            Room::SmallCorridor => self.post_small_corridor(&mut ctx),
            Room::SmallCorridorRightTurn { .. } => self.post_small_corridor_turn(&mut ctx, false),
            Room::StalkRoom => self.post_stalk_room(&mut ctx),
            Room::MonsterThrone { .. } => self.post_monster_throne(&mut ctx),
            Room::RoomCrossing => self.post_room_crossing(&mut ctx),
            Room::StairsRoom => self.post_stairs_room(&mut ctx),
        }
    }

    fn save(&self, tag: &mut Compound) {
        match self.room {
            Room::BridgeEndFiller { seed } => {
                tag.insert("Seed", seed);
            }
            Room::SmallCorridorLeftTurn { needs_chest }
            | Room::SmallCorridorRightTurn { needs_chest } => {
                tag.insert("Chest", needs_chest);
            }
            Room::MonsterThrone { has_spawner } => {
                tag.insert("Mob", has_spawner);
            }
            Room::BridgeCrossing
            | Room::BridgeStraight
            | Room::CorridorStairs
            | Room::CorridorTBalcony
            | Room::CastleEntrance
            | Room::SmallCorridorCrossing
            | Room::SmallCorridor
            | Room::StalkRoom
            | Room::RoomCrossing
            | Room::StairsRoom => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Generation

/// The piece types the weight tables draw from (`PieceWeight.pieceClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    BridgeStraight,
    BridgeCrossing,
    RoomCrossing,
    StairsRoom,
    MonsterThrone,
    CastleEntrance,
    SmallCorridor,
    SmallCorridorCrossing,
    SmallCorridorRightTurn,
    SmallCorridorLeftTurn,
    CorridorStairs,
    CorridorTBalcony,
    StalkRoom,
}

/// `BRIDGE_PIECE_WEIGHTS`: type, weight, most placed (0 for no limit) and allowed in a row.
const BRIDGE_WEIGHTS: [(Kind, i32, i32, bool); 6] = [
    (Kind::BridgeStraight, 30, 0, true),
    (Kind::BridgeCrossing, 10, 4, false),
    (Kind::RoomCrossing, 10, 4, false),
    (Kind::StairsRoom, 10, 3, false),
    (Kind::MonsterThrone, 5, 2, false),
    (Kind::CastleEntrance, 5, 1, false),
];

/// `CASTLE_PIECE_WEIGHTS`.
const CASTLE_WEIGHTS: [(Kind, i32, i32, bool); 7] = [
    (Kind::SmallCorridor, 25, 0, true),
    (Kind::SmallCorridorCrossing, 15, 5, false),
    (Kind::SmallCorridorRightTurn, 5, 10, false),
    (Kind::SmallCorridorLeftTurn, 5, 10, false),
    (Kind::CorridorStairs, 10, 3, true),
    (Kind::CorridorTBalcony, 7, 2, false),
    (Kind::StalkRoom, 5, 2, false),
];

/// `PieceWeight`.
#[derive(Debug, Clone, Copy)]
struct Weight {
    kind: Kind,
    value: i32,
    placed: i32,
    max: i32,
    in_row: bool,
}

impl Weight {
    /// `doPlace(depth)` and `isValid()` (the same test).
    const fn has_room(&self) -> bool {
        self.max == 0 || self.placed < self.max
    }
}

fn weights(table: &[(Kind, i32, i32, bool)]) -> Vec<Weight> {
    table
        .iter()
        .map(|&(kind, value, max, in_row)| Weight {
            kind,
            value,
            placed: 0,
            max,
            in_row,
        })
        .collect()
}

/// The state vanilla keeps on the start piece: both weight tables, the previous type and the
/// pending pieces (indices into the builder).
#[derive(Debug)]
struct GenState {
    bridge: Vec<Weight>,
    castle: Vec<Weight>,
    previous: Option<Kind>,
    pending: Vec<usize>,
    start_box: BoundingBox,
}

/// Which exit of a piece a child grows from.
#[derive(Debug, Clone, Copy)]
enum Side {
    Forward,
    Left,
    Right,
}

impl GenState {
    fn new(start_box: BoundingBox) -> Self {
        Self {
            bridge: weights(&BRIDGE_WEIGHTS),
            castle: weights(&CASTLE_WEIGHTS),
            previous: None,
            pending: Vec::new(),
            start_box,
        }
    }

    /// `addChildren` of the piece at `index` in the builder.
    fn add_children(&mut self, builder: &mut PiecesBuilder, random: &mut Random, index: usize) {
        let Some(piece) = builder
            .pieces
            .get(index)
            .and_then(|piece| piece.downcast_ref::<FortressPiece>())
        else {
            return;
        };
        let (parent, room) = (piece.header.clone(), piece.room);
        let mut child =
            |state: &mut Self, random: &mut Random, side: Side, a: i32, b: i32, castle: bool| {
                state.child(builder, random, &parent, side, (a, b), castle);
            };
        match room {
            Room::BridgeCrossing => {
                child(self, random, Side::Forward, 8, 3, false);
                child(self, random, Side::Left, 3, 8, false);
                child(self, random, Side::Right, 3, 8, false);
            }
            Room::BridgeStraight => child(self, random, Side::Forward, 1, 3, false),
            Room::CorridorStairs | Room::SmallCorridor => {
                child(self, random, Side::Forward, 1, 0, true);
            }
            Room::CorridorTBalcony => {
                let z = if matches!(
                    parent.orientation(),
                    Some(Direction::West | Direction::North)
                ) {
                    5
                } else {
                    1
                };
                let castle = random.next_int_bounded(8) > 0;
                child(self, random, Side::Left, 0, z, castle);
                let castle = random.next_int_bounded(8) > 0;
                child(self, random, Side::Right, 0, z, castle);
            }
            Room::CastleEntrance => child(self, random, Side::Forward, 5, 3, true),
            Room::SmallCorridorCrossing => {
                child(self, random, Side::Forward, 1, 0, true);
                child(self, random, Side::Left, 0, 1, true);
                child(self, random, Side::Right, 0, 1, true);
            }
            Room::SmallCorridorLeftTurn { .. } => child(self, random, Side::Left, 0, 1, true),
            Room::SmallCorridorRightTurn { .. } => child(self, random, Side::Right, 0, 1, true),
            Room::StalkRoom => {
                child(self, random, Side::Forward, 5, 3, true);
                child(self, random, Side::Forward, 5, 11, true);
            }
            Room::RoomCrossing => {
                child(self, random, Side::Forward, 2, 0, false);
                child(self, random, Side::Left, 0, 2, false);
                child(self, random, Side::Right, 0, 2, false);
            }
            Room::StairsRoom => child(self, random, Side::Right, 6, 2, false),
            Room::BridgeEndFiller { .. } | Room::MonsterThrone { .. } => {}
        }
    }

    /// `generateChildForward/Left/Right`. For the forward exit the offsets are x and y; for
    /// the side exits they are y and z.
    fn child(
        &mut self,
        builder: &mut PiecesBuilder,
        random: &mut Random,
        parent: &PieceHeader,
        side: Side,
        (first, second): (i32, i32),
        castle: bool,
    ) {
        let Some(orientation) = parent.orientation() else {
            return;
        };
        let bbox = parent.bbox;
        let (foot, direction) = match (side, orientation) {
            (Side::Forward, Direction::North) => (
                (bbox.min_x + first, bbox.min_y + second, bbox.min_z - 1),
                orientation,
            ),
            (Side::Forward, Direction::South) => (
                (bbox.min_x + first, bbox.min_y + second, bbox.max_z + 1),
                orientation,
            ),
            (Side::Forward, Direction::West) => (
                (bbox.min_x - 1, bbox.min_y + second, bbox.min_z + first),
                orientation,
            ),
            (Side::Forward, Direction::East) => (
                (bbox.max_x + 1, bbox.min_y + second, bbox.min_z + first),
                orientation,
            ),
            (Side::Left, Direction::North | Direction::South) => (
                (bbox.min_x - 1, bbox.min_y + first, bbox.min_z + second),
                Direction::West,
            ),
            (Side::Left, Direction::West | Direction::East) => (
                (bbox.min_x + second, bbox.min_y + first, bbox.min_z - 1),
                Direction::North,
            ),
            (Side::Right, Direction::North | Direction::South) => (
                (bbox.max_x + 1, bbox.min_y + first, bbox.min_z + second),
                Direction::East,
            ),
            (Side::Right, Direction::West | Direction::East) => (
                (bbox.min_x + second, bbox.min_y + first, bbox.max_z + 1),
                Direction::South,
            ),
            _ => return,
        };
        self.grow_piece_from_exit(builder, random, foot, direction, parent.gen_depth, castle);
    }

    /// Grows a piece from an exit foot within reach of the start, inserts it, and
    /// records it for later expansion. Beyond reach only a filler is created and
    /// dropped.
    ///
    /// Order matters: the reach test is inclusive on both axes, the drafted piece is
    /// grown at the next depth, insertion precedes the pending record, and beyond
    /// reach the discarded filler's seed draw is still spent.
    fn grow_piece_from_exit(
        &mut self,
        placed_pieces: &mut PiecesBuilder,
        draws: &mut Random,
        exit_foot: (i32, i32, i32),
        facing: Direction,
        nesting_depth: i32,
        castle_side: bool,
    ) {
        if exit_beyond_reach(&self.start_box, exit_foot) {
            let _discarded_filler =
                end_filler_beyond_exit(placed_pieces, draws, exit_foot, facing, nesting_depth);
            return;
        }
        let drafted_piece = self.draft_weighted_piece_at_exit(
            placed_pieces,
            draws,
            exit_foot,
            facing,
            nesting_depth + 1,
            castle_side,
        );
        if let Some(fresh_piece) = drafted_piece {
            self.record_inserted_piece(placed_pieces, fresh_piece);
        }
    }

    /// Inserts a drafted piece among the placed pieces, then records its slot as pending
    /// so it is expanded later.
    fn record_inserted_piece(
        &mut self,
        placed_pieces: &mut PiecesBuilder,
        drafted_piece: FortressPiece,
    ) {
        placed_pieces.add(Box::new(drafted_piece));
        let inserted_slot = placed_pieces.pieces.len() - 1;
        self.pending.push(inserted_slot);
    }

    /// The weight table an exit draws from: the castle table for a castle exit, the
    /// bridge table otherwise.
    fn table_for_exit_side(&mut self, castle_side: bool) -> &mut Vec<Weight> {
        if castle_side {
            &mut self.castle
        } else {
            &mut self.bridge
        }
    }

    /// Drafts the piece grown from an exit foot: up to five weighted draws from the
    /// exit side's table, then the bridge end filler.
    ///
    /// Order matters: the attempt guard runs before any draw, each attempt spends one
    /// selection draw, and the filler is built only after the attempts exhaust.
    fn draft_weighted_piece_at_exit(
        &mut self,
        placed_pieces: &PiecesBuilder,
        draws: &mut Random,
        exit_foot: (i32, i32, i32),
        facing: Direction,
        nesting_depth: i32,
        castle_side: bool,
    ) -> Option<FortressPiece> {
        let previous_kind = self.previous;
        let chosen_table = self.table_for_exit_side(castle_side);
        let summed_weight: i32 = chosen_table.iter().map(|entry| entry.value).sum();
        let capped_room_left = chosen_table
            .iter()
            .any(|entry| entry.max > 0 && entry.placed < entry.max);
        if capped_room_left && summed_weight > 0 && nesting_depth <= MAX_DEPTH {
            let scan = ExitTableScan {
                placed_pieces,
                exit_foot,
                facing,
                nesting_depth,
                previous_kind,
            };
            for _attempt in 0..5 {
                if let Some((chosen_kind, drafted_piece)) =
                    scan_weight_table_once(chosen_table, &scan, draws, summed_weight)
                {
                    self.previous = Some(chosen_kind);
                    return Some(drafted_piece);
                }
            }
        }
        end_filler_beyond_exit(placed_pieces, draws, exit_foot, facing, nesting_depth)
    }
}

/// The fixed surroundings of one weighted scan of an exit table.
struct ExitTableScan<'a> {
    placed_pieces: &'a PiecesBuilder,
    exit_foot: (i32, i32, i32),
    facing: Direction,
    nesting_depth: i32,
    previous_kind: Option<Kind>,
}

/// One weighted attempt over `chosen_table`: a single selection draw walks the entries
/// in table order, subtracting each weight. The first entry landing below zero is the
/// selected one; if it has no room left, or repeats the previous kind without being
/// allowed in a row, the scan stops. A created piece is counted and its entry leaves
/// the table at its cap; the caller records the returned kind as the previous type.
fn scan_weight_table_once(
    chosen_table: &mut Vec<Weight>,
    scan: &ExitTableScan<'_>,
    draws: &mut Random,
    summed_weight: i32,
) -> Option<(Kind, FortressPiece)> {
    let mut remaining = draws.next_int_bounded(summed_weight);
    for slot in 0..chosen_table.len() {
        let entry = chosen_table[slot];
        remaining -= entry.value;
        if remaining >= 0 {
            continue;
        }
        if !entry.has_room() || (Some(entry.kind) == scan.previous_kind && !entry.in_row) {
            break;
        }
        let Some(drafted_piece) = create_piece(
            entry.kind,
            scan.placed_pieces,
            draws,
            scan.exit_foot,
            scan.facing,
            scan.nesting_depth,
        ) else {
            continue;
        };
        chosen_table[slot].placed += 1;
        if !chosen_table[slot].has_room() {
            chosen_table.remove(slot);
        }
        return Some((entry.kind, drafted_piece));
    }
    None
}

/// Whether an exit foot lies more than the reach from the start corner on either
/// horizontal axis (the boundary itself is within reach).
fn exit_beyond_reach(start_corner: &BoundingBox, exit_foot: (i32, i32, i32)) -> bool {
    let sideways_gap = (exit_foot.0 - start_corner.min_x).abs();
    let along_gap = (exit_foot.2 - start_corner.min_z).abs();
    sideways_gap > MAX_REACH || along_gap > MAX_REACH
}

/// `isOkBox` and no collision with a placed piece.
fn fits(builder: &PiecesBuilder, bbox: &BoundingBox) -> bool {
    bbox.min_y > LOWEST_Y && builder.find_collision(bbox).is_none()
}

/// The oriented box of the bridge end filler beyond an exit foot, before any fit test.
fn end_filler_box(exit_foot: (i32, i32, i32), facing: Direction) -> BoundingBox {
    let (foot_x, foot_y, foot_z) = exit_foot;
    BoundingBox::orient_box(foot_x, foot_y, foot_z, -1, -3, 0, 5, 10, 8, facing)
}

/// The bridge end filler piece at an exit foot, when its box fits among the placed pieces.
///
/// Order matters: the box is oriented before any test, and its seed is drawn only on
/// the fitting path, before the piece is built with the given depth and facing.
fn end_filler_beyond_exit(
    placed_pieces: &PiecesBuilder,
    draws: &mut Random,
    exit_foot: (i32, i32, i32),
    facing: Direction,
    nesting_depth: i32,
) -> Option<FortressPiece> {
    let filler_box = end_filler_box(exit_foot, facing);
    if !fits(placed_pieces, &filler_box) {
        return None;
    }
    let filler_seed = draws.next_int();
    Some(FortressPiece::new(
        Room::BridgeEndFiller { seed: filler_seed },
        nesting_depth,
        filler_box,
        facing,
    ))
}

/// `findAndCreateBridgePieceFactory`: the piece of type `kind` at the exit, or `None` when its
/// box does not fit. The corridor turns draw whether they hold a chest.
fn create_piece(
    kind: Kind,
    builder: &PiecesBuilder,
    random: &mut Random,
    (x, y, z): (i32, i32, i32),
    direction: Direction,
    depth: i32,
) -> Option<FortressPiece> {
    let orient = |ox: i32, oy: i32, width: i32, height: i32, length: i32| {
        BoundingBox::orient_box(x, y, z, ox, oy, 0, width, height, length, direction)
    };
    let bbox = match kind {
        Kind::BridgeStraight => orient(-1, -3, 5, 10, 19),
        Kind::BridgeCrossing => orient(-8, -3, 19, 10, 19),
        Kind::RoomCrossing => orient(-2, 0, 7, 9, 7),
        Kind::StairsRoom => orient(-2, 0, 7, 11, 7),
        Kind::MonsterThrone => orient(-2, 0, 7, 8, 9),
        Kind::CastleEntrance | Kind::StalkRoom => orient(-5, -3, 13, 14, 13),
        Kind::SmallCorridor
        | Kind::SmallCorridorCrossing
        | Kind::SmallCorridorRightTurn
        | Kind::SmallCorridorLeftTurn => orient(-1, 0, 5, 7, 5),
        Kind::CorridorStairs => orient(-1, -7, 5, 14, 10),
        Kind::CorridorTBalcony => orient(-3, 0, 9, 7, 9),
    };
    if !fits(builder, &bbox) {
        return None;
    }
    let room = match kind {
        Kind::BridgeStraight => Room::BridgeStraight,
        Kind::BridgeCrossing => Room::BridgeCrossing,
        Kind::RoomCrossing => Room::RoomCrossing,
        Kind::StairsRoom => Room::StairsRoom,
        Kind::MonsterThrone => Room::MonsterThrone { has_spawner: false },
        Kind::CastleEntrance => Room::CastleEntrance,
        Kind::StalkRoom => Room::StalkRoom,
        Kind::SmallCorridor => Room::SmallCorridor,
        Kind::SmallCorridorCrossing => Room::SmallCorridorCrossing,
        Kind::SmallCorridorRightTurn => Room::SmallCorridorRightTurn {
            needs_chest: random.next_int_bounded(3) == 0,
        },
        Kind::SmallCorridorLeftTurn => Room::SmallCorridorLeftTurn {
            needs_chest: random.next_int_bounded(3) == 0,
        },
        Kind::CorridorStairs => Room::CorridorStairs,
        Kind::CorridorTBalcony => Room::CorridorTBalcony,
    };
    Some(FortressPiece::new(room, depth, bbox, direction))
}

// ---------------------------------------------------------------------------------------------
// Post-processing

/// The arguments every block write of a piece takes.
struct Ctx<'c, 'a> {
    level: &'c mut FeatureLevel<'a>,
    random: &'c mut Random,
    chunk_box: BoundingBox,
}

/// A box as `[x0, y0, z0, x1, y1, z1]` in piece-local coordinates.
type Cuboid = [i32; 6];

impl FortressPiece {
    /// `placeBlock`.
    fn put(&self, c: &mut Ctx<'_, '_>, state: u16, x: i32, y: i32, z: i32) {
        self.place_block(c.level, state, x, y, z, &c.chunk_box);
    }

    /// `generateBox` with one state for edge and fill, air included.
    fn fill(&self, c: &mut Ctx<'_, '_>, [x0, y0, z0, x1, y1, z1]: Cuboid, state: u16) {
        self.generate_box(
            c.level,
            &c.chunk_box,
            (x0, y0, z0),
            (x1, y1, z1),
            state,
            state,
            false,
        );
    }

    /// Nether brick boxes, in order.
    fn bricks(&self, c: &mut Ctx<'_, '_>, boxes: &[Cuboid]) {
        let bricks = states().bricks;
        for &cuboid in boxes {
            self.fill(c, cuboid, bricks);
        }
    }

    /// An air box.
    fn air(&self, c: &mut Ctx<'_, '_>, cuboid: Cuboid) {
        self.fill(c, cuboid, 0);
    }

    /// `fillColumnDown` of nether bricks from just below the piece at local `(x, z)`.
    fn column(&self, c: &mut Ctx<'_, '_>, x: i32, z: i32) {
        self.fill_column_down(c.level, states().bricks, x, -1, z, &c.chunk_box);
    }

    /// Columns under every `(x, z)` of the rectangle, x outer.
    fn columns(&self, c: &mut Ctx<'_, '_>, (x0, x1): (i32, i32), (z0, z1): (i32, i32)) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                self.column(c, x, z);
            }
        }
    }

    /// The columns under a crossing's four arms: x arms of width `x0..=x1` reaching three
    /// blocks from each end of the `size` long piece, then z arms of `z0..=z1`.
    fn arm_columns(
        &self,
        c: &mut Ctx<'_, '_>,
        size: i32,
        (x0, x1): (i32, i32),
        (z0, z1): (i32, i32),
    ) {
        for x in x0..=x1 {
            for z in 0..=2 {
                self.column(c, x, z);
                self.column(c, x, size - 1 - z);
            }
        }
        for x in 0..=2 {
            for z in z0..=z1 {
                self.column(c, x, z);
                self.column(c, size - 1 - x, z);
            }
        }
    }

    fn post_bridge_crossing(&self, c: &mut Ctx<'_, '_>) {
        self.bricks(c, &[[7, 3, 0, 11, 4, 18], [0, 3, 7, 18, 4, 11]]);
        self.air(c, [8, 5, 0, 10, 7, 18]);
        self.air(c, [0, 5, 8, 18, 7, 10]);
        self.bricks(
            c,
            &[
                [7, 5, 0, 7, 5, 7],
                [7, 5, 11, 7, 5, 18],
                [11, 5, 0, 11, 5, 7],
                [11, 5, 11, 11, 5, 18],
                [0, 5, 7, 7, 5, 7],
                [11, 5, 7, 18, 5, 7],
                [0, 5, 11, 7, 5, 11],
                [11, 5, 11, 18, 5, 11],
                [7, 2, 0, 11, 2, 5],
                [7, 2, 13, 11, 2, 18],
                [7, 0, 0, 11, 1, 3],
                [7, 0, 15, 11, 1, 18],
            ],
        );
        for x in 7..=11 {
            for z in 0..=2 {
                self.column(c, x, z);
                self.column(c, x, 18 - z);
            }
        }
        self.bricks(
            c,
            &[
                [0, 2, 7, 5, 2, 11],
                [13, 2, 7, 18, 2, 11],
                [0, 0, 7, 3, 1, 11],
                [15, 0, 7, 18, 1, 11],
            ],
        );
        for x in 0..=2 {
            for z in 7..=11 {
                self.column(c, x, z);
                self.column(c, 18 - x, z);
            }
        }
    }

    fn post_bridge_end_filler(&self, c: &mut Ctx<'_, '_>, seed: i32) {
        let mut own = Random::legacy(i64::from(seed));
        let bricks = states().bricks;
        let row = |c: &mut Ctx<'_, '_>, x: i32, y: i32, z: i32| {
            self.fill(c, [x, y, 0, x, y, z], bricks);
        };
        for x in 0..=4 {
            for y in 3..=4 {
                let z = own.next_int_bounded(8);
                row(c, x, y, z);
            }
        }
        let z = own.next_int_bounded(8);
        row(c, 0, 5, z);
        let z = own.next_int_bounded(8);
        row(c, 4, 5, z);
        for x in 0..=4 {
            let z = own.next_int_bounded(5);
            row(c, x, 2, z);
        }
        for x in 0..=4 {
            for y in 0..=1 {
                let z = own.next_int_bounded(3);
                row(c, x, y, z);
            }
        }
    }

    fn post_bridge_straight(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.bricks(c, &[[0, 3, 0, 4, 4, 18]]);
        self.air(c, [1, 5, 0, 3, 7, 18]);
        self.bricks(
            c,
            &[
                [0, 5, 0, 0, 5, 18],
                [4, 5, 0, 4, 5, 18],
                [0, 2, 0, 4, 2, 5],
                [0, 2, 13, 4, 2, 18],
                [0, 0, 0, 4, 1, 3],
                [0, 0, 15, 4, 1, 18],
            ],
        );
        for x in 0..=4 {
            for z in 0..=2 {
                self.column(c, x, z);
                self.column(c, x, 18 - z);
            }
        }
        for cuboid in [
            [0, 1, 1, 0, 4, 1],
            [0, 3, 4, 0, 4, 4],
            [0, 3, 14, 0, 4, 14],
            [0, 1, 17, 0, 4, 17],
        ] {
            self.fill(c, cuboid, s.fence_nse);
        }
        for cuboid in [
            [4, 1, 1, 4, 4, 1],
            [4, 3, 4, 4, 4, 4],
            [4, 3, 14, 4, 4, 14],
            [4, 1, 17, 4, 4, 17],
        ] {
            self.fill(c, cuboid, s.fence_nsw);
        }
    }

    fn post_corridor_stairs(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        for step in 0..=9 {
            let floor = (7 - step).max(1);
            let roof = (floor + 5).max(14 - step).min(13);
            let z = step;
            self.bricks(c, &[[0, 0, z, 4, floor, z]]);
            self.air(c, [1, floor + 1, z, 3, roof - 1, z]);
            if step <= 6 {
                for x in 1..=3 {
                    self.put(c, s.stairs_south, x, floor + 1, z);
                }
            }
            self.bricks(
                c,
                &[
                    [0, roof, z, 4, roof, z],
                    [0, floor + 1, z, 0, roof - 1, z],
                    [4, floor + 1, z, 4, roof - 1, z],
                ],
            );
            if step & 1 == 0 {
                self.fill(c, [0, floor + 2, z, 0, floor + 3, z], s.fence_ns);
                self.fill(c, [4, floor + 2, z, 4, floor + 3, z], s.fence_ns);
            }
            for x in 0..=4 {
                self.column(c, x, z);
            }
        }
    }

    fn post_corridor_t_balcony(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.bricks(c, &[[0, 0, 0, 8, 1, 8]]);
        self.air(c, [0, 2, 0, 8, 5, 8]);
        self.bricks(
            c,
            &[[0, 6, 0, 8, 6, 5], [0, 2, 0, 2, 5, 0], [6, 2, 0, 8, 5, 0]],
        );
        self.fill(c, [1, 3, 0, 1, 4, 0], s.fence_we);
        self.fill(c, [7, 3, 0, 7, 4, 0], s.fence_we);
        self.bricks(c, &[[0, 2, 4, 8, 2, 8]]);
        self.air(c, [1, 1, 4, 2, 2, 4]);
        self.air(c, [6, 1, 4, 7, 2, 4]);
        self.fill(c, [1, 3, 8, 7, 3, 8], s.fence_we);
        self.put(c, s.fence_se, 0, 3, 8);
        self.put(c, s.fence_sw, 8, 3, 8);
        self.fill(c, [0, 3, 6, 0, 3, 7], s.fence_ns);
        self.fill(c, [8, 3, 6, 8, 3, 7], s.fence_ns);
        self.bricks(
            c,
            &[
                [0, 3, 4, 0, 5, 5],
                [8, 3, 4, 8, 5, 5],
                [1, 3, 5, 2, 5, 5],
                [6, 3, 5, 7, 5, 5],
            ],
        );
        self.fill(c, [1, 4, 5, 1, 5, 5], s.fence_we);
        self.fill(c, [7, 4, 5, 7, 5, 5], s.fence_we);
        for z in 0..=5 {
            for x in 0..=8 {
                self.column(c, x, z);
            }
        }
    }

    /// The hall shared by the castle entrance and the stalk room: floor, walls, the roof
    /// ring and its battlements.
    fn post_castle_hall(&self, c: &mut Ctx<'_, '_>) {
        self.bricks(c, &[[0, 3, 0, 12, 4, 12]]);
        self.air(c, [0, 5, 0, 12, 13, 12]);
        self.bricks(
            c,
            &[
                [0, 5, 0, 1, 12, 12],
                [11, 5, 0, 12, 12, 12],
                [2, 5, 11, 4, 12, 12],
                [8, 5, 11, 10, 12, 12],
                [5, 9, 11, 7, 12, 12],
                [2, 5, 0, 4, 12, 1],
                [8, 5, 0, 10, 12, 1],
                [5, 9, 0, 7, 12, 1],
                [2, 11, 2, 10, 12, 10],
            ],
        );
    }

    /// The battlements of the hall's roof.
    fn post_castle_battlements(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        for i in (1..=11).step_by(2) {
            self.fill(c, [i, 10, 0, i, 11, 0], s.fence_we);
            self.fill(c, [i, 10, 12, i, 11, 12], s.fence_we);
            self.fill(c, [0, 10, i, 0, 11, i], s.fence_ns);
            self.fill(c, [12, 10, i, 12, 11, i], s.fence_ns);
            self.put(c, s.bricks, i, 13, 0);
            self.put(c, s.bricks, i, 13, 12);
            self.put(c, s.bricks, 0, 13, i);
            self.put(c, s.bricks, 12, 13, i);
            if i != 11 {
                self.put(c, s.fence_we, i + 1, 13, 0);
                self.put(c, s.fence_we, i + 1, 13, 12);
                self.put(c, s.fence_ns, 0, 13, i + 1);
                self.put(c, s.fence_ns, 12, 13, i + 1);
            }
        }
        self.put(c, s.fence_ne, 0, 13, 0);
        self.put(c, s.fence_se, 0, 13, 12);
        self.put(c, s.fence_sw, 12, 13, 12);
        self.put(c, s.fence_nw, 12, 13, 0);
        for z in (3..=9).step_by(2) {
            self.fill(c, [1, 7, z, 1, 8, z], s.fence_nsw);
            self.fill(c, [11, 7, z, 11, 8, z], s.fence_nse);
        }
    }

    /// The hall's four bridge arms and their columns.
    fn post_castle_arms(&self, c: &mut Ctx<'_, '_>) {
        self.bricks(
            c,
            &[
                [4, 2, 0, 8, 2, 12],
                [0, 2, 4, 12, 2, 8],
                [4, 0, 0, 8, 1, 3],
                [4, 0, 9, 8, 1, 12],
                [0, 0, 4, 3, 1, 8],
                [9, 0, 4, 12, 1, 8],
            ],
        );
        self.arm_columns(c, 13, (4, 8), (4, 8));
    }

    fn post_castle_entrance(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.post_castle_hall(c);
        self.fill(c, [5, 8, 0, 7, 8, 0], s.fence);
        self.post_castle_battlements(c);
        self.post_castle_arms(c);
        self.bricks(c, &[[5, 5, 5, 7, 5, 7]]);
        self.air(c, [6, 1, 6, 6, 4, 6]);
        self.put(c, s.bricks, 6, 0, 6);
        self.put(c, s.lava, 6, 5, 6);
        let pos = self.header.world_pos(6, 5, 6);
        if c.chunk_box.is_inside(pos) {
            c.level
                .schedule_fluid_tick(pos, plank_game::fluids::LAVA, 0);
        }
    }

    fn post_small_corridor_crossing(&self, c: &mut Ctx<'_, '_>) {
        self.bricks(c, &[[0, 0, 0, 4, 1, 4]]);
        self.air(c, [0, 2, 0, 4, 5, 4]);
        self.bricks(
            c,
            &[
                [0, 2, 0, 0, 5, 0],
                [4, 2, 0, 4, 5, 0],
                [0, 2, 4, 0, 5, 4],
                [4, 2, 4, 4, 5, 4],
                [0, 6, 0, 4, 6, 4],
            ],
        );
        self.columns(c, (0, 4), (0, 4));
    }

    fn post_small_corridor(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.bricks(c, &[[0, 0, 0, 4, 1, 4]]);
        self.air(c, [0, 2, 0, 4, 5, 4]);
        self.bricks(c, &[[0, 2, 0, 0, 5, 4], [4, 2, 0, 4, 5, 4]]);
        for cuboid in [
            [0, 3, 1, 0, 4, 1],
            [0, 3, 3, 0, 4, 3],
            [4, 3, 1, 4, 4, 1],
            [4, 3, 3, 4, 4, 3],
        ] {
            self.fill(c, cuboid, s.fence_ns);
        }
        self.bricks(c, &[[0, 6, 0, 4, 6, 4]]);
        self.columns(c, (0, 4), (0, 4));
    }

    /// Clears a corridor turn's pending chest; whether it was pending.
    fn take_chest(&mut self) -> bool {
        match &mut self.room {
            Room::SmallCorridorLeftTurn { needs_chest }
            | Room::SmallCorridorRightTurn { needs_chest } => std::mem::take(needs_chest),
            _ => false,
        }
    }

    /// The left and right corridor turns: mirror images, each with its chest spot.
    fn post_small_corridor_turn(&mut self, c: &mut Ctx<'_, '_>, left: bool) {
        let s = states();
        self.bricks(c, &[[0, 0, 0, 4, 1, 4]]);
        self.air(c, [0, 2, 0, 4, 5, 4]);
        let chest_x = if left {
            self.bricks(c, &[[4, 2, 0, 4, 5, 4]]);
            self.fill(c, [4, 3, 1, 4, 4, 1], s.fence_ns);
            self.fill(c, [4, 3, 3, 4, 4, 3], s.fence_ns);
            self.bricks(c, &[[0, 2, 0, 0, 5, 0], [0, 2, 4, 3, 5, 4]]);
            self.fill(c, [1, 3, 4, 1, 4, 4], s.fence_we);
            self.fill(c, [3, 3, 4, 3, 4, 4], s.fence_we);
            3
        } else {
            self.bricks(c, &[[0, 2, 0, 0, 5, 4]]);
            self.fill(c, [0, 3, 1, 0, 4, 1], s.fence_ns);
            self.fill(c, [0, 3, 3, 0, 4, 3], s.fence_ns);
            self.bricks(c, &[[4, 2, 0, 4, 5, 0], [1, 2, 4, 4, 5, 4]]);
            self.fill(c, [1, 3, 4, 1, 4, 4], s.fence_we);
            self.fill(c, [3, 3, 4, 3, 4, 4], s.fence_we);
            1
        };
        let inside = c.chunk_box.is_inside(self.header.world_pos(chest_x, 2, 3));
        if inside && self.take_chest() {
            self.create_chest(
                c.level,
                &c.chunk_box,
                c.random,
                chest_x,
                2,
                3,
                LOOT_NETHER_BRIDGE,
            );
        }
        self.bricks(c, &[[0, 6, 0, 4, 6, 4]]);
        self.columns(c, (0, 4), (0, 4));
    }

    fn post_stalk_room(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.post_castle_hall(c);
        self.post_castle_battlements(c);
        for i in 0..=6 {
            let z = i + 4;
            for x in 5..=7 {
                self.put(c, s.stairs_north, x, 5 + i, z);
            }
            if (5..=8).contains(&z) {
                self.bricks(c, &[[5, 5, z, 7, i + 4, z]]);
            } else if (9..=10).contains(&z) {
                self.bricks(c, &[[5, 8, z, 7, i + 4, z]]);
            }
            if i >= 1 {
                self.air(c, [5, 6 + i, z, 7, 9 + i, z]);
            }
        }
        for x in 5..=7 {
            self.put(c, s.stairs_north, x, 12, 11);
        }
        self.fill(c, [5, 6, 7, 5, 7, 7], s.fence_nse);
        self.fill(c, [7, 6, 7, 7, 7, 7], s.fence_nsw);
        self.air(c, [5, 13, 12, 7, 13, 12]);
        self.bricks(
            c,
            &[
                [2, 5, 2, 3, 5, 3],
                [2, 5, 9, 3, 5, 10],
                [2, 5, 4, 2, 5, 8],
                [9, 5, 2, 10, 5, 3],
                [9, 5, 9, 10, 5, 10],
                [10, 5, 4, 10, 5, 8],
            ],
        );
        for z in [2, 3, 9, 10] {
            self.put(c, s.stairs_west, 4, 5, z);
        }
        for z in [2, 3, 9, 10] {
            self.put(c, s.stairs_east, 8, 5, z);
        }
        self.fill(c, [3, 4, 4, 4, 4, 8], s.soul_sand);
        self.fill(c, [8, 4, 4, 9, 4, 8], s.soul_sand);
        self.fill(c, [3, 5, 4, 4, 5, 8], s.nether_wart);
        self.fill(c, [8, 5, 4, 9, 5, 8], s.nether_wart);
        self.post_castle_arms(c);
    }

    fn post_monster_throne(&mut self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.air(c, [0, 2, 0, 6, 7, 7]);
        self.bricks(
            c,
            &[
                [1, 0, 0, 5, 1, 7],
                [1, 2, 1, 5, 2, 7],
                [1, 3, 2, 5, 3, 7],
                [1, 4, 3, 5, 4, 7],
                [1, 2, 0, 1, 4, 2],
                [5, 2, 0, 5, 4, 2],
                [1, 5, 2, 1, 5, 3],
                [5, 5, 2, 5, 5, 3],
                [0, 5, 3, 0, 5, 8],
                [6, 5, 3, 6, 5, 8],
                [1, 5, 8, 5, 5, 8],
            ],
        );
        self.put(c, s.fence_w, 1, 6, 3);
        self.put(c, s.fence_e, 5, 6, 3);
        self.put(c, s.fence_ne, 0, 6, 3);
        self.put(c, s.fence_nw, 6, 6, 3);
        self.fill(c, [0, 6, 4, 0, 6, 7], s.fence_ns);
        self.fill(c, [6, 6, 4, 6, 6, 7], s.fence_ns);
        self.put(c, s.fence_se, 0, 6, 8);
        self.put(c, s.fence_sw, 6, 6, 8);
        self.fill(c, [1, 6, 8, 5, 6, 8], s.fence_we);
        self.put(c, s.fence_e, 1, 7, 8);
        self.fill(c, [2, 7, 8, 4, 7, 8], s.fence_we);
        self.put(c, s.fence_w, 5, 7, 8);
        self.put(c, s.fence_e, 2, 8, 8);
        self.put(c, s.fence_we, 3, 8, 8);
        self.put(c, s.fence_w, 4, 8, 8);
        let pos = self.header.world_pos(3, 5, 5);
        if let Room::MonsterThrone { has_spawner } = &mut self.room
            && !*has_spawner
            && c.chunk_box.is_inside(pos)
        {
            *has_spawner = true;
            c.level.set_block(pos, s.spawner, UPDATE_CLIENTS);
            set_spawner_mob(c.level, pos, "minecraft:blaze");
        }
        self.columns(c, (0, 6), (0, 6));
    }

    fn post_room_crossing(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.bricks(c, &[[0, 0, 0, 6, 1, 6]]);
        self.air(c, [0, 2, 0, 6, 7, 6]);
        self.bricks(
            c,
            &[
                [0, 2, 0, 1, 6, 0],
                [0, 2, 6, 1, 6, 6],
                [5, 2, 0, 6, 6, 0],
                [5, 2, 6, 6, 6, 6],
                [0, 2, 0, 0, 6, 1],
                [0, 2, 5, 0, 6, 6],
                [6, 2, 0, 6, 6, 1],
                [6, 2, 5, 6, 6, 6],
                [2, 6, 0, 4, 6, 0],
            ],
        );
        self.fill(c, [2, 5, 0, 4, 5, 0], s.fence_we);
        self.bricks(c, &[[2, 6, 6, 4, 6, 6]]);
        self.fill(c, [2, 5, 6, 4, 5, 6], s.fence_we);
        self.bricks(c, &[[0, 6, 2, 0, 6, 4]]);
        self.fill(c, [0, 5, 2, 0, 5, 4], s.fence_ns);
        self.bricks(c, &[[6, 6, 2, 6, 6, 4]]);
        self.fill(c, [6, 5, 2, 6, 5, 4], s.fence_ns);
        self.columns(c, (0, 6), (0, 6));
    }

    fn post_stairs_room(&self, c: &mut Ctx<'_, '_>) {
        let s = states();
        self.bricks(c, &[[0, 0, 0, 6, 1, 6]]);
        self.air(c, [0, 2, 0, 6, 10, 6]);
        self.bricks(
            c,
            &[
                [0, 2, 0, 1, 8, 0],
                [5, 2, 0, 6, 8, 0],
                [0, 2, 1, 0, 8, 6],
                [6, 2, 1, 6, 8, 6],
                [1, 2, 6, 5, 8, 6],
            ],
        );
        self.fill(c, [0, 3, 2, 0, 5, 4], s.fence_ns);
        self.fill(c, [6, 3, 2, 6, 5, 2], s.fence_ns);
        self.fill(c, [6, 3, 4, 6, 5, 4], s.fence_ns);
        self.put(c, s.bricks, 5, 2, 5);
        self.bricks(
            c,
            &[
                [4, 2, 5, 4, 3, 5],
                [3, 2, 5, 3, 4, 5],
                [2, 2, 5, 2, 5, 5],
                [1, 2, 5, 1, 6, 5],
                [1, 7, 1, 5, 7, 4],
            ],
        );
        self.air(c, [6, 8, 2, 6, 8, 4]);
        self.bricks(c, &[[2, 6, 0, 4, 8, 0]]);
        self.fill(c, [2, 5, 0, 4, 5, 0], s.fence_we);
        self.columns(c, (0, 6), (0, 6));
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
    bricks: u16,
    lava: u16,
    soul_sand: u16,
    nether_wart: u16,
    spawner: u16,
    fence: u16,
    fence_e: u16,
    fence_w: u16,
    fence_ns: u16,
    fence_we: u16,
    fence_ne: u16,
    fence_nw: u16,
    fence_se: u16,
    fence_sw: u16,
    fence_nse: u16,
    fence_nsw: u16,
    stairs_north: u16,
    stairs_south: u16,
    stairs_east: u16,
    stairs_west: u16,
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
        let fence = |sides: &[&str]| {
            let properties: Vec<(&str, &str)> = sides.iter().map(|side| (*side, "true")).collect();
            state("minecraft:nether_brick_fence", &properties)
        };
        let stairs =
            |direction: &str| state("minecraft:nether_brick_stairs", &[("facing", direction)]);
        States {
            bricks: plain("minecraft:nether_bricks"),
            lava: plain("minecraft:lava"),
            soul_sand: plain("minecraft:soul_sand"),
            nether_wart: plain("minecraft:nether_wart"),
            spawner: plain("minecraft:spawner"),
            fence: fence(&[]),
            fence_e: fence(&["east"]),
            fence_w: fence(&["west"]),
            fence_ns: fence(&["north", "south"]),
            fence_we: fence(&["west", "east"]),
            fence_ne: fence(&["north", "east"]),
            fence_nw: fence(&["north", "west"]),
            fence_se: fence(&["south", "east"]),
            fence_sw: fence(&["south", "west"]),
            fence_nse: fence(&["north", "south", "east"]),
            fence_nsw: fence(&["north", "south", "west"]),
            stairs_north: stairs("north"),
            stairs_south: stairs("south"),
            stairs_east: stairs("east"),
            stairs_west: stairs("west"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piece_ids_match_the_registry_names() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(Room::BridgeCrossing.id(), "minecraft:nebcr");
        assert_eq!(Room::SmallCorridorCrossing.id(), "minecraft:nescsc");
        assert_eq!(
            Room::MonsterThrone { has_spawner: false }.id(),
            "minecraft:nemt"
        );
    }

    #[test]
    fn states_resolve() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let s = states();
        for state in [
            s.bricks,
            s.lava,
            s.soul_sand,
            s.nether_wart,
            s.spawner,
            s.fence,
            s.fence_nse,
            s.stairs_west,
        ] {
            assert_ne!(state, 0);
        }
    }

    #[test]
    fn save_writes_the_type_fields() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let piece = FortressPiece::new(
            Room::SmallCorridorLeftTurn { needs_chest: true },
            3,
            BoundingBox::new(0, 64, 0, 4, 70, 4),
            Direction::North,
        );
        let mut tag = Compound::new();
        piece.save(&mut tag);
        assert_eq!(tag.get("Chest"), Some(&Tag::Byte(1)));
        let filler = FortressPiece::new(
            Room::BridgeEndFiller { seed: -7 },
            3,
            BoundingBox::new(0, 64, 0, 4, 73, 7),
            Direction::East,
        );
        let mut tag = Compound::new();
        filler.save(&mut tag);
        assert_eq!(tag.get("Seed"), Some(&Tag::Int(-7)));
    }

    fn exit_state() -> GenState {
        GenState::new(BoundingBox::new(0, 60, 0, 18, 73, 18))
    }

    fn table_weight(kind: Kind, value: i32, max: i32, placed: i32, in_row: bool) -> Weight {
        Weight {
            kind,
            value,
            placed,
            max,
            in_row,
        }
    }

    /// A weighted success draws the selection once, creates the piece (no further draws
    /// for this type), counts it, records the previous type, and removes the entry at
    /// its cap. The castle flag chooses the castle table, leaving the bridge table alone.
    #[test]
    fn weighted_success_counts_and_removes_at_cap_from_the_chosen_table() {
        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 1, 0, false)];
        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(11);
        let piece = state
            .draft_weighted_piece_at_exit(
                &builder,
                &mut draws,
                (20, 64, 20),
                Direction::South,
                4,
                false,
            )
            .expect("the only bridge entry is selected and fits");
        assert_eq!(piece.room, Room::MonsterThrone { has_spawner: false });
        assert_eq!(piece.header.gen_depth, 4);
        assert_eq!(piece.header.orientation(), Some(Direction::South));
        assert_eq!(piece.header.bbox, BoundingBox::new(18, 64, 20, 24, 71, 28));
        assert!(state.bridge.is_empty());
        assert_eq!(state.previous, Some(Kind::MonsterThrone));
        let mut probe = Random::legacy(11);
        probe.next_int_bounded(10);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));

        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::BridgeStraight, 10, 5, 0, true)];
        state.castle = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, false)];
        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(11);
        let piece = state
            .draft_weighted_piece_at_exit(
                &builder,
                &mut draws,
                (20, 64, 20),
                Direction::South,
                4,
                true,
            )
            .expect("the only castle entry is selected and fits");
        assert_eq!(piece.room, Room::MonsterThrone { has_spawner: false });
        assert_eq!(state.castle[0].placed, 1);
        assert_eq!(state.castle.len(), 1);
        assert_eq!(state.bridge[0].placed, 0);
        assert_eq!(state.previous, Some(Kind::MonsterThrone));
    }

    /// The attempt guard runs before any draw: too deep, no capped type with room, and a
    /// zero total all skip the weighted draws entirely and go straight to the end filler,
    /// whose seed is the first draw.
    #[test]
    fn attempt_guard_precedes_any_draw_and_falls_to_the_filler() {
        for (depth, bridge) in [
            (31, weights(&BRIDGE_WEIGHTS)),
            (1, vec![table_weight(Kind::BridgeStraight, 10, 0, 0, true)]),
            (1, vec![table_weight(Kind::MonsterThrone, 0, 2, 0, false)]),
        ] {
            let mut state = exit_state();
            state.bridge = bridge;
            let builder = PiecesBuilder::new();
            let mut draws = Random::legacy(9);
            let piece = state
                .draft_weighted_piece_at_exit(
                    &builder,
                    &mut draws,
                    (20, 64, 20),
                    Direction::South,
                    depth,
                    false,
                )
                .expect("the end filler fits the empty builder");
            let mut probe = Random::legacy(9);
            let expected_seed = probe.next_int();
            assert_eq!(
                piece.room,
                Room::BridgeEndFiller {
                    seed: expected_seed
                }
            );
            assert_eq!(piece.header.gen_depth, depth);
            assert_eq!(piece.header.bbox, BoundingBox::new(19, 61, 20, 23, 70, 27));
            assert_eq!(state.previous, None);
            assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        }
    }

    /// A selected type repeating the previous type breaks the scan (one draw per attempt,
    /// five attempts) unless the type may repeat in a row; the filler seed is drawn only
    /// after the attempts exhaust.
    #[test]
    fn previous_repeat_breaks_five_draws_then_the_filler_seed_is_drawn() {
        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, false)];
        state.previous = Some(Kind::MonsterThrone);
        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(5);
        let piece = state
            .draft_weighted_piece_at_exit(
                &builder,
                &mut draws,
                (20, 64, 20),
                Direction::South,
                2,
                false,
            )
            .expect("the end filler fits the empty builder");
        let mut probe = Random::legacy(5);
        for _ in 0..5 {
            probe.next_int_bounded(10);
        }
        let expected_seed = probe.next_int();
        assert_eq!(
            piece.room,
            Room::BridgeEndFiller {
                seed: expected_seed
            }
        );
        assert_eq!(piece.header.gen_depth, 2);
        assert_eq!(state.bridge[0].placed, 0);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));

        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, true)];
        state.previous = Some(Kind::MonsterThrone);
        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(5);
        let piece = state
            .draft_weighted_piece_at_exit(
                &builder,
                &mut draws,
                (20, 64, 20),
                Direction::South,
                2,
                false,
            )
            .expect("a type allowed in a row is created despite repeating");
        assert_eq!(piece.room, Room::MonsterThrone { has_spawner: false });
        assert_eq!(state.bridge[0].placed, 1);
        let mut probe = Random::legacy(5);
        probe.next_int_bounded(10);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// A selected type whose box does not fit falls through to the next table entry in
    /// the same scan, without another selection draw and without counting the failure.
    #[test]
    fn failed_creation_falls_through_in_the_same_scan() {
        let seed = (0_i64..200)
            .find(|seed| Random::legacy(*seed).next_int_bounded(20) < 10)
            .expect("a seed whose first selection lands on the first entry");
        let mut state = exit_state();
        state.bridge = vec![
            table_weight(Kind::CastleEntrance, 10, 1, 0, false),
            table_weight(Kind::MonsterThrone, 10, 2, 0, false),
        ];
        let mut builder = PiecesBuilder::new();
        builder.add(Box::new(FortressPiece::new(
            Room::BridgeStraight,
            0,
            BoundingBox::new(5, 61, 9, 7, 74, 12),
            Direction::South,
        )));
        let mut draws = Random::legacy(seed);
        let piece = state
            .draft_weighted_piece_at_exit(
                &builder,
                &mut draws,
                (0, 64, 0),
                Direction::South,
                1,
                false,
            )
            .expect("the second entry fits after the first collides");
        assert_eq!(piece.room, Room::MonsterThrone { has_spawner: false });
        assert_eq!(state.bridge[0].placed, 0);
        assert_eq!(state.bridge[1].placed, 1);
        assert_eq!(state.previous, Some(Kind::MonsterThrone));
        let mut probe = Random::legacy(seed);
        probe.next_int_bounded(20);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// Beyond reach on either axis only the filler is created (drawing its seed) and
    /// dropped: nothing inserted, nothing pending. The inclusive boundary grows a piece
    /// at the next depth and records it after insertion; a missing piece records nothing.
    #[test]
    fn exit_growth_beyond_reach_drops_the_filler_and_records_only_inserted_pieces() {
        for foot in [(113, 64, 20), (20, 64, -113)] {
            let mut state = exit_state();
            state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, false)];
            let mut builder = PiecesBuilder::new();
            let mut draws = Random::legacy(3);
            state.grow_piece_from_exit(&mut builder, &mut draws, foot, Direction::South, 3, false);
            assert!(builder.pieces.is_empty());
            assert!(state.pending.is_empty());
            assert_eq!(state.bridge[0].placed, 0);
            assert_eq!(state.previous, None);
            let mut probe = Random::legacy(3);
            probe.next_int();
            assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        }

        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, false)];
        let mut builder = PiecesBuilder::new();
        let mut draws = Random::legacy(3);
        state.grow_piece_from_exit(
            &mut builder,
            &mut draws,
            (112, 64, 0),
            Direction::South,
            3,
            false,
        );
        assert_eq!(builder.pieces.len(), 1);
        assert_eq!(state.pending, vec![0]);
        let grown = builder.pieces[0].downcast_ref::<FortressPiece>().unwrap();
        assert_eq!(grown.room, Room::MonsterThrone { has_spawner: false });
        assert_eq!(grown.header.gen_depth, 4);
        assert_eq!(state.bridge[0].placed, 1);
        let mut probe = Random::legacy(3);
        probe.next_int_bounded(10);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));

        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, false)];
        state.previous = Some(Kind::MonsterThrone);
        let mut builder = PiecesBuilder::new();
        let mut draws = Random::legacy(3);
        state.grow_piece_from_exit(
            &mut builder,
            &mut draws,
            (20, 64, 20),
            Direction::South,
            3,
            false,
        );
        assert_eq!(builder.pieces.len(), 1);
        assert_eq!(state.pending, vec![0]);
        let grown = builder.pieces[0].downcast_ref::<FortressPiece>().unwrap();
        let mut probe = Random::legacy(3);
        for _ in 0..5 {
            probe.next_int_bounded(10);
        }
        let expected_seed = probe.next_int();
        assert_eq!(
            grown.room,
            Room::BridgeEndFiller {
                seed: expected_seed
            }
        );
        assert_eq!(grown.header.gen_depth, 4);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));

        let mut state = exit_state();
        state.bridge = vec![table_weight(Kind::MonsterThrone, 10, 2, 0, false)];
        state.previous = Some(Kind::MonsterThrone);
        let mut builder = PiecesBuilder::new();
        let mut draws = Random::legacy(3);
        state.grow_piece_from_exit(
            &mut builder,
            &mut draws,
            (20, 12, 20),
            Direction::South,
            3,
            false,
        );
        assert!(builder.pieces.is_empty());
        assert!(state.pending.is_empty());
        let mut probe = Random::legacy(3);
        for _ in 0..5 {
            probe.next_int_bounded(10);
        }
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
    }

    /// The end filler orients its box before any test, draws its seed only when the box
    /// fits, and carries the given depth and facing only on that path.
    #[test]
    fn end_filler_draws_its_seed_only_when_the_box_fits() {
        for direction in [
            Direction::North,
            Direction::South,
            Direction::West,
            Direction::East,
        ] {
            let builder = PiecesBuilder::new();
            let mut draws = Random::legacy(13);
            let piece = end_filler_beyond_exit(&builder, &mut draws, (20, 64, 20), direction, 5)
                .expect("the filler box fits the empty builder");
            let mut probe = Random::legacy(13);
            let expected_seed = probe.next_int();
            assert_eq!(
                piece.room,
                Room::BridgeEndFiller {
                    seed: expected_seed
                }
            );
            assert_eq!(piece.header.gen_depth, 5);
            assert_eq!(piece.header.orientation(), Some(direction));
            assert_eq!(
                piece.header.bbox,
                BoundingBox::orient_box(20, 64, 20, -1, -3, 0, 5, 10, 8, direction)
            );
            assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        }

        let mut builder = PiecesBuilder::new();
        builder.add(Box::new(FortressPiece::new(
            Room::BridgeStraight,
            0,
            BoundingBox::new(19, 61, 20, 23, 70, 27),
            Direction::South,
        )));
        let mut draws = Random::legacy(13);
        assert_eq!(
            end_filler_beyond_exit(&builder, &mut draws, (20, 64, 20), Direction::South, 5),
            None
        );
        let mut probe = Random::legacy(13);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));

        let builder = PiecesBuilder::new();
        let mut draws = Random::legacy(13);
        assert_eq!(
            end_filler_beyond_exit(&builder, &mut draws, (20, 13, 20), Direction::South, 5),
            None
        );
        let mut probe = Random::legacy(13);
        assert_eq!(draws.next_int_bounded(1000), probe.next_int_bounded(1000));
        assert!(
            end_filler_beyond_exit(&builder, &mut draws, (20, 14, 20), Direction::South, 5)
                .is_some()
        );
    }
}
