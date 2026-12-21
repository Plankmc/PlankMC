//! Path types (M11a design §3.5 PF, P3): the 27 types, the default maluses, the
//! per-state `isPathfindable` table, the raw type of a block and the mobs' path profiles.

use std::sync::OnceLock;

use plank_data::blocks::{self, BLOCKS};
use plank_data::physics::{self, Fluid};
use plank_data::tags::{Tag, registry_tag};
use plank_types::BlockPos;

use crate::entity::ai::navigation::NavKind;
use crate::world::BlockWorld;

/// `PathType`, its ordinals the golden's digits `0..q`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[repr(u8)]
pub enum PathType {
    /// `BLOCKED`.
    #[default]
    Blocked,
    /// `OPEN`.
    Open,
    /// `WALKABLE`.
    Walkable,
    /// `WALKABLE_DOOR`.
    WalkableDoor,
    /// `TRAPDOOR`.
    Trapdoor,
    /// `POWDER_SNOW`.
    PowderSnow,
    /// `ON_TOP_OF_POWDER_SNOW`.
    OnTopOfPowderSnow,
    /// `FENCE`.
    Fence,
    /// `LAVA`.
    Lava,
    /// `WATER`.
    Water,
    /// `WATER_BORDER`.
    WaterBorder,
    /// `RAIL`.
    Rail,
    /// `UNPASSABLE_RAIL`.
    UnpassableRail,
    /// `FIRE_IN_NEIGHBOR`.
    FireInNeighbor,
    /// `FIRE`.
    Fire,
    /// `DAMAGING_IN_NEIGHBOR`.
    DamagingInNeighbor,
    /// `DAMAGING`.
    Damaging,
    /// `DOOR_OPEN`.
    DoorOpen,
    /// `DOOR_WOOD_CLOSED`.
    DoorWoodClosed,
    /// `DOOR_IRON_CLOSED`.
    DoorIronClosed,
    /// `BREACH`.
    Breach,
    /// `LEAVES`.
    Leaves,
    /// `STICKY_HONEY`.
    StickyHoney,
    /// `COCOA`.
    Cocoa,
    /// `DAMAGE_CAUTIOUS`.
    DamageCautious,
    /// `ON_TOP_OF_TRAPDOOR`.
    OnTopOfTrapdoor,
    /// `BIG_MOBS_CLOSE_TO_DANGER`.
    BigMobsCloseToDanger,
}

impl PathType {
    /// The number of path types.
    pub const COUNT: usize = 27;

    /// Every type in ordinal order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Blocked,
        Self::Open,
        Self::Walkable,
        Self::WalkableDoor,
        Self::Trapdoor,
        Self::PowderSnow,
        Self::OnTopOfPowderSnow,
        Self::Fence,
        Self::Lava,
        Self::Water,
        Self::WaterBorder,
        Self::Rail,
        Self::UnpassableRail,
        Self::FireInNeighbor,
        Self::Fire,
        Self::DamagingInNeighbor,
        Self::Damaging,
        Self::DoorOpen,
        Self::DoorWoodClosed,
        Self::DoorIronClosed,
        Self::Breach,
        Self::Leaves,
        Self::StickyHoney,
        Self::Cocoa,
        Self::DamageCautious,
        Self::OnTopOfTrapdoor,
        Self::BigMobsCloseToDanger,
    ];

    /// `getMalus()`: the default malus (P3; below 0 is impassable).
    pub const fn default_malus(self) -> f32 {
        match self {
            Self::Blocked
            | Self::PowderSnow
            | Self::Fence
            | Self::Lava
            | Self::UnpassableRail
            | Self::Damaging
            | Self::DoorWoodClosed
            | Self::DoorIronClosed
            | Self::Leaves => -1.0,
            Self::Water
            | Self::WaterBorder
            | Self::FireInNeighbor
            | Self::DamagingInNeighbor
            | Self::StickyHoney => 8.0,
            Self::Fire => 16.0,
            Self::Breach | Self::BigMobsCloseToDanger => 4.0,
            _ => 0.0,
        }
    }

    /// The type of ordinal `ordinal` (`None` past the last).
    pub fn from_ordinal(ordinal: u8) -> Option<Self> {
        Self::ALL.get(usize::from(ordinal)).copied()
    }

    /// The golden's digit of the type: its ordinal in base 36 (`0..9`, `a..q`).
    pub fn digit(self) -> char {
        char::from_digit(u32::from(self as u8), 36).unwrap_or('?')
    }

    /// The vanilla name (`WALKABLE_DOOR`).
    pub const fn java_name(self) -> &'static str {
        match self {
            Self::Blocked => "BLOCKED",
            Self::Open => "OPEN",
            Self::Walkable => "WALKABLE",
            Self::WalkableDoor => "WALKABLE_DOOR",
            Self::Trapdoor => "TRAPDOOR",
            Self::PowderSnow => "POWDER_SNOW",
            Self::OnTopOfPowderSnow => "ON_TOP_OF_POWDER_SNOW",
            Self::Fence => "FENCE",
            Self::Lava => "LAVA",
            Self::Water => "WATER",
            Self::WaterBorder => "WATER_BORDER",
            Self::Rail => "RAIL",
            Self::UnpassableRail => "UNPASSABLE_RAIL",
            Self::FireInNeighbor => "FIRE_IN_NEIGHBOR",
            Self::Fire => "FIRE",
            Self::DamagingInNeighbor => "DAMAGING_IN_NEIGHBOR",
            Self::Damaging => "DAMAGING",
            Self::DoorOpen => "DOOR_OPEN",
            Self::DoorWoodClosed => "DOOR_WOOD_CLOSED",
            Self::DoorIronClosed => "DOOR_IRON_CLOSED",
            Self::Breach => "BREACH",
            Self::Leaves => "LEAVES",
            Self::StickyHoney => "STICKY_HONEY",
            Self::Cocoa => "COCOA",
            Self::DamageCautious => "DAMAGE_CAUTIOUS",
            Self::OnTopOfTrapdoor => "ON_TOP_OF_TRAPDOOR",
            Self::BigMobsCloseToDanger => "BIG_MOBS_CLOSE_TO_DANGER",
        }
    }
    /// The `PathType` registry tag of 26.4 (`isForState`), `None` when the type has none.
    pub const fn data_tag(self) -> Option<&'static str> {
        match self {
            Self::Open => Some("minecraft:pathfinding/open"),
            Self::Trapdoor => Some("minecraft:pathfinding/drop_down"),
            Self::PowderSnow => Some("minecraft:pathfinding/powder_snow"),
            Self::Rail => Some("minecraft:pathfinding/rails"),
            Self::Damaging => Some("minecraft:pathfinding/damaging"),
            Self::Leaves => Some("minecraft:pathfinding/leaves"),
            Self::StickyHoney => Some("minecraft:pathfinding/sticky"),
            Self::Cocoa => Some("minecraft:pathfinding/avoid_in_air"),
            Self::DamageCautious => Some("minecraft:pathfinding/damage_cautious"),
            _ => None,
        }
    }
}

