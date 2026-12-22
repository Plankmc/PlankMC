//! The structure model every structure type builds on: structures and their sets, starts and
//! pieces, the generation and post-processing contexts, and the orientation types (rotation,
//! mirror, horizontal directions) pieces and templates share.

use std::any::Any;
use std::fmt;
use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::{BlockPos, ChunkPos};

use super::StructureEnv;
use super::bbox::BoundingBox;
use crate::feature::level::FeatureLevel;
use crate::random::Random;

// ---------------------------------------------------------------------------------------------
// Errors

/// Why the structure data could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureError(pub String);

impl fmt::Display for StructureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StructureError {}

/// A [`StructureError`] with `message`.
pub fn structure_error(message: impl Into<String>) -> StructureError {
    StructureError(message.into())
}

// ---------------------------------------------------------------------------------------------
// Enumerations of the structure codecs

/// `GenerationStep.Decoration`, in vanilla's order (the index is the decoration step).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GenerationStep {
    /// `raw_generation`.
    RawGeneration,
    /// `lakes`.
    Lakes,
    /// `local_modifications`.
    LocalModifications,
    /// `underground_structures`.
    UndergroundStructures,
    /// `surface_structures`.
    SurfaceStructures,
    /// `strongholds`.
    Strongholds,
    /// `underground_ores`.
    UndergroundOres,
    /// `underground_decoration`.
    UndergroundDecoration,
    /// `fluid_springs`.
    FluidSprings,
    /// `vegetal_decoration`.
    VegetalDecoration,
    /// `top_layer_modification`.
    TopLayerModification,
}

impl GenerationStep {
    /// Every step, in order.
    pub const ALL: [Self; 11] = [
        Self::RawGeneration,
        Self::Lakes,
        Self::LocalModifications,
        Self::UndergroundStructures,
        Self::SurfaceStructures,
        Self::Strongholds,
        Self::UndergroundOres,
        Self::UndergroundDecoration,
        Self::FluidSprings,
        Self::VegetalDecoration,
        Self::TopLayerModification,
    ];

    /// The codec name (`surface_structures`).
    pub fn decode(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|step| step.name() == name)
    }

    /// The codec name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::RawGeneration => "raw_generation",
            Self::Lakes => "lakes",
            Self::LocalModifications => "local_modifications",
            Self::UndergroundStructures => "underground_structures",
            Self::SurfaceStructures => "surface_structures",
            Self::Strongholds => "strongholds",
            Self::UndergroundOres => "underground_ores",
            Self::UndergroundDecoration => "underground_decoration",
            Self::FluidSprings => "fluid_springs",
            Self::VegetalDecoration => "vegetal_decoration",
            Self::TopLayerModification => "top_layer_modification",
        }
    }

    /// The step's ordinal (the `step` of `setFeatureSeed`).
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// `TerrainAdjustment`: how a structure reshapes the terrain around it (the beardifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TerrainAdaptation {
    /// `none`.
    #[default]
    None,
    /// `bury`.
    Bury,
    /// `beard_thin`.
    BeardThin,
    /// `beard_box`.
    BeardBox,
    /// `encapsulate`.
    Encapsulate,
}

impl TerrainAdaptation {
    /// The codec name.
    pub fn decode(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "bury" => Self::Bury,
            "beard_thin" => Self::BeardThin,
            "beard_box" => Self::BeardBox,
            "encapsulate" => Self::Encapsulate,
            _ => return None,
        })
    }
}

/// `StructureType`: the structure algorithm (`type` of a structure entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StructureType {
    /// `minecraft:buried_treasure`.
    BuriedTreasure,
    /// `minecraft:desert_pyramid`.
    DesertPyramid,
    /// `minecraft:end_city`.
    EndCity,
    /// `minecraft:fortress`.
    Fortress,
    /// `minecraft:igloo`.
    Igloo,
    /// `minecraft:jigsaw`.
    Jigsaw,
    /// `minecraft:jungle_temple`.
    JungleTemple,
    /// `minecraft:mineshaft`.
    Mineshaft,
    /// `minecraft:nether_fossil`.
    NetherFossil,
    /// `minecraft:ocean_monument`.
    OceanMonument,
    /// `minecraft:ocean_ruin`.
    OceanRuin,
    /// `minecraft:ruined_portal`.
    RuinedPortal,
    /// `minecraft:shipwreck`.
    Shipwreck,
    /// `minecraft:stronghold`.
    Stronghold,
    /// `minecraft:swamp_hut`.
    SwampHut,
    /// `minecraft:woodland_mansion`.
    WoodlandMansion,
}

