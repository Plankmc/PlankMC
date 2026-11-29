//! Path types (M11a design §3.5 PF, P3): the 27 types, the default maluses, the
//! per-state `isPathfindable` table, the raw type of a block and the mobs' path profiles.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    clippy::struct_excessive_bools,
    reason = "SK stub: PF fills the bodies and drops this allow"
)]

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

    /// `getMalus()`: the default malus.
    pub const fn default_malus(self) -> f32 {
        0.0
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

/// `BlockState.isPathfindable(mode)`, from the per-state table (P3.1).
pub fn is_pathfindable(state: u16, mode: PathMode) -> bool {
    false
}

/// `WalkNodeEvaluator.getPathTypeFromState`: the raw type of the block at `pos`.
pub fn raw_path_type(world: &dyn BlockWorld, pos: BlockPos) -> PathType {
    PathType::Blocked
}

/// The navigation, evaluator, door and float flags and maluses of a mob type.
#[derive(Debug, Clone, PartialEq)]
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
}

/// The path profile of mob type `type_id` (the six and the golden's probe mobs).
pub fn profile(type_id: i32) -> Option<MobPathProfile> {
    None
}