/// A mob's malus per path type (after construction: `Animal`, `Chicken`, ...).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Malus(pub [f32; PathType::COUNT]);

impl Default for Malus {
    fn default() -> Self {
        Self([0.0; PathType::COUNT])
    }
}

impl Malus {
    /// Every type at its default malus (a mob without overrides).
    pub fn defaults() -> Self {
        let mut malus = [0.0; PathType::COUNT];
        for t in PathType::ALL {
            malus[t as usize] = t.default_malus();
        }
        Self(malus)
    }

    /// `getPathfindingMalus(t)`.
    pub fn get(&self, t: PathType) -> f32 {
        self.0[t as usize]
    }

    /// `setPathfindingMalus(t, malus)`.
    pub fn set(&mut self, t: PathType, malus: f32) {
        self.0[t as usize] = malus;
    }
}

/// `PathComputationType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    /// `LAND`.
    Land,
    /// `WATER`.
    Water,
    /// `AIR`.
    Air,
}

/// The evaluator a mob's navigation uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalKind {
    /// `WalkNodeEvaluator`.
    Walk,
    /// `SwimNodeEvaluator`.
    Swim,
    /// `FlyNodeEvaluator`.
    Fly,
    /// `AmphibiousNodeEvaluator`.
    Amphibious,
}

// ---------------------------------------------------------------------------------------------
// The per-state table
// ---------------------------------------------------------------------------------------------

// One table entry: the raw type in the low 5 bits, then pathfindable for LAND, WATER and AIR,
// computed once per version from the block data.
const LAND: u8 = 0x20;
const WATER: u8 = 0x40;
const AIR: u8 = 0x80;
const TYPE_MASK: u8 = 0x1f;

fn table() -> &'static [u8] {
    // One table per version: the block data (and the 26.4 path tags) differ between them.
    static TABLES: [OnceLock<Vec<u8>>; 2] = [OnceLock::new(), OnceLock::new()];
    let version = plank_data::game_data::current();
    let slot = match version {
        plank_data::GameVersion::V26_3 => &TABLES[0],
        plank_data::GameVersion::V26_4 => &TABLES[1],
    };
    slot.get_or_init(|| build_table(version))
}

/// The `isPathfindable` rule of a block class (P3.1), resolved through vanilla's class
/// hierarchy: the classes that override it and the subclasses that inherit an override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathfindableRule {
    /// The base rule: LAND and AIR when the collision shape is not a full block, WATER when the
    /// fluid is water.
    Default,
    /// Never pathfindable.
    Never,
    /// Slabs: LAND and AIR never, WATER when the fluid is water.
    Slab,
    /// Shelves and copper golem statues: only WATER, when the fluid is water.
    WaterOnly,
    /// Doors and fence gates: LAND and AIR when open, WATER never.
    OpenGate,
    /// Trapdoors: LAND and AIR when open, WATER when waterlogged.
    Trapdoor,
    /// Snow layers: LAND below 5 layers, nothing else.
    Snow,
    /// Powder snow: always.
    Always,
    /// Liquid blocks: unless lava.
    Liquid,
    /// Vegetation: AIR when the block has no collision, otherwise the base rule.
    Vegetation,
}