impl StructureType {
    /// The registry id (`minecraft:jigsaw`).
    pub fn decode(id: &str) -> Option<Self> {
        Some(match id {
            "minecraft:buried_treasure" => Self::BuriedTreasure,
            "minecraft:desert_pyramid" => Self::DesertPyramid,
            "minecraft:end_city" => Self::EndCity,
            "minecraft:fortress" => Self::Fortress,
            "minecraft:igloo" => Self::Igloo,
            "minecraft:jigsaw" => Self::Jigsaw,
            "minecraft:jungle_temple" => Self::JungleTemple,
            "minecraft:mineshaft" => Self::Mineshaft,
            "minecraft:nether_fossil" => Self::NetherFossil,
            "minecraft:ocean_monument" => Self::OceanMonument,
            "minecraft:ocean_ruin" => Self::OceanRuin,
            "minecraft:ruined_portal" => Self::RuinedPortal,
            "minecraft:shipwreck" => Self::Shipwreck,
            "minecraft:stronghold" => Self::Stronghold,
            "minecraft:swamp_hut" => Self::SwampHut,
            "minecraft:woodland_mansion" => Self::WoodlandMansion,
            _ => return None,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Orientation

/// The horizontal directions in `Direction.Plane.HORIZONTAL` order.
pub const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `getClockWise()` of a horizontal direction (vertical ones are unchanged).
pub const fn clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

/// `getCounterClockWise()` of a horizontal direction (vertical ones are unchanged).
pub const fn counter_clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::West,
        Direction::West => Direction::South,
        Direction::South => Direction::East,
        Direction::East => Direction::North,
        other => other,
    }
}

/// `get2DDataValue()`: south 0, west 1, north 2, east 3; vertical directions -1.
pub const fn data_2d(direction: Direction) -> i32 {
    match direction {
        Direction::South => 0,
        Direction::West => 1,
        Direction::North => 2,
        Direction::East => 3,
        _ => -1,
    }
}

/// `from2DDataValue(value)` (the value is taken modulo 4).
pub const fn from_data_2d(value: i32) -> Direction {
    match value.rem_euclid(4) {
        0 => Direction::South,
        1 => Direction::West,
        2 => Direction::North,
        _ => Direction::East,
    }
}

/// The codec name of a direction (`north`).
pub const fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

/// `Direction.Plane.HORIZONTAL.getRandomDirection(random)`.
pub fn random_horizontal(random: &mut Random) -> Direction {
    HORIZONTAL[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)]
}

/// `Rotation`, in vanilla's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Rotation {
    /// `none`.
    #[default]
    None,
    /// `clockwise_90`.
    Clockwise90,
    /// `180`.
    Clockwise180,
    /// `counterclockwise_90`.
    Counterclockwise90,
}

impl Rotation {
    /// Every rotation, in `Rotation.values()` order.
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::Clockwise90,
        Self::Clockwise180,
        Self::Counterclockwise90,
    ];

    /// The codec name.
    pub fn decode(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "clockwise_90" => Self::Clockwise90,
            "180" => Self::Clockwise180,
            "counterclockwise_90" => Self::Counterclockwise90,
            _ => return None,
        })
    }

    /// The codec name (`NONE`, ... in NBT use [`Rotation::nbt_name`]).
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Clockwise90 => "clockwise_90",
            Self::Clockwise180 => "180",
            Self::Counterclockwise90 => "counterclockwise_90",
        }
    }

    /// The enum constant name structure NBT stores (`CLOCKWISE_90`).
    pub const fn nbt_name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Clockwise90 => "CLOCKWISE_90",
            Self::Clockwise180 => "CLOCKWISE_180",
            Self::Counterclockwise90 => "COUNTERCLOCKWISE_90",
        }
    }

    /// `getRandom(random)`.
    pub fn random(random: &mut Random) -> Self {
        Self::ALL[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)]
    }

    /// `getShuffled(random)`: every rotation in a random order.
    pub fn shuffled(random: &mut Random) -> Vec<Self> {
        let mut list = Self::ALL.to_vec();
        crate::structure::shuffle(&mut list, random);
        list
    }

    /// `getRotated(rotation)`: this rotation followed by `other`.
    #[must_use]
    pub const fn then(self, other: Self) -> Self {
        Self::ALL[(self as usize + other as usize) % 4]
    }

    /// `rotate(direction)` (vertical directions are unchanged).
    pub const fn rotate_direction(self, direction: Direction) -> Direction {
        match self {
            Self::None => direction,
            Self::Clockwise90 => clockwise(direction),
            Self::Clockwise180 => match direction {
                Direction::Up | Direction::Down => direction,
                other => other.opposite(),
            },
            Self::Counterclockwise90 => counter_clockwise(direction),
        }
    }

    /// `rotate(value, steps)`: a rotation index out of `steps` (16 for signs and skulls).
    pub const fn rotate_index(self, value: i32, steps: i32) -> i32 {
        let quarter = match self {
            Self::None => 0,
            Self::Clockwise90 => steps / 4,
            Self::Clockwise180 => steps / 2,
            Self::Counterclockwise90 => steps * 3 / 4,
        };
        (value + quarter).rem_euclid(steps)
    }
}

/// `Mirror`, in vanilla's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mirror {
    /// `none`.
    #[default]
    None,
    /// `left_right`: flips z.
    LeftRight,
    /// `front_back`: flips x.
    FrontBack,
}

impl Mirror {
    /// The enum constant name structure NBT stores (`LEFT_RIGHT`).
    pub const fn nbt_name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::LeftRight => "LEFT_RIGHT",
            Self::FrontBack => "FRONT_BACK",
        }
    }

    /// `mirror(direction)`.
    pub const fn mirror_direction(self, direction: Direction) -> Direction {
        match (self, direction) {
            (Self::FrontBack, Direction::East | Direction::West)
            | (Self::LeftRight, Direction::North | Direction::South) => direction.opposite(),
            _ => direction,
        }
    }

    /// `getRotation(direction)`: the rotation that mirrors a block facing `direction`.
    pub const fn rotation_for(self, direction: Direction) -> Rotation {
        match (self, direction) {
            (Self::FrontBack, Direction::East | Direction::West)
            | (Self::LeftRight, Direction::North | Direction::South) => Rotation::Clockwise180,
            _ => Rotation::None,
        }
    }

    /// `mirror(value, steps)`: a rotation index out of `steps`.
    pub const fn mirror_index(self, value: i32, steps: i32) -> i32 {
        let half = steps / 2;
        let corrected = if value > half { value - steps } else { value };
        match self {
            Self::None => value,
            Self::LeftRight => (half - corrected + steps) % steps,
            Self::FrontBack => (steps - corrected) % steps,
        }
    }
}

/// `StructureTemplate.transform(pos, mirror, rotation, pivot)`: a template-relative position
/// mirrored, then rotated around `pivot` (only x and z of the pivot matter).
pub const fn transform_pos(
    (x, y, z): (i32, i32, i32),
    mirror: Mirror,
    rotation: Rotation,
    pivot: (i32, i32, i32),
) -> (i32, i32, i32) {
    let (x, z) = match mirror {
        Mirror::LeftRight => (x, -z),
        Mirror::FrontBack => (-x, z),
        Mirror::None => (x, z),
    };
    let (px, pz) = (pivot.0, pivot.2);
    match rotation {
        Rotation::Counterclockwise90 => (px - pz + z, y, px + pz - x),
        Rotation::Clockwise90 => (px + pz - z, y, pz - px + x),
        Rotation::Clockwise180 => (px + px - x, y, pz + pz - z),
        Rotation::None => (x, y, z),
    }
}

// ---------------------------------------------------------------------------------------------
// Jigsaw data the beardifier reads

/// `StructureTemplatePool.Projection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Projection {
    /// `rigid`: placed as authored.
    #[default]
    Rigid,
    /// `terrain_matching`: follows the terrain height column by column.
    TerrainMatching,
}

impl Projection {
    /// The codec name.
    pub fn decode(name: &str) -> Option<Self> {
        Some(match name {
            "rigid" => Self::Rigid,
            "terrain_matching" => Self::TerrainMatching,
            _ => return None,
        })
    }

    /// The codec name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rigid => "rigid",
            Self::TerrainMatching => "terrain_matching",
        }
    }
}

/// `JigsawJunction`: where a jigsaw piece connects to a child, recorded for the beardifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JigsawJunction {
    /// Source block x.
    pub source_x: i32,
    /// The ground y at the source.
    pub source_ground_y: i32,
    /// Source block z.
    pub source_z: i32,
    /// The height difference to the child's connection.
    pub delta_y: i32,
    /// The child's projection.
    pub dest_projection: Projection,
}

/// What the beardifier and the start's NBT read from a jigsaw piece
/// (`PoolElementStructurePiece`).
#[derive(Debug, Clone, Copy)]
pub struct JigsawPieceView<'p> {
    /// The projection of the piece's pool element.
    pub projection: Projection,
    /// `getGroundLevelDelta()`.
    pub ground_level_delta: i32,
    /// `getJunctions()`.
    pub junctions: &'p [JigsawJunction],
}

// ---------------------------------------------------------------------------------------------
// Pieces