#[allow(
    clippy::too_many_lines,
    reason = "one list of vanilla's block classes reads best in one place"
)]
fn pathfindable_rule(class: &str) -> PathfindableRule {
    use PathfindableRule as R;
    match class {
        "AnvilBlock"
        | "AzaleaBlock"
        | "BambooStalkBlock"
        | "BedBlock"
        | "StrawBedBlock"
        | "BellBlock"
        | "BrewingStandBlock"
        | "CactusBlock"
        | "CakeBlock"
        | "SculkSensorBlock"
        | "CalibratedSculkSensorBlock"
        | "CampfireBlock"
        | "CandleCakeBlock"
        | "CauldronBlock"
        | "LavaCauldronBlock"
        | "LayeredCauldronBlock"
        | "ChainBlock"
        | "WeatheringCopperChainBlock"
        | "ChestBlock"
        | "CopperChestBlock"
        | "TrappedChestBlock"
        | "WeatheringCopperChestBlock"
        | "ChorusPlantBlock"
        | "CocoaBlock"
        | "ComposterBlock"
        | "ConduitBlock"
        | "DecoratedPotBlock"
        | "DragonEggBlock"
        | "DriedGhastBlock"
        | "EnchantingTableBlock"
        | "EndPortalFrameBlock"
        | "EndRodBlock"
        | "LightningRodBlock"
        | "WeatheringLightningRodBlock"
        | "EnderChestBlock"
        | "FarmlandBlock"
        | "FenceBlock"
        | "IronBarsBlock"
        | "StainedGlassPaneBlock"
        | "WeatheringCopperBarsBlock"
        | "FlowerPotBlock"
        | "GrindstoneBlock"
        | "HeavyCoreBlock"
        | "HopperBlock"
        | "LanternBlock"
        | "WeatheringLanternBlock"
        | "LecternBlock"
        | "MovingPistonBlock"
        | "MudBlock"
        | "PathBlock"
        | "PistonBaseBlock"
        | "PistonHeadBlock"
        | "PointedDripstoneBlock"
        | "SulfurSpikeBlock"
        | "RespawnAnchorBlock"
        | "SeaPickleBlock"
        | "ShelfMushroomBlock"
        | "SkullBlock"
        | "WallSkullBlock"
        | "PlayerHeadBlock"
        | "PlayerWallHeadBlock"
        | "PiglinWallSkullBlock"
        | "WitherSkullBlock"
        | "WitherWallSkullBlock"
        | "SnifferEggBlock"
        | "SoulSandBlock"
        | "StairBlock"
        | "WeatheringCopperStairBlock"
        | "StonecutterBlock"
        | "WallBlock"
        | "WallHangingSignBlock" => R::Never,
        "SlabBlock" | "WeatheringCopperSlabBlock" => R::Slab,
        "ShelfBlock" | "CopperGolemStatueBlock" | "WeatheringCopperGolemStatueBlock" => {
            R::WaterOnly
        }
        "DoorBlock" | "WeatheringCopperDoorBlock" | "FenceGateBlock" => R::OpenGate,
        "TrapDoorBlock" | "WeatheringCopperTrapDoorBlock" => R::Trapdoor,
        "SnowLayerBlock" => R::Snow,
        "PowderSnowBlock" => R::Always,
        "LiquidBlock" => R::Liquid,
        "AttachedStemBlock"
        | "BeetrootBlock"
        | "BushBlock"
        | "CactusFlowerBlock"
        | "CarrotBlock"
        | "CropBlock"
        | "DoublePlantBlock"
        | "DryVegetationBlock"
        | "EyeblossomBlock"
        | "FireflyBushBlock"
        | "FlowerBedBlock"
        | "FlowerBlock"
        | "LeafLitterBlock"
        | "LilyPadBlock"
        | "MangrovePropaguleBlock"
        | "MushroomBlock"
        | "NetherFungusBlock"
        | "NetherRootsBlock"
        | "NetherSproutsBlock"
        | "NetherWartBlock"
        | "PitcherCropBlock"
        | "PotatoBlock"
        | "SaplingBlock"
        | "SeagrassBlock"
        | "ShortDryGrassBlock"
        | "SmallDripleafBlock"
        | "StemBlock"
        | "SweetBerryBushBlock"
        | "TallDryGrassBlock"
        | "TallFlowerBlock"
        | "TallGrassBlock"
        | "TallSeagrassBlock"
        | "TorchflowerCropBlock"
        | "WitherRoseBlock" => R::Vegetation,
        _ => R::Default,
    }
}

fn is_door_class(class: &str) -> bool {
    matches!(class, "DoorBlock" | "WeatheringCopperDoorBlock")
}

fn is_rail_class(class: &str) -> bool {
    matches!(
        class,
        "RailBlock" | "PoweredRailBlock" | "DetectorRailBlock"
    )
}

fn is_leaves_class(class: &str) -> bool {
    matches!(
        class,
        "LeavesBlock"
            | "MangroveLeavesBlock"
            | "TintedParticleLeavesBlock"
            | "UntintedParticleLeavesBlock"
    )
}

fn block_tag(name: &str) -> Option<&'static Tag> {
    registry_tag("minecraft:block", name)
}

fn in_tag(tag: Option<&'static Tag>, block_index: usize) -> bool {
    tag.is_some_and(|t| u32::try_from(block_index).is_ok_and(|id| t.contains(id)))
}

/// The block tags the raw type reads.
struct RawTags {
    trapdoors: Option<&'static Tag>,
    speleothems: Option<&'static Tag>,
    fire: Option<&'static Tag>,
    campfires: Option<&'static Tag>,
    fences: Option<&'static Tag>,
    walls: Option<&'static Tag>,
    /// 26.4's `PathType.isForState` tags in registry order (empty in 26.3).
    path: Vec<(PathType, Option<&'static Tag>)>,
}

/// The facts of one state the raw type reads.
struct StateFacts<'a> {
    state: u16,
    index: usize,
    name: &'a str,
    class: &'a str,
    fluid: Fluid,
    land: bool,
}

/// `getPathTypeFromState` (P3.1): the first matching rule wins. 26.4 reads the `PathType`
/// registry tags first ([`PathType::data_tag`]); 26.3 has the hard-coded block checks.
fn raw_rule(tags: &RawTags, s: &StateFacts<'_>, v26_4: bool) -> PathType {
    let is_true = |name: &str| blocks::property_of(s.state, name) == Some("true");
    let name = s.name;
    if v26_4 {
        for &(path_type, tag) in &tags.path {
            if in_tag(tag, s.index) {
                return path_type;
            }
        }
    } else if blocks::is_air(s.state) {
        return PathType::Open;
    } else if in_tag(tags.trapdoors, s.index)
        || name == "minecraft:lily_pad"
        || name == "minecraft:big_dripleaf"
    {
        return PathType::Trapdoor;
    } else if name == "minecraft:powder_snow" {
        return PathType::PowderSnow;
    } else if name == "minecraft:cactus" || name == "minecraft:sweet_berry_bush" {
        return PathType::Damaging;
    } else if name == "minecraft:honey_block" {
        return PathType::StickyHoney;
    } else if name == "minecraft:cocoa" {
        return PathType::Cocoa;
    } else if name == "minecraft:wither_rose" || in_tag(tags.speleothems, s.index) {
        return PathType::DamageCautious;
    }
    if s.fluid.is_lava() {
        PathType::Lava
    } else if in_tag(tags.fire, s.index)
        || name == "minecraft:lava"
        || name == "minecraft:magma_block"
        || (in_tag(tags.campfires, s.index) && is_true("lit"))
        || name == "minecraft:lava_cauldron"
    {
        PathType::Fire
    } else if is_door_class(s.class) {
        if is_true("open") {
            PathType::DoorOpen
        } else if name == "minecraft:iron_door" {
            PathType::DoorIronClosed
        } else {
            PathType::DoorWoodClosed
        }
    } else if !v26_4 && is_rail_class(s.class) {
        PathType::Rail
    } else if !v26_4 && is_leaves_class(s.class) {
        PathType::Leaves
    } else if in_tag(tags.fences, s.index)
        || in_tag(tags.walls, s.index)
        || (s.class == "FenceGateBlock" && !is_true("open"))
    {
        PathType::Fence
    } else if !s.land {
        PathType::Blocked
    } else if s.fluid.is_water() {
        PathType::Water
    } else {
        PathType::Open
    }
}

fn build_table(version: plank_data::GameVersion) -> Vec<u8> {
    let tags = RawTags {
        trapdoors: block_tag("minecraft:trapdoors"),
        speleothems: block_tag("minecraft:speleothems"),
        fire: block_tag("minecraft:fire"),
        campfires: block_tag("minecraft:campfires"),
        fences: block_tag("minecraft:fences"),
        walls: block_tag("minecraft:walls"),
        path: if version == plank_data::GameVersion::V26_4 {
            PathType::ALL
                .iter()
                .filter_map(|t| t.data_tag().map(|name| (*t, block_tag(name))))
                .collect()
        } else {
            Vec::new()
        },
    };
    let v26_4 = version == plank_data::GameVersion::V26_4;
    let count = usize::try_from(blocks::STATE_COUNT).unwrap_or(0);
    let mut table = vec![PathType::Blocked as u8; count];
    for (index, block) in BLOCKS.iter().enumerate() {
        let class = physics::block(index).map_or("Block", |b| b.class);
        let rule = pathfindable_rule(class);
        let first = usize::from(block.first_state);
        for offset in 0..block.state_count() {
            let Ok(state) = u16::try_from(first + offset) else {
                continue;
            };
            let props = physics::state(state);
            let fluid = props.map_or(Fluid::Empty, |p| p.fluid);
            let full = props.is_some_and(|p| p.full_collision);
            let no_collision = props.is_none_or(|p| p.collision_shape().is_empty());
            let prop = |name: &str| blocks::property_of(state, name);
            let is_true = |name: &str| prop(name) == Some("true");
            let water = fluid.is_water();
            let (land, in_water, air) = match rule {
                PathfindableRule::Default => (!full, water, !full),
                PathfindableRule::Never => (false, false, false),
                PathfindableRule::Slab | PathfindableRule::WaterOnly => (false, water, false),
                PathfindableRule::OpenGate => (is_true("open"), false, is_true("open")),
                PathfindableRule::Trapdoor => {
                    (is_true("open"), is_true("waterlogged"), is_true("open"))
                }
                PathfindableRule::Snow => (
                    prop("layers")
                        .and_then(|l| l.parse::<u8>().ok())
                        .is_some_and(|l| l < 5),
                    false,
                    false,
                ),
                PathfindableRule::Always => (true, true, true),
                PathfindableRule::Liquid => {
                    let lava = block.name == "minecraft:lava";
                    (!lava, !lava, !lava)
                }
                PathfindableRule::Vegetation => (!full, water, no_collision || !full),
            };
            let facts = StateFacts {
                state,
                index,
                name: block.name,
                class,
                fluid,
                land,
            };
            let raw = raw_rule(&tags, &facts, v26_4);
            if let Some(entry) = table.get_mut(first + offset) {
                *entry = raw as u8
                    | if land { LAND } else { 0 }
                    | if in_water { WATER } else { 0 }
                    | if air { AIR } else { 0 };
            }
        }
    }
    table
}