/// The fields every `StructurePiece` has: its type, generation depth, bounding box and
/// orientation (with the rotation and mirror the orientation implies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceHeader {
    /// The `minecraft:worldgen/structure_piece` id written as the piece's `id`, lower case
    /// (`minecraft:tedp`, `minecraft:jigsaw`).
    pub kind: &'static str,
    /// `genDepth` (`GD`).
    pub gen_depth: i32,
    /// `boundingBox` (`BB`).
    pub bbox: BoundingBox,
    orientation: Option<Direction>,
    rotation: Rotation,
    mirror: Mirror,
}

impl PieceHeader {
    /// A header without orientation.
    pub const fn new(kind: &'static str, gen_depth: i32, bbox: BoundingBox) -> Self {
        Self {
            kind,
            gen_depth,
            bbox,
            orientation: None,
            rotation: Rotation::None,
            mirror: Mirror::None,
        }
    }

    /// `getOrientation()`.
    pub const fn orientation(&self) -> Option<Direction> {
        self.orientation
    }

    /// `setOrientation(orientation)`: also sets the rotation and mirror vanilla derives.
    pub fn set_orientation(&mut self, orientation: Option<Direction>) {
        self.orientation = orientation;
        (self.mirror, self.rotation) = match orientation {
            Some(Direction::South) => (Mirror::LeftRight, Rotation::None),
            Some(Direction::West) => (Mirror::LeftRight, Rotation::Clockwise90),
            Some(Direction::East) => (Mirror::None, Rotation::Clockwise90),
            _ => (Mirror::None, Rotation::None),
        };
    }

    /// `getRotation()`.
    pub const fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// `getMirror()`.
    pub const fn mirror(&self) -> Mirror {
        self.mirror
    }

    /// The `O` NBT value: the orientation's 2D data value, -1 without orientation.
    pub const fn orientation_data(&self) -> i32 {
        match self.orientation {
            Some(direction) => data_2d(direction),
            None => -1,
        }
    }

    /// `isCloseToChunk(pos, distance)`.
    pub const fn is_close_to_chunk(&self, pos: ChunkPos, distance: i32) -> bool {
        let (x, z) = (pos.x * 16, pos.z * 16);
        self.bbox.intersects_xz(
            x - distance,
            z - distance,
            x + 15 + distance,
            z + 15 + distance,
        )
    }
}

/// Blanket access to `Any` for pieces; use [`dyn Piece::downcast_ref`](Piece) instead of calling
/// it on a `Box`.
pub trait AsAny: Any {
    /// `self` as `Any`.
    fn as_any(&self) -> &dyn Any;
    /// `self` as mutable `Any`.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: Any> AsAny for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// A structure piece (`StructurePiece`). Each piece type keeps its own fields next to a
/// [`PieceHeader`]; the start's NBT writes the header (`id`, `BB`, `O`, `GD`) and then calls
/// [`Piece::save`] for the type's fields.
pub trait Piece: AsAny + fmt::Debug + Send + Sync {
    /// The common fields.
    fn header(&self) -> &PieceHeader;

    /// The common fields, mutable.
    fn header_mut(&mut self) -> &mut PieceHeader;

    /// `postProcess`: writes the part of the piece inside `context.chunk_box`. Pieces may
    /// update their own state (vanilla's scattered pieces fix their height the first time).
    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>);

    /// `addAdditionalSaveData`: the type's own NBT fields (not the header).
    fn save(&self, tag: &mut Compound);

    /// `move(dx, dy, dz)`. Pieces holding positions besides their box (templates, jigsaw
    /// pieces) override it to move those too.
    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.header_mut().bbox.move_by(dx, dy, dz);
    }

    /// `canBeReplaced`: whether the piece may write the local position (mineshaft
    /// corridors keep their own supports). Always by default.
    fn can_be_replaced(
        &self,
        _level: &FeatureLevel<'_>,
        _x: i32,
        _y: i32,
        _z: i32,
        _chunk_box: &BoundingBox,
    ) -> bool {
        true
    }

    /// The jigsaw view of a `PoolElementStructurePiece`; `None` for every other piece.
    fn jigsaw(&self) -> Option<JigsawPieceView<'_>> {
        None
    }

    /// `getBoundingBox()`.
    fn bbox(&self) -> BoundingBox {
        self.header().bbox
    }
}

impl dyn Piece {
    /// The piece as its concrete type `T`, if it is one (`instanceof`).
    pub fn downcast_ref<T: Piece>(&self) -> Option<&T> {
        self.as_any().downcast_ref::<T>()
    }

    /// The piece as its concrete type `T`, mutable.
    pub fn downcast_mut<T: Piece>(&mut self) -> Option<&mut T> {
        self.as_any_mut().downcast_mut::<T>()
    }
}

/// `StructurePiecesBuilder`: the pieces a structure's generator collects.
#[derive(Debug, Default)]
pub struct PiecesBuilder {
    /// The pieces, in the order they were added.
    pub pieces: Vec<Box<dyn Piece>>,
}

impl PiecesBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// `addPiece`.
    pub fn add(&mut self, piece: Box<dyn Piece>) {
        self.pieces.push(piece);
    }

    /// `findCollisionPiece(box)`: the first piece whose box intersects `bbox`.
    pub fn find_collision(&self, bbox: &BoundingBox) -> Option<&dyn Piece> {
        self.pieces
            .iter()
            .find(|piece| piece.bbox().intersects(bbox))
            .map(AsRef::as_ref)
    }

    /// `isEmpty()`.
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// `clear()`.
    pub fn clear(&mut self) {
        self.pieces.clear();
    }

    /// `getBoundingBox()`: the box holding every piece, `None` without pieces.
    pub fn bbox(&self) -> Option<BoundingBox> {
        pieces_bbox(&self.pieces)
    }

    /// `offsetPiecesVertically(dy)`.
    pub fn offset_vertically(&mut self, dy: i32) {
        for piece in &mut self.pieces {
            piece.move_by(0, dy, 0);
        }
    }

    /// `moveBelowSeaLevel(seaLevel, minY, random, offset)`; returns the shift.
    pub fn move_below_sea_level(
        &mut self,
        sea_level: i32,
        min_y: i32,
        random: &mut Random,
        offset: i32,
    ) -> i32 {
        let Some(bbox) = self.bbox() else { return 0 };
        let max_y = sea_level - offset;
        let mut top = bbox.y_span() + min_y + 1;
        if top < max_y {
            top += random.next_int_bounded(max_y - top);
        }
        let dy = top - bbox.max_y;
        self.offset_vertically(dy);
        dy
    }

    /// `moveInsideHeights(random, lowestAllowed, highestAllowed)`.
    pub fn move_inside_heights(&mut self, random: &mut Random, lowest: i32, highest: i32) {
        let Some(bbox) = self.bbox() else { return };
        let span = highest - lowest + 1 - bbox.y_span();
        let bottom = if span > 1 {
            lowest + random.next_int_bounded(span)
        } else {
            lowest
        };
        self.offset_vertically(bottom - bbox.min_y);
    }
}

/// `StructurePiece.createBoundingBox`: the box holding every piece.
pub fn pieces_bbox(pieces: &[Box<dyn Piece>]) -> Option<BoundingBox> {
    let boxes: Vec<BoundingBox> = pieces.iter().map(|piece| piece.bbox()).collect();
    BoundingBox::encapsulating_boxes(&boxes)
}

// ---------------------------------------------------------------------------------------------
// Structures and sets

/// The biomes a structure may start in (a resolved `HolderSet<Biome>`), as sorted network ids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiomeSet(Vec<u32>);

impl BiomeSet {
    /// A set of the given biome ids.
    pub fn new(mut ids: Vec<u32>) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self(ids)
    }

    /// `contains(biome)`.
    pub fn contains(&self, biome: u32) -> bool {
        self.0.binary_search(&biome).is_ok()
    }

    /// The biome ids, sorted.
    pub fn ids(&self) -> &[u32] {
        &self.0
    }
}

/// The algorithm of one structure type: where a start goes and what pieces it has
/// (`Structure.findGenerationPoint` and the piece generator it returns).
pub trait StructureGenerator: fmt::Debug + Send + Sync {
    /// `findGenerationPoint`: the start position and the deferred piece generator, or `None`
    /// when the chunk cannot hold the structure. [`Structure::generate`] checks the biome at
    /// the returned position before it runs the generator.
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>>;

    /// `afterPlace`: runs after the start's pieces were post-processed in a chunk (desert
    /// pyramid sand, mansion foundations). Nothing by default.
    fn after_place(
        &self,
        _context: &mut PostProcessContext<'_, '_>,
        _pieces: &mut [Box<dyn Piece>],
    ) {
    }
}

/// The piece generator of a [`GenerationStub`].
pub type PieceGenerator<'s> = Box<dyn FnOnce(&mut PiecesBuilder, &mut GenerationContext<'_>) + 's>;

/// `GenerationStub`: a start position and the generator that builds the pieces there.
pub struct GenerationStub<'s> {
    /// The start position (its biome decides whether the start is valid).
    pub position: BlockPos,
    /// Adds the pieces; it runs only when the biome check passes, with the same context.
    pub generator: PieceGenerator<'s>,
}

impl fmt::Debug for GenerationStub<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GenerationStub")
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