/// `BlockState.isPathfindable(mode)`, from the per-state table (P3.1).
pub fn is_pathfindable(state: u16, mode: PathMode) -> bool {
    let bit = match mode {
        PathMode::Land => LAND,
        PathMode::Water => WATER,
        PathMode::Air => AIR,
    };
    table()
        .get(usize::from(state))
        .is_some_and(|entry| entry & bit != 0)
}

/// `WalkNodeEvaluator.getPathTypeFromState` of a block state (no level read).
pub fn raw_type_of_state(state: u16) -> PathType {
    table()
        .get(usize::from(state))
        .and_then(|entry| PathType::from_ordinal(entry & TYPE_MASK))
        .unwrap_or(PathType::Blocked)
}

/// `WalkNodeEvaluator.getPathTypeFromState`: the raw type of the block at `pos`. With Paper's
/// "do not load chunks during pathfinding", an unloaded chunk reads as `BLOCKED` (P9.2).
pub fn raw_path_type(world: &dyn BlockWorld, pos: BlockPos) -> PathType {
    world
        .state_if_loaded(pos)
        .map_or(PathType::Blocked, raw_type_of_state)
}

// ---------------------------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------------------------

/// The navigation, evaluator, door and float flags and maluses of a mob type.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent evaluator flags"
)]
pub struct MobPathProfile {
    /// The navigation kind.
    pub nav: NavKind,
    /// The evaluator.
    pub eval: EvalKind,
    /// `canOpenDoors`.
    pub can_open_doors: bool,
    /// `canPassDoors`.
    pub can_pass_doors: bool,
    /// `canFloat`.
    pub can_float: bool,
    /// `canWalkOverFences`.
    pub can_walk_over_fences: bool,
    /// The maluses.
    pub malus: Malus,
    /// `PathNavigation.requiredPathLength` after construction (16; 48 for villagers): the
    /// floor of the max path length and, times 16, of the node cap.
    pub required_path_length: f32,
}

#[derive(Clone, Copy)]
enum Nav {
    Ground,
    Climber,
    Fly,
    Water,
    Amphibious,
}

/// Navigation, evaluator, can open doors, can pass doors, can float, required path length and
/// the maluses that differ from the defaults.
type ProfileRow = (
    Nav,
    EvalKind,
    bool,
    bool,
    bool,
    f32,
    &'static [(PathType, f32)],
);

/// The path profile of mob type `type_id`: the six reference mobs, the golden's probe mobs and
/// every other mob of the oracle's `N` lines whose navigation is one of the five kinds.
pub fn profile(type_id: i32) -> Option<MobPathProfile> {
    let name = crate::entity::types::type_name(type_id)?;
    let (nav, eval, can_open_doors, can_pass_doors, can_float, required_path_length, overrides) =
        profile_row(name)?;
    let mut malus = Malus::defaults();
    for &(t, m) in overrides {
        malus.set(t, m);
    }
    Some(MobPathProfile {
        nav: match nav {
            Nav::Ground => NavKind::Ground {
                avoid_sun: false,
                can_path_below_surface: false,
            },
            Nav::Climber => NavKind::WallClimber { pending: None },
            Nav::Fly => NavKind::Fly,
            Nav::Water => NavKind::Water,
            Nav::Amphibious => NavKind::Amphibious,
        },
        eval,
        can_open_doors,
        can_pass_doors,
        can_float,
        can_walk_over_fences: false,
        malus,
        required_path_length,
    })
}