/// One `minecraft:worldgen/structure` entry.
pub struct Structure {
    /// The registry id (`minecraft:village_plains`).
    pub id: String,
    /// The registry index (the structure's position in the structure registry).
    pub index: usize,
    /// The algorithm.
    pub kind: StructureType,
    /// `biomes`.
    pub biomes: BiomeSet,
    /// `step`.
    pub step: GenerationStep,
    /// `terrain_adaptation`.
    pub terrain_adaptation: TerrainAdaptation,
    /// The entry's JSON, for the type-specific fields its generator decodes.
    pub config: Value,
    /// The type's generator; `None` for deferred and not yet implemented types.
    pub generator: Option<Arc<dyn StructureGenerator>>,
}

impl fmt::Debug for Structure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Structure")
            .field("id", &self.id)
            .field("index", &self.index)
            .field("kind", &self.kind)
            .field("step", &self.step)
            .field("terrain_adaptation", &self.terrain_adaptation)
            .field("generator", &self.generator.is_some())
            .finish_non_exhaustive()
    }
}

impl Structure {
    /// `adjustBoundingBox`: structures that adapt the terrain reach 12 blocks further.
    pub const fn adjust_bbox(&self, bbox: BoundingBox) -> BoundingBox {
        match self.terrain_adaptation {
            TerrainAdaptation::None => bbox,
            _ => bbox.inflated_by(12),
        }
    }

    /// `Structure.generate`: the start of this structure in `chunk` (the large-feature random
    /// of the chunk, the generation point, the biome check at it, then the pieces), or an
    /// invalid start.
    pub fn generate(
        self: &Arc<Self>,
        env: &StructureEnv<'_>,
        chunk: ChunkPos,
        references: i32,
    ) -> StructureStart {
        self.generate_with(env, chunk, references, false)
    }

    /// [`Structure::generate`] with the biome predicate replaced: with `any_biome` every
    /// biome is valid (the `/place structure` command's `b -> true` predicate), so the
    /// start is built wherever the generator puts its point.
    pub fn generate_with(
        self: &Arc<Self>,
        env: &StructureEnv<'_>,
        chunk: ChunkPos,
        references: i32,
        any_biome: bool,
    ) -> StructureStart {
        let Some(generator) = self.generator.as_ref() else {
            return StructureStart::invalid(chunk);
        };
        let mut context = GenerationContext::new(*env, self, chunk);
        context.any_biome = any_biome;
        let Some(stub) = generator.find_generation_point(&mut context) else {
            return StructureStart::invalid(chunk);
        };
        if !context.is_valid_biome(stub.position) {
            return StructureStart::invalid(chunk);
        }
        let mut builder = PiecesBuilder::new();
        (stub.generator)(&mut builder, &mut context);
        if builder.is_empty() {
            return StructureStart::invalid(chunk);
        }
        StructureStart::new(Arc::clone(self), chunk, references, builder.pieces)
    }
}

/// `RandomSpreadType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpreadType {
    /// `linear`.
    #[default]
    Linear,
    /// `triangular`.
    Triangular,
}

/// `StructurePlacement.FrequencyReductionMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrequencyReduction {
    /// `default`.
    #[default]
    Default,
    /// `legacy_type_1`.
    LegacyType1,
    /// `legacy_type_2`.
    LegacyType2,
    /// `legacy_type_3`.
    LegacyType3,
}

/// `StructurePlacement.ExclusionZone`: no start within `chunk_count` chunks of a start
/// chunk of `other_set`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusionZone {
    /// The other set's id.
    pub other_set: String,
    /// The other set's index in [`super::StructureRegistry::sets`].
    pub other_index: usize,
    /// The distance in chunks.
    pub chunk_count: i32,
}

/// The fields every structure placement has.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacementCommon {
    /// `locate_offset`, added to a located chunk's corner (`/locate` and exploration maps).
    pub locate_offset: (i32, i32, i32),
    /// `frequency_reduction_method`.
    pub frequency_reduction: FrequencyReduction,
    /// `frequency` (1.0 keeps every candidate).
    pub frequency: f32,
    /// `salt`.
    pub salt: i32,
    /// `exclusion_zone`.
    pub exclusion_zone: Option<ExclusionZone>,
}

/// `StructurePlacement`: which chunks hold a set's starts.
#[derive(Debug, Clone, PartialEq)]
pub enum StructurePlacement {
    /// `minecraft:random_spread`.
    RandomSpread {
        /// The common fields.
        common: PlacementCommon,
        /// `spacing` (region size in chunks).
        spacing: i32,
        /// `separation` (minimum distance between starts).
        separation: i32,
        /// `spread_type`.
        spread_type: SpreadType,
    },
    /// `minecraft:concentric_rings`.
    ConcentricRings {
        /// The common fields.
        common: PlacementCommon,
        /// `distance`.
        distance: i32,
        /// `spread`.
        spread: i32,
        /// `count`.
        count: i32,
        /// `preferred_biomes`.
        preferred_biomes: BiomeSet,
    },
}

impl StructurePlacement {
    /// The common fields.
    pub const fn common(&self) -> &PlacementCommon {
        match self {
            Self::RandomSpread { common, .. } | Self::ConcentricRings { common, .. } => common,
        }
    }
}

/// One weighted entry of a structure set.
#[derive(Debug, Clone)]
pub struct StructureSelection {
    /// The structure.
    pub structure: Arc<Structure>,
    /// `weight`.
    pub weight: i32,
}

/// One `minecraft:worldgen/structure_set` entry.
#[derive(Debug, Clone)]
pub struct StructureSet {
    /// The registry id (`minecraft:villages`).
    pub id: String,
    /// The registry index.
    pub index: usize,
    /// `structures`, in data order.
    pub structures: Vec<StructureSelection>,
    /// `placement`.
    pub placement: StructurePlacement,
}

// ---------------------------------------------------------------------------------------------
// Starts

/// `StructureStart`: a structure's pieces as generated from one start chunk. An invalid
/// start (no structure, no pieces) records that the chunk was tried.
#[derive(Debug)]
pub struct StructureStart {
    /// The structure; `None` for the invalid start.
    pub structure: Option<Arc<Structure>>,
    /// The start chunk.
    pub chunk: ChunkPos,
    /// `references`.
    pub references: i32,
    /// The pieces, the first being the start piece.
    pub pieces: Vec<Box<dyn Piece>>,
    /// `getBoundingBox()` is computed once, when first asked, like vanilla's cached box:
    /// later piece moves do not change it.
    cached_bbox: OnceLock<BoundingBox>,
}

impl StructureStart {
    /// A valid start.
    pub fn new(
        structure: Arc<Structure>,
        chunk: ChunkPos,
        references: i32,
        pieces: Vec<Box<dyn Piece>>,
    ) -> Self {
        Self {
            structure: Some(structure),
            chunk,
            references,
            pieces,
            cached_bbox: OnceLock::new(),
        }
    }

    /// `INVALID_START` for `chunk`.
    pub fn invalid(chunk: ChunkPos) -> Self {
        Self {
            structure: None,
            chunk,
            references: 0,
            pieces: Vec::new(),
            cached_bbox: OnceLock::new(),
        }
    }

    /// `isValid()`: the start has pieces.
    pub fn is_valid(&self) -> bool {
        self.structure.is_some() && !self.pieces.is_empty()
    }

    /// `getBoundingBox()`: the pieces' box, adjusted by the structure, cached on first use.
    /// `None` for an invalid start.
    pub fn bbox(&self) -> Option<BoundingBox> {
        let structure = self.structure.as_ref()?;
        if let Some(bbox) = self.cached_bbox.get() {
            return Some(*bbox);
        }
        let bbox = structure.adjust_bbox(pieces_bbox(&self.pieces)?);
        Some(*self.cached_bbox.get_or_init(|| bbox))
    }

    /// `canBeReferenced()` (the maximum is one reference).
    pub const fn can_be_referenced(&self) -> bool {
        self.references < 1
    }

    /// `addReference()`.
    pub const fn add_reference(&mut self) {
        self.references += 1;
    }