#[rustfmt::skip]
fn profile_row(name: &str) -> Option<ProfileRow> {
    Some(match name {
        "minecraft:allay" => (Nav::Fly, EvalKind::Fly, false, true, true, 48.0, &[]),
        // M11d BE: `Bee.createNavigation` is a `FlyingPathNavigation` (doors closed, no
        // floating, required path length 48) with the bee's maluses.
        "minecraft:bee" => (Nav::Fly, EvalKind::Fly, false, true, false, 48.0,
            &[(PathType::Fire, -1.0), (PathType::Water, -1.0),
              (PathType::WaterBorder, 16.0), (PathType::Cocoa, -1.0),
              (PathType::Fence, -1.0)]),
        "minecraft:armadillo" | "minecraft:camel" | "minecraft:camel_husk" | "minecraft:cat"
        | "minecraft:cow" | "minecraft:donkey" | "minecraft:happy_ghast" | "minecraft:horse"
        | "minecraft:mooshroom" | "minecraft:mule" | "minecraft:ocelot" | "minecraft:panda"
        | "minecraft:pig" | "minecraft:polar_bear" | "minecraft:rabbit" | "minecraft:sheep"
        | "minecraft:wandering_trader" | "minecraft:zombie_horse" =>
            (Nav::Ground, EvalKind::Walk, false, true, true, 16.0, ANIMAL),
        "minecraft:axolotl" => (Nav::Amphibious, EvalKind::Amphibious, false, true, false, 16.0,
            &[(PathType::Water, 0.0), (PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0)]),
        // M11d FR: `Frog.FrogPathNavigation` is amphibious, preferring shallow swimming, with
        // the water malus 4 and the trapdoor malus -1 of the frog constructor.
        "minecraft:frog" => (Nav::Amphibious, EvalKind::Amphibious, false, true, false, 16.0,
            &[(PathType::Water, 4.0), (PathType::Trapdoor, -1.0)]),
        "minecraft:turtle" => (Nav::Amphibious, EvalKind::Amphibious, false, true, false, 16.0,
            &[(PathType::Water, 0.0), (PathType::DoorIronClosed, -1.0),
              (PathType::DoorWoodClosed, -1.0), (PathType::DoorOpen, -1.0)]),
        "minecraft:bat" | "minecraft:bogged" | "minecraft:ender_dragon" | "minecraft:ghast"
        | "minecraft:giant" | "minecraft:frostbite" | "minecraft:husk" | "minecraft:iron_golem" | "minecraft:parched"
        | "minecraft:phantom" | "minecraft:shulker" | "minecraft:skeleton"
        | "minecraft:snow_golem" | "minecraft:stray" | "minecraft:zoglin" | "minecraft:zombie"
        | "minecraft:zombie_villager" =>
            (Nav::Ground, EvalKind::Walk, false, true, false, 16.0, &[]),
        "minecraft:blaze" => (Nav::Ground, EvalKind::Walk, false, true, false, 16.0,
            &[(PathType::Lava, 8.0), (PathType::Water, -1.0), (PathType::FireInNeighbor, 0.0),
              (PathType::Fire, 0.0)]),
        "minecraft:breeze" => (Nav::Ground, EvalKind::Walk, false, true, false, 16.0,
            &[(PathType::Fire, -1.0), (PathType::OnTopOfTrapdoor, -1.0)]),
        "minecraft:cave_spider" | "minecraft:spider" =>
            (Nav::Climber, EvalKind::Walk, false, true, true, 16.0, &[]),
        "minecraft:chicken" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0,
            &[(PathType::Water, 0.0), (PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0)]),
        "minecraft:cod" | "minecraft:dolphin" | "minecraft:elder_guardian" | "minecraft:guardian"
        | "minecraft:pufferfish" | "minecraft:salmon" | "minecraft:tadpole"
        | "minecraft:tropical_fish" =>
            (Nav::Water, EvalKind::Swim, false, false, false, 16.0, &[(PathType::Water, 0.0)]),
        "minecraft:copper_golem" => (Nav::Ground, EvalKind::Walk, true, true, false, 48.0,
            &[(PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0),
              (PathType::DamagingInNeighbor, 16.0)]),
        "minecraft:creeper" | "minecraft:endermite" | "minecraft:evoker" | "minecraft:illusioner"
        | "minecraft:magma_cube" | "minecraft:pillager" | "minecraft:silverfish"
        | "minecraft:slime" | "minecraft:sulfur_cube" | "minecraft:vex" | "minecraft:vindicator"
        | "minecraft:witch" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0, &[]),
        "minecraft:drowned" => (Nav::Amphibious, EvalKind::Amphibious, false, true, false, 16.0,
            &[(PathType::Water, 0.0)]),
        "minecraft:enderman" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0,
            &[(PathType::Water, -1.0)]),
        "minecraft:fox" => (Nav::Ground, EvalKind::Walk, false, true, true, 32.0,
            &[(PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0),
              (PathType::DamagingInNeighbor, 0.0), (PathType::Damaging, 0.0)]),
        "minecraft:glow_squid" | "minecraft:squid" =>
            (Nav::Ground, EvalKind::Walk, false, true, false, 16.0, &[(PathType::Water, 0.0)]),
        "minecraft:goat" | "minecraft:wolf" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0,
            &[(PathType::OnTopOfPowderSnow, -1.0), (PathType::FireInNeighbor, 16.0),
              (PathType::Fire, -1.0)]),
        "minecraft:hoglin" | "minecraft:skeleton_horse" =>
            (Nav::Ground, EvalKind::Walk, false, true, false, 16.0, ANIMAL),
        "minecraft:llama" | "minecraft:trader_llama" =>
            (Nav::Ground, EvalKind::Walk, false, true, true, 40.0, ANIMAL),
        "minecraft:nautilus" | "minecraft:zombie_nautilus" =>
            (Nav::Water, EvalKind::Swim, false, false, false, 16.0,
             &[(PathType::Water, 0.0), (PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0)]),
        "minecraft:parrot" => (Nav::Fly, EvalKind::Fly, false, true, true, 16.0,
            &[(PathType::FireInNeighbor, -1.0), (PathType::Fire, -1.0), (PathType::Cocoa, -1.0)]),
        "minecraft:piglin" | "minecraft:piglin_brute" =>
            (Nav::Ground, EvalKind::Walk, true, true, false, 16.0, ANIMAL),
        "minecraft:ravager" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0,
            &[(PathType::Leaves, 0.0)]),
        "minecraft:sniffer" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0,
            &[(PathType::OnTopOfPowderSnow, -1.0), (PathType::Water, -1.0),
              (PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0),
              (PathType::DamageCautious, -1.0)]),
        "minecraft:villager" => (Nav::Ground, EvalKind::Walk, true, true, true, 48.0, ANIMAL),
        "minecraft:wither" => (Nav::Fly, EvalKind::Fly, false, true, true, 16.0, &[]),
        // M11c2 WD: `Warden`'s constructor maluses (walk navigation, can float).
        "minecraft:warden" => (Nav::Ground, EvalKind::Walk, false, true, true, 16.0,
            &[(PathType::PowderSnow, 8.0), (PathType::Lava, 8.0),
              (PathType::UnpassableRail, 0.0), (PathType::FireInNeighbor, 0.0),
              (PathType::Fire, 0.0), (PathType::Damaging, 8.0)]),
        "minecraft:wither_skeleton" | "minecraft:zombified_piglin" =>
            (Nav::Ground, EvalKind::Walk, false, true, false, 16.0, &[(PathType::Lava, 8.0)]),
        _ => return None,
    })
}