    /// `placeInChunk`: post-processes every piece intersecting `context.chunk_box` (the
    /// reference position is the first piece's centre at its bottom), then the structure's
    /// `afterPlace`.
    pub fn place_in_chunk(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let Some(first) = self.pieces.first() else {
            return;
        };
        let center_box = first.bbox();
        let center = center_box.center();
        context.reference_pos = BlockPos::new(center.x, center_box.min_y, center.z);
        for piece in &mut self.pieces {
            if piece.bbox().intersects(&context.chunk_box) {
                piece.post_process(context);
            }
        }
        if let Some(generator) = self.structure.as_ref().and_then(|s| s.generator.clone()) {
            generator.after_place(context, &mut self.pieces);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Contexts

/// `Structure.GenerationContext`: what a structure type sees while it finds its start and
/// builds its pieces.
#[derive(Debug)]
pub struct GenerationContext<'g> {
    /// The generator's data and height functions.
    pub env: StructureEnv<'g>,
    /// The structure being generated (its biomes are the valid ones).
    pub structure: &'g Structure,
    /// The start chunk.
    pub chunk: ChunkPos,
    /// The chunk's large-feature random (`setLargeFeatureSeed(seed, x, z)` over a legacy
    /// source).
    pub random: Random,
    /// Every biome is a valid one (`/place structure`'s predicate); natural generation
    /// leaves this false and checks the structure's biome list.
    pub any_biome: bool,
}

impl<'g> GenerationContext<'g> {
    /// The context of `structure` at `chunk`.
    pub fn new(env: StructureEnv<'g>, structure: &'g Structure, chunk: ChunkPos) -> Self {
        Self {
            env,
            structure,
            chunk,
            random: crate::structure::large_feature_random(env.seed, chunk),
            any_biome: false,
        }
    }

    /// `isValidBiome(stub)`: the noise biome at the start position (quart coordinates, from
    /// the climate sampler) is one of the structure's biomes.
    pub fn is_valid_biome(&self, pos: BlockPos) -> bool {
        self.any_biome
            || self.structure.biomes.contains(self.env.noise_biome(
                pos.x >> 2,
                pos.y >> 2,
                pos.z >> 2,
            ))
    }

    /// `couldStructureExistInColumn(x, z, minY, maxY)`.
    pub fn could_structure_exist_in_column(&self, x: i32, z: i32, min_y: i32, max_y: i32) -> bool {
        if self.any_biome {
            return true;
        }
        (min_y >> 2..=max_y >> 2).any(|quart_y| {
            self.structure
                .biomes
                .contains(self.env.noise_biome(x >> 2, quart_y, z >> 2))
        })
    }

    /// `couldValidBiomeExistInTerrainColumn(x, z)`: over the level's whole height.
    pub fn could_valid_biome_exist_in_terrain_column(&self, x: i32, z: i32) -> bool {
        let level = self.env.level;
        self.could_structure_exist_in_column(x, z, level.min_y - 1, level.min_y + level.height - 1)
    }

    /// `couldValidBiomeExistOnTopOfChunkCenter()`.
    pub fn could_valid_biome_exist_on_top_of_chunk_center(&self) -> bool {
        self.could_valid_biome_exist_in_terrain_column(self.chunk.x * 16 + 8, self.chunk.z * 16 + 8)
    }
}

/// What a piece sees while it is post-processed (`postProcess` arguments).
pub struct PostProcessContext<'c, 'a> {
    /// The level being decorated (`WorldGenLevel`).
    pub level: &'c mut FeatureLevel<'a>,
    /// The generator's data and height functions.
    pub env: StructureEnv<'c>,
    /// The decoration random (`setFeatureSeed` for the structure's index and step).
    pub random: &'c mut Random,
    /// The writable box of the chunk being decorated (`chunkBB`).
    pub chunk_box: BoundingBox,
    /// The chunk being decorated.
    pub chunk: ChunkPos,
    /// The start's reference position (set by [`StructureStart::place_in_chunk`]).
    pub reference_pos: BlockPos,
}

impl fmt::Debug for PostProcessContext<'_, '_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PostProcessContext")
            .field("chunk", &self.chunk)
            .field("chunk_box", &self.chunk_box)
            .field("reference_pos", &self.reference_pos)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_sets_rotation_and_mirror() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut header = PieceHeader::new("minecraft:tedp", 0, BoundingBox::new(0, 0, 0, 1, 1, 1));
        header.set_orientation(Some(Direction::West));
        assert_eq!(header.rotation(), Rotation::Clockwise90);
        assert_eq!(header.mirror(), Mirror::LeftRight);
        assert_eq!(header.orientation_data(), 1);
        header.set_orientation(None);
        assert_eq!(header.orientation_data(), -1);
    }

    #[test]
    fn transform_matches_rotation_without_pivot() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let pos = (3, 1, 2);
        assert_eq!(
            transform_pos(pos, Mirror::None, Rotation::Clockwise90, (0, 0, 0)),
            (-2, 1, 3)
        );
        assert_eq!(
            transform_pos(pos, Mirror::LeftRight, Rotation::None, (0, 0, 0)),
            (3, 1, -2)
        );
        assert_eq!(
            transform_pos(pos, Mirror::None, Rotation::Clockwise180, (1, 0, 1)),
            (-1, 1, 0)
        );
    }

    #[test]
    fn mirror_index_matches_vanilla() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(Mirror::LeftRight.mirror_index(0, 16), 8);
        assert_eq!(Mirror::LeftRight.mirror_index(4, 16), 4);
        assert_eq!(Mirror::FrontBack.mirror_index(4, 16), 12);
        assert_eq!(Mirror::FrontBack.mirror_index(12, 16), 4);
        assert_eq!(Rotation::Clockwise90.rotate_index(14, 16), 2);
    }

    #[test]
    fn steps_follow_vanilla_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(
            GenerationStep::decode("surface_structures").map(GenerationStep::index),
            Some(4)
        );
        assert_eq!(
            GenerationStep::decode("strongholds").map(GenerationStep::index),
            Some(5)
        );
    }
}