/// `Animal`'s maluses (and every other mob with the same two).
const ANIMAL: &[(PathType, f32)] = &[(PathType::FireInNeighbor, 16.0), (PathType::Fire, -1.0)];

#[cfg(test)]
mod tests {
    use super::*;

    fn state(text: &str) -> u16 {
        crate::entity::nbt::parse_state(text).unwrap()
    }

    #[test]
    fn default_maluses_follow_the_table() {
        assert_eq!(PathType::Blocked.default_malus(), -1.0);
        assert_eq!(PathType::Water.default_malus(), 8.0);
        assert_eq!(PathType::Fire.default_malus(), 16.0);
        assert_eq!(PathType::Breach.default_malus(), 4.0);
        assert_eq!(PathType::BigMobsCloseToDanger.default_malus(), 4.0);
        assert_eq!(PathType::Cocoa.default_malus(), 0.0);
        assert_eq!(PathType::BigMobsCloseToDanger.digit(), 'q');
    }

    #[test]
    fn pathfindable_modes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let slab = state("oak_slab[type=bottom,waterlogged=true]");
        assert!(!is_pathfindable(slab, PathMode::Land));
        assert!(is_pathfindable(slab, PathMode::Water));
        let trapdoor = state("oak_trapdoor[open=true,waterlogged=false]");
        assert!(is_pathfindable(trapdoor, PathMode::Land));
        assert!(!is_pathfindable(trapdoor, PathMode::Water));
        assert!(!is_pathfindable(state("stone"), PathMode::Land));
        assert!(is_pathfindable(state("air"), PathMode::Land));
        assert!(is_pathfindable(state("snow[layers=4]"), PathMode::Land));
        assert!(!is_pathfindable(state("snow[layers=5]"), PathMode::Land));
        assert!(!is_pathfindable(state("lava"), PathMode::Water));
        assert!(is_pathfindable(state("short_grass"), PathMode::Air));
    }

    #[test]
    fn raw_types() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(raw_type_of_state(state("air")), PathType::Open);
        assert_eq!(raw_type_of_state(state("stone")), PathType::Blocked);
        assert_eq!(raw_type_of_state(state("water")), PathType::Water);
        assert_eq!(raw_type_of_state(state("lava")), PathType::Lava);
        assert_eq!(
            raw_type_of_state(state("iron_door")),
            PathType::DoorIronClosed
        );
        assert_eq!(
            raw_type_of_state(state("oak_door")),
            PathType::DoorWoodClosed
        );
        assert_eq!(raw_type_of_state(state("rail")), PathType::Rail);
        assert_eq!(raw_type_of_state(state("oak_leaves")), PathType::Leaves);
        assert_eq!(
            raw_type_of_state(state("campfire[lit=true]")),
            PathType::Fire
        );
        assert_eq!(
            raw_type_of_state(state("campfire[lit=false]")),
            PathType::Blocked
        );
        assert_eq!(
            raw_type_of_state(state("oak_fence_gate[open=true]")),
            PathType::Open
        );
        assert_eq!(
            raw_type_of_state(state("oak_fence_gate[open=false]")),
            PathType::Fence
        );
    }

    #[test]
    fn profiles_of_the_six() {
        let id = |n: &str| crate::entity::types::type_id(n).unwrap();
        let cow = profile(id("minecraft:cow")).unwrap();
        assert!(cow.can_float);
        assert_eq!(cow.malus.get(PathType::Fire), -1.0);
        assert_eq!(cow.malus.get(PathType::FireInNeighbor), 16.0);
        let chicken = profile(id("minecraft:chicken")).unwrap();
        assert_eq!(chicken.malus.get(PathType::Water), 0.0);
        let zombie = profile(id("minecraft:zombie")).unwrap();
        assert!(!zombie.can_float && zombie.can_pass_doors && !zombie.can_open_doors);
        assert_eq!(zombie.malus, Malus::defaults());
        let villager = profile(id("minecraft:villager")).unwrap();
        assert_eq!(villager.required_path_length, 48.0);
        for n in [
            "minecraft:husk",
            "minecraft:skeleton",
            "minecraft:armadillo",
        ] {
            assert_eq!(profile(id(n)).unwrap().eval, EvalKind::Walk, "{n}");
        }
    }
    /// 26.4 reads the `PathType` registry tags (`pathfinding/*`) instead of the hard-coded
    /// block checks. The shipped data resolves to the same types as the old checks (the
    /// 26.4-only icicle is `DAMAGE_CAUTIOUS` through `#pathfinding/damage_cautious`), so
    /// nothing changes on the wire or in the world; 26.3 keeps its own table.
    #[test]
    fn v26_4_path_types_come_from_the_pathfinding_tags() {
        use plank_data::GameVersion;
        plank_mojang::testing::install_registries().expect("official server jar");

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            for (text, expected) in [
                ("icicle", PathType::DamageCautious),
                ("oak_trapdoor", PathType::Trapdoor),
                ("lily_pad", PathType::Trapdoor),
                ("honey_block", PathType::StickyHoney),
                ("cocoa", PathType::Cocoa),
                ("oak_leaves", PathType::Leaves),
                ("rail", PathType::Rail),
                ("powder_snow", PathType::PowderSnow),
                ("cactus", PathType::Damaging),
                ("air", PathType::Open),
            ] {
                assert_eq!(raw_type_of_state(state(text)), expected, "{text}");
            }
        });
        // 26.3's hard-coded checks (icicle does not exist there).
        plank_data::game_data::with_version(GameVersion::V26_3, || {
            assert_eq!(
                raw_type_of_state(state("honey_block")),
                PathType::StickyHoney
            );
            assert_eq!(raw_type_of_state(state("oak_leaves")), PathType::Leaves);
        });
    }

    mod golden {
        use crate::entity::ai::path::fixture::{
            OTHER_PROBES, WALK_PROBES, compare, load_digests, oracle_pathtype, oracle_text,
            pathtype_hazard_lines, pathtype_state_lines, walk_probes, write_digest,
        };

        const DIGEST: &str = include_str!("../testdata/pathtype.digest");

        fn oracle_walk() -> Option<std::collections::BTreeMap<String, String>> {
            oracle_text("pathtype.txt").map(|t| oracle_pathtype(&t, &WALK_PROBES, "Bw:", "Cw:"))
        }

        /// Every block state's raw and static types and the walk probes' pairs, at the cell
        /// and as its floor (the `B` lines).
        #[test]
        fn walk_states_match_the_oracle() {
            plank_mojang::testing::install_registries().expect("official server jar");
            let expected = load_digests(DIGEST);
            let mut probes = walk_probes();
            let lines = pathtype_state_lines(&mut probes, "Bw:");
            let oracle = oracle_walk();
            let matched = compare("pathtype B", &expected, "Bw:", &lines, oracle.as_ref());
            let expected = match plank_data::game_data::current() {
                plank_data::GameVersion::V26_3 => plank_data::registry::static_registry_for(
                    plank_data::GameVersion::V26_3,
                    "minecraft:block",
                )
                .unwrap()
                .len(),
                plank_data::GameVersion::V26_4 => plank_data::blocks::BLOCKS.len(),
            };
            assert_eq!(matched, expected);
        }

        /// The hazards around an air cell, with and without a floor (the `C` lines).
        #[test]
        fn walk_hazards_match_the_oracle() {
            plank_mojang::testing::install_registries().expect("official server jar");
            let expected = load_digests(DIGEST);
            let mut probes = walk_probes();
            let lines = pathtype_hazard_lines(&mut probes, "Cw:");
            let oracle = oracle_walk();
            let matched = compare("pathtype C", &expected, "Cw:", &lines, oracle.as_ref());
            assert_eq!(matched, 16);
        }

        /// Regenerates `pathtype.digest` (both projections) from the oracle text.
        #[test]
        #[ignore = "writes testdata/pathtype.digest from PLANK_M11_ORACLE_DIR"]
        fn write_pathtype_digest() {
            let text = oracle_text("pathtype.txt").expect("PLANK_M11_ORACLE_DIR with pathtype.txt");
            let mut entries: Vec<(String, String)> = Vec::new();
            entries.extend(oracle_pathtype(&text, &WALK_PROBES, "Bw:", "Cw:"));
            entries.extend(oracle_pathtype(&text, &OTHER_PROBES, "Bo:", "Co:"));
            write_digest("pathtype.digest", &entries);
        }
    }
}
