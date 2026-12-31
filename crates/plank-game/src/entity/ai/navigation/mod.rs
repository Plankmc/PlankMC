//! Path navigation (M11a design §5 NV, P7, P9): `PathNavigation` and its kinds, the
//! navigator seam's implementation, and the block-update hook of `world::set_block`.
//!
//! A navigation owns the mob's evaluator, its path finder and the maluses the evaluators read
//! (vanilla keeps the maluses on the mob; an amphibious search leaves the water malus at 0 and
//! the navigation keeps what the search left). It follows vanilla's `PathNavigation` with
//! Paper's deltas (P9):
//!
//! * `createPath` drops the targets outside the world border or cancelled by `entity.pathfind`
//!   (after the same-path shortcut);
//! * `moveTo(entity, reach)` stops searching for 40 ticks once more than 10 searches in a row
//!   failed while the mob has no path (the clock is the level's game time, which advances
//!   with the server tick);
//! * `update-pathfinding-on-block-update` is hard-wired on: [`on_block_updated`] recomputes
//!   the paths a collision shape change touches.
//!
//! A navigation built by `Default` (what `MobAi::default` holds) is configured from the mob's
//! type the first time it sees its mob ([`PathNavigation::ensure_for`]); the flags set before
//! (a `FloatGoal` constructor) survive the configuration.
//!
//! Modules (NV): [`ground`], [`water`], [`fly`], [`amphibious`], [`wall_climber`].

pub mod amphibious;
pub mod fly;
pub mod ground;
pub mod wall_climber;
pub mod water;

#[cfg(test)]
mod tests;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::Navigator;
use super::control::MoveControl;
use super::path::cache::PathTypeCache;
use super::path::context::{FallFacts, PathMob, PathfindingContext};
use super::path::evaluator::amphibious::AmphibiousNodeEvaluator;
use super::path::evaluator::fly::FlyNodeEvaluator;
use super::path::evaluator::swim::SwimNodeEvaluator;
use super::path::evaluator::walk::{WalkNodeEvaluator, static_floor_level};
use super::path::evaluator::{EvalFlags, Evaluator, NodeEvaluator};
use super::path::finder::PathFinder;
use super::path::path::{Path, PathNode};
use super::path::types::{EvalKind, Malus, PathType};
use crate::attribute::map::AttributeMap;
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::entity::players::NoPlayers;
use crate::hooks::{Decision, EntityPathfind};
use crate::world::BlockWorld;

/// `FOLLOW_RANGE`.
const FOLLOW_RANGE: &str = "minecraft:follow_range";
/// `STEP_HEIGHT`.
const STEP_HEIGHT: &str = "minecraft:step_height";
/// `MAX_HEALTH`.
const MAX_HEALTH: &str = "minecraft:max_health";
/// `MAX_TIME_RECOMPUTE`: a recompute within this many ticks of the last one is delayed.
const MAX_TIME_RECOMPUTE: i64 = 20;
/// `STUCK_CHECK_INTERVAL`.
const STUCK_CHECK_INTERVAL: i32 = 100;
/// `STUCK_THRESHOLD_DISTANCE_FACTOR`.
const STUCK_THRESHOLD_DISTANCE_FACTOR: f32 = 0.25;
/// The default `requiredPathLength`.
const DEFAULT_REQUIRED_PATH_LENGTH: f32 = 16.0;
/// Paper's failure throttle: more failures than this...
const MAX_FAILURES: i32 = 10;
/// ...stop the searches for this many ticks after the last one.
const FAILURE_COOLDOWN: i64 = 40;

/// Whether this build serves 26.4: its navigation restarts the movement check only on a
/// different path or a passed waypoint (`resetStuckCheck`), where 26.3 restarts it on every
/// accepted `moveTo` and never on a waypoint.
fn is_26_4() -> bool {
    plank_data::game_data::current() == plank_data::GameVersion::V26_4
}

/// The kind of a navigation and its own state.
#[derive(Debug, Clone, PartialEq)]
pub enum NavKind {
    /// `GroundPathNavigation`.
    Ground {
        /// `avoidSun`.
        avoid_sun: bool,
        /// `canPathToTargetsBelowSurface`.
        can_path_below_surface: bool,
    },
    /// `WaterBoundPathNavigation`.
    Water,
    /// `FlyingPathNavigation`.
    Fly,
    /// `AmphibiousPathNavigation`.
    Amphibious,
    /// `WallClimberNavigation`, with its pending target.
    WallClimber {
        /// `pathToPosition` and the speed it was stored with (the tick walks at the
        /// navigation's current speed modifier, as vanilla).
        pending: Option<(BlockPos, f64)>,
    },
}

impl Default for NavKind {
    fn default() -> Self {
        Self::Ground {
            avoid_sun: false,
            can_path_below_surface: false,
        }
    }
}

impl NavKind {
    /// The Java simple name of the navigation class (the oracle's `N` line).
    pub const fn java_name(&self) -> &'static str {
        match self {
            Self::Ground { .. } => "GroundPathNavigation",
            Self::Water => "WaterBoundPathNavigation",
            Self::Fly => "FlyingPathNavigation",
            Self::Amphibious => "AmphibiousPathNavigation",
            Self::WallClimber { .. } => "WallClimberNavigation",
        }
    }

    /// `canNavigateGround`: ground, wall climber and amphibious navigations.
    pub const fn can_navigate_ground(&self) -> bool {
        matches!(
            self,
            Self::Ground { .. } | Self::WallClimber { .. } | Self::Amphibious
        )
    }

    /// A `GroundPathNavigation` (or its wall climber subclass).
    const fn is_ground_class(&self) -> bool {
        matches!(self, Self::Ground { .. } | Self::WallClimber { .. })
    }
}

/// Flags set on a navigation before it was configured (kept by the configuration).
mod set {
    pub const FLOAT: u8 = 1;
    pub const DOORS: u8 = 2;
    pub const SUN: u8 = 4;
    pub const FENCES: u8 = 8;
    pub const BELOW: u8 = 16;
    pub const PASS_DOORS: u8 = 32;
}

/// `PathNavigation`: the path, speed, timers, stuck state, finder and evaluator of a mob.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent navigation state"
)]
pub struct PathNavigation {
    /// The kind.
    pub kind: NavKind,
    /// Whether the navigation was configured from its mob's type.
    configured: bool,
    /// The flags set explicitly (`set::*`).
    explicit: u8,
    /// `nodeEvaluator`.
    evaluator: Evaluator,
    /// `pathFinder`.
    finder: PathFinder,
    /// The mob's maluses (`Mob.pathfindingMalus`).
    malus: Malus,
    /// `path`.
    path: Option<Path>,
    /// `speedModifier`.
    speed_modifier: f64,
    /// `tick`.
    tick: i32,
    /// `lastStuckCheck`.
    last_stuck_check: i32,
    /// `lastStuckCheckPos`.
    last_stuck_check_pos: Vec3,
    /// `timeoutCachedNode` (`Vec3i.ZERO` at first).
    timeout_cached_node: BlockPos,
    /// `timeoutTimer`.
    timeout_timer: i64,
    /// `lastTimeoutCheck`.
    last_timeout_check: i64,
    /// `timeoutLimit`.
    timeout_limit: f64,
    /// `maxDistanceToWaypoint`.
    max_distance_to_waypoint: f32,
    /// `hasDelayedRecomputation`.
    has_delayed_recomputation: bool,
    /// `timeLastRecompute`.
    time_last_recompute: i64,
    /// `targetPos`.
    target_pos: Option<BlockPos>,
    /// `reachRange`.
    reach_range: i32,
    /// `maxVisitedNodesMultiplier`.
    max_visited_nodes_multiplier: f32,
    /// `isStuck`.
    is_stuck: bool,
    /// `requiredPathLength`.
    required_path_length: f32,
    /// `WaterBoundPathNavigation.allowBreaching` (dolphins).
    allow_breaching: bool,
    /// Paper's `lastFailure`: a server tick (`MinecraftServer.currentTick`, frozen ticks
    /// counted), not a game time.
    last_failure: i64,
    /// Paper's `pathfindFailures`.
    pathfind_failures: i32,
}

impl Default for PathNavigation {
    /// A ground navigation with a fresh walk evaluator, not configured yet.
    fn default() -> Self {
        Self {
            kind: NavKind::default(),
            configured: false,
            explicit: 0,
            evaluator: Evaluator::Walk(WalkNodeEvaluator::new(false)),
            finder: PathFinder::new(256),
            malus: Malus::defaults(),
            path: None,
            speed_modifier: 0.0,
            tick: 0,
            last_stuck_check: 0,
            last_stuck_check_pos: Vec3::ZERO,
            timeout_cached_node: BlockPos::new(0, 0, 0),
            timeout_timer: 0,
            last_timeout_check: 0,
            timeout_limit: 0.0,
            max_distance_to_waypoint: 0.5,
            has_delayed_recomputation: false,
            time_last_recompute: 0,
            target_pos: None,
            reach_range: 0,
            max_visited_nodes_multiplier: 1.0,
            is_stuck: false,
            required_path_length: DEFAULT_REQUIRED_PATH_LENGTH,
            allow_breaching: false,
            last_failure: 0,
            pathfind_failures: 0,
        }
    }
}

/// The base `FOLLOW_RANGE` of a fresh mob of type `type_id` (the type's default supplier).
pub fn base_follow_range(type_id: i32) -> f64 {
    let supplier = u16::try_from(type_id)
        .ok()
        .and_then(plank_data::entities::entity_type)
        .and_then(|t| t.attributes)
        .unwrap_or(&[]);
    AttributeMap::with_supplier(supplier).base(FOLLOW_RANGE)
}

/// `Mth.floor(double)`.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
pub(crate) fn floor(value: f64) -> i32 {
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated - 1
    } else {
        truncated
    }
}

/// `BlockPos.containing(v)`.
pub(crate) fn containing(v: Vec3) -> BlockPos {
    BlockPos::new(floor(v.x), floor(v.y), floor(v.z))
}

/// `Vec3.atBottomCenterOf(pos)`.
pub(crate) fn bottom_center(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn length_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

/// `Vec3.normalize`: zero below `1e-5`.
fn normalize(v: Vec3) -> Vec3 {
    let length = length_sqr(v).sqrt();
    if length < 1.0e-5 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// `BlockPos.closerToCenterThan(pos, distance)`: the centre of `block` strictly within
/// `distance` of `pos`.
pub(crate) fn closer_to_center_than(block: BlockPos, pos: Vec3, distance: f64) -> bool {
    let d = sub(
        Vec3::new(
            f64::from(block.x) + 0.5,
            f64::from(block.y) + 0.5,
            f64::from(block.z) + 0.5,
        ),
        pos,
    );
    length_sqr(d) < distance * distance
}

/// The fluid of the block at `pos` is lava.
fn lava_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::physics::state(world.state(pos)).is_some_and(|p| p.fluid.is_lava())
}

/// The fluid of the block at `pos` is water (`#minecraft:water`, `#entity_floatable`).
pub(crate) fn water_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::physics::state(world.state(pos)).is_some_and(|p| p.fluid.is_water())
}

/// `BlockState.isSolidRender` of the block at `pos`.
fn solid_render_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::light::properties(world.state(pos))
        .is_some_and(|p| p.flags & plank_data::light::SOLID_RENDER != 0)
}

/// The block position of `entity`, `None` when it is gone.
fn entity_block_pos(mob: &MobCtx<'_>, entity: EntityRef) -> Option<BlockPos> {
    match entity {
        EntityRef::Stored(id) => mob
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|e| e.base.block_pos()),
        EntityRef::Player(_) => mob.living(entity).map(|facts| containing(facts.pos)),
    }
}

impl PathNavigation {
    /// The navigation of a fresh mob of type `type_id` whose base follow range is
    /// `base_follow_range`: the type's navigation kind, evaluator, flags and maluses
    /// (`profile`), a node cap of `floor(base * 16)` (or `floor(max(base, required) * 16)`
    /// for a type with a required path length other than 16).
    pub fn for_type(type_id: i32, base_follow_range: f64) -> Self {
        let mut nav = Self::default();
        nav.configure(type_id, base_follow_range);
        nav
    }

    /// Configures a navigation built by `Default` from its mob's type (once).
    pub fn ensure_for(&mut self, mob: &MobCtx<'_>) {
        if !self.configured {
            let type_id = mob.type_id();
            self.configure(type_id, base_follow_range(type_id));
        }
    }

    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float casts")]
    fn configure(&mut self, type_id: i32, base_follow_range: f64) {
        let old_flags = self.evaluator.flags();
        let old_kind = self.kind.clone();
        let name = crate::entity::types::type_name(type_id).unwrap_or("");
        if let Some(profile) = super::path::types::profile(type_id) {
            self.kind = profile.nav.clone();
            self.allow_breaching = name == "minecraft:dolphin";
            self.evaluator = match profile.eval {
                EvalKind::Walk => Evaluator::Walk(WalkNodeEvaluator::new(false)),
                EvalKind::Swim => Evaluator::Swim(SwimNodeEvaluator::new(self.allow_breaching)),
                EvalKind::Fly => Evaluator::Fly(FlyNodeEvaluator::new()),
                // The frog's own evaluator prefers shallow swimming.
                EvalKind::Amphibious => {
                    Evaluator::Amphibious(AmphibiousNodeEvaluator::new(name == "minecraft:frog"))
                }
            };
            *self.evaluator.flags_mut() = EvalFlags {
                can_pass_doors: profile.can_pass_doors,
                can_open_doors: profile.can_open_doors,
                can_float: profile.can_float,
                can_walk_over_fences: profile.can_walk_over_fences,
            };
            self.malus = profile.malus;
            self.required_path_length = profile.required_path_length;
        } else {
            self.kind = NavKind::default();
            self.evaluator = Evaluator::Walk(WalkNodeEvaluator::new(false));
            self.malus = Malus::defaults();
            self.required_path_length = DEFAULT_REQUIRED_PATH_LENGTH;
        }
        let cap = if self.required_path_length == DEFAULT_REQUIRED_PATH_LENGTH {
            floor(base_follow_range * 16.0)
        } else {
            let length = (base_follow_range as f32).max(self.required_path_length);
            floor(f64::from(length * 16.0))
        };
        self.finder = PathFinder::new(cap);
        // The flags set before the configuration win.
        let flags = self.evaluator.flags_mut();
        if self.explicit & set::FLOAT != 0
            && !matches!(self.kind, NavKind::Water | NavKind::Amphibious)
        {
            flags.can_float = old_flags.can_float;
        }
        if self.explicit & set::DOORS != 0 {
            flags.can_open_doors = old_flags.can_open_doors;
        }
        if self.explicit & set::PASS_DOORS != 0 {
            flags.can_pass_doors = old_flags.can_pass_doors;
        }
        if self.explicit & set::FENCES != 0 && self.kind.is_ground_class() {
            flags.can_walk_over_fences = old_flags.can_walk_over_fences;
        }
        if let (
            NavKind::Ground {
                avoid_sun: old_sun,
                can_path_below_surface: old_below,
            },
            NavKind::Ground {
                avoid_sun,
                can_path_below_surface,
            },
        ) = (&old_kind, &mut self.kind)
        {
            if self.explicit & set::SUN != 0 {
                *avoid_sun = *old_sun;
            }
            if self.explicit & set::BELOW != 0 {
                *can_path_below_surface = *old_below;
            }
        }
        self.configured = true;
    }

    // ---- accessors ----

    /// The evaluator (`getNodeEvaluator`).
    pub fn evaluator(&self) -> &Evaluator {
        &self.evaluator
    }

    /// The node cap (`pathFinder.maxVisitedNodes`).
    pub fn max_visited_nodes(&self) -> i32 {
        self.finder.max_visited_nodes
    }

    /// The mob's maluses as the navigation keeps them.
    pub fn maluses(&self) -> &Malus {
        &self.malus
    }

    /// The node evaluator's Java simple name (the oracle's `N` line).
    pub fn evaluator_name(&self) -> &'static str {
        match self.evaluator {
            Evaluator::Walk(_) => "WalkNodeEvaluator",
            Evaluator::Swim(_) => "SwimNodeEvaluator",
            Evaluator::Fly(_) => "FlyNodeEvaluator",
            Evaluator::Amphibious(_) => "AmphibiousNodeEvaluator",
        }
    }

    /// `NodeEvaluator.canOpenDoors`.
    pub fn can_open_doors(&self) -> bool {
        self.evaluator.flags().can_open_doors
    }

    /// `NodeEvaluator.canPassDoors`.
    pub fn can_pass_doors(&self) -> bool {
        self.evaluator.flags().can_pass_doors
    }

    /// Sets the mob's malus for `t` (`setPathfindingMalus`).
    pub fn set_malus(&mut self, t: PathType, malus: f32) {
        self.malus.set(t, malus);
    }

    /// `isStuck`.
    pub fn is_stuck(&self) -> bool {
        self.is_stuck
    }

    /// `isInProgress`.
    pub fn is_in_progress(&self) -> bool {
        !Navigator::is_done(self)
    }

    /// `speedModifier`.
    pub fn speed_modifier(&self) -> f64 {
        self.speed_modifier
    }

    /// `hasDelayedRecomputation`.
    pub fn has_delayed_recomputation(&self) -> bool {
        self.has_delayed_recomputation
    }

    /// `getMaxDistanceToWaypoint`.
    pub fn max_distance_to_waypoint(&self) -> f32 {
        self.max_distance_to_waypoint
    }

    /// `getMaxVerticalDistanceToWaypoint`: 0.5 for a water navigation, else 1.
    pub fn max_vertical_distance_to_waypoint(&self) -> f32 {
        if matches!(self.kind, NavKind::Water) {
            0.5
        } else {
            1.0
        }
    }

    /// The path, mutable (a door goal reading its nodes, a test).
    pub fn path_mut(&mut self) -> Option<&mut Path> {
        self.path.as_mut()
    }

    /// `setRequiredPathLength(length)`: also recomputes the node cap from the mob's current
    /// follow range.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float casts")]
    pub fn set_required_path_length(&mut self, mob: &MobCtx<'_>, length: f32) {
        self.ensure_for(mob);
        self.required_path_length = length;
        let max = self.max_path_length(mob);
        self.finder.max_visited_nodes = floor(f64::from(max * 16.0));
    }

    /// `setMaxVisitedNodesMultiplier`.
    pub fn set_max_visited_nodes_multiplier(&mut self, multiplier: f32) {
        self.max_visited_nodes_multiplier = multiplier;
    }

    /// The baby happy ghast's `BabyFlyingPathNavigation` (M11d HG): a flying navigation
    /// (no doors opened, doors passed, floating allowed) with a required path length of 48,
    /// and the node cap recomputed for it.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    pub fn set_flying_baby(&mut self, type_id: i32) {
        self.kind = NavKind::Fly;
        self.evaluator = Evaluator::Fly(FlyNodeEvaluator::new());
        let flags = self.evaluator.flags_mut();
        flags.can_open_doors = false;
        flags.can_pass_doors = true;
        flags.can_float = true;
        self.required_path_length = 48.0;
        let max = (base_follow_range(type_id) as f32).max(self.required_path_length);
        self.finder.max_visited_nodes = floor(f64::from(max * 16.0));
    }

    /// `resetMaxVisitedNodesMultiplier`.
    pub fn reset_max_visited_nodes_multiplier(&mut self) {
        self.max_visited_nodes_multiplier = 1.0;
    }

    /// `setCanPassDoors`.
    pub fn set_can_pass_doors(&mut self, value: bool) {
        self.explicit |= set::PASS_DOORS;
        self.evaluator.flags_mut().can_pass_doors = value;
    }

    /// `setCanWalkOverFences` (ground navigations).
    pub fn set_can_walk_over_fences(&mut self, value: bool) {
        if self.kind.is_ground_class() {
            self.explicit |= set::FENCES;
            self.evaluator.flags_mut().can_walk_over_fences = value;
        }
    }

    /// `setCanPathToTargetsBelowSurface` (ground navigations).
    pub fn set_can_path_below_surface(&mut self, value: bool) {
        if let NavKind::Ground {
            can_path_below_surface,
            ..
        } = &mut self.kind
        {
            self.explicit |= set::BELOW;
            *can_path_below_surface = value;
        }
    }

    // ---- mob facts ----

    /// `getMaxPathLength`: the current follow range, at least the required path length.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    fn max_path_length(&self, mob: &MobCtx<'_>) -> f32 {
        (mob.attribute(FOLLOW_RANGE) as f32).max(self.required_path_length)
    }

    /// The mob as the evaluators see it.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "float attributes in vanilla"
    )]
    pub fn path_mob(&self, mob: &MobCtx<'_>) -> PathMob {
        let base = mob.base();
        let record = mob.mob();
        let environment = mob.environment();
        let block_pos = base.block_pos();
        PathMob {
            pos: base.pos,
            aabb: base.bounding_box(),
            width: base.width,
            height: base.height,
            block_pos,
            on_ground: base.on_ground,
            in_water: base.physics.in_water,
            in_lava: lava_at(&*mob.world, block_pos),
            in_floatable: base.physics.in_water,
            stands_on_lava: crate::entity::mob::kinds::strider::stands_on_lava_kind(record),
            walks_on_powder_snow: crate::living::travel::can_walk_on_powder_snow(
                base.type_id,
                record
                    .mob
                    .equipment
                    .get(plank_items::components::equippable::EquipmentSlot::Feet),
            ),
            step_height: mob.attribute(STEP_HEIGHT) as f32,
            malus: self.malus,
            fall: FallFacts {
                health: record.living.health,
                max_health: mob.attribute(MAX_HEALTH) as f32,
                has_target: record.mob.target.is_some(),
                difficulty: environment.difficulty,
                creeper: matches!(
                    record.species,
                    crate::entity::mob::species::Species::Creeper(_)
                ),
            },
            sea_level: environment.sea_level,
        }
    }

    /// `isInLiquid`: in water or in lava.
    fn in_liquid(mob: &MobCtx<'_>) -> bool {
        let base = mob.base();
        base.physics.in_water || lava_at(&*mob.world, base.block_pos())
    }

    /// `canUpdatePath`.
    fn can_update_path(&self, mob: &MobCtx<'_>) -> bool {
        let passenger = mob.base().vehicle.is_some();
        match self.kind {
            NavKind::Ground { .. } | NavKind::WallClimber { .. } => {
                mob.base().on_ground || Self::in_liquid(mob) || passenger
            }
            NavKind::Water => self.allow_breaching || Self::in_liquid(mob),
            // Vanilla also lets a flying passenger path when it can float and is in a
            // liquid.
            NavKind::Fly => {
                (self.evaluator.flags().can_float && Self::in_liquid(mob)) || !passenger
            }
            NavKind::Amphibious => true,
        }
    }

    /// `getTempMobPos`.
    fn temp_mob_pos(&self, mob: &MobCtx<'_>) -> Vec3 {
        let base = mob.base();
        match self.kind {
            NavKind::Ground { .. } | NavKind::WallClimber { .. } => Vec3::new(
                base.pos.x,
                f64::from(ground::surface_y(mob, self.evaluator.flags().can_float)),
                base.pos.z,
            ),
            NavKind::Water | NavKind::Amphibious => Vec3::new(
                base.pos.x,
                base.pos.y + f64::from(base.height) * 0.5,
                base.pos.z,
            ),
            NavKind::Fly => base.pos,
        }
    }

    /// `getGroundY(target)`.
    fn ground_y(&self, mob: &MobCtx<'_>, target: Vec3) -> f64 {
        match self.kind {
            NavKind::Ground { .. } | NavKind::WallClimber { .. } => {
                let pos = containing(target);
                let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
                if plank_data::blocks::is_air(mob.world.state(below)) {
                    target.y
                } else {
                    static_floor_level(mob.world.as_dyn(), pos)
                }
            }
            NavKind::Water | NavKind::Amphibious | NavKind::Fly => target.y,
        }
    }

    /// `canMoveDirectly(start, stop)`.
    fn can_move_directly(&self, mob: &MobCtx<'_>, start: Vec3, stop: Vec3) -> bool {
        match self.kind {
            NavKind::Ground { .. } | NavKind::WallClimber { .. } => false,
            NavKind::Water | NavKind::Fly => clear_for_movement_between(mob, start, stop),
            NavKind::Amphibious => {
                Self::in_liquid(mob) && clear_for_movement_between(mob, start, stop)
            }
        }
    }

    /// `canCutCorner(type)`.
    pub const fn can_cut_corner(path_type: PathType) -> bool {
        !matches!(
            path_type,
            PathType::FireInNeighbor | PathType::DamagingInNeighbor | PathType::WalkableDoor
        )
    }

    // ---- createPath ----

    /// `createPath(pos, entity, reach)` (Paper's form of `createPath(pos, reach)`): the ground
    /// navigations' loaded-chunk check and surface search, the wall climber's
    /// `pathToPosition`.
    fn create_path_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        entity: Option<EntityRef>,
        reach: i32,
    ) -> Option<Path> {
        self.ensure_for(mob);
        let mut pos = pos;
        let speed = self.speed_modifier;
        match &mut self.kind {
            NavKind::WallClimber { pending } => {
                *pending = Some((pos, speed));
                if !mob.world.is_loaded(pos) {
                    return None;
                }
                pos = ground::find_surface_position(&*mob.world, pos);
            }
            NavKind::Ground {
                can_path_below_surface,
                ..
            } => {
                if !mob.world.is_loaded(pos) {
                    return None;
                }
                if !*can_path_below_surface {
                    pos = ground::find_surface_position(&*mob.world, pos);
                }
            }
            NavKind::Water | NavKind::Fly | NavKind::Amphibious => {}
        }
        self.create_path_in(mob, vec![pos], entity, false, reach)
    }

    /// `createPath(entity, reach)`: the ground, flying and wall climber navigations go through
    /// the target's block position (radius offset 8); the others search from one block higher
    /// (radius offset 16, `above`).
    fn create_path_entity(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path> {
        self.ensure_for(mob);
        let pos = entity_block_pos(mob, target)?;
        match self.kind {
            NavKind::Ground { .. } | NavKind::WallClimber { .. } | NavKind::Fly => {
                self.create_path_pos(mob, pos, Some(target), reach)
            }
            NavKind::Water | NavKind::Amphibious => {
                self.create_path_in(mob, vec![pos], Some(target), true, reach)
            }
        }
    }

    /// `createPath(targets, entity, radiusOffset, above, reach, maxPathLength)`. The region's
    /// radius only bounds what vanilla copies; Plank reads the level (Paper's unloaded chunks
    /// read as blocked either way), so `above` changes nothing here.
    fn create_path_in(
        &mut self,
        mob: &mut MobCtx<'_>,
        mut targets: Vec<BlockPos>,
        entity: Option<EntityRef>,
        above: bool,
        reach: i32,
    ) -> Option<Path> {
        let _ = above;
        let max_path_length = self.max_path_length(mob);
        if targets.is_empty()
            || mob.base().pos.y < f64::from(mob.world.min_y())
            || !self.can_update_path(mob)
        {
            return None;
        }
        if let (Some(path), Some(target_pos)) = (&self.path, self.target_pos)
            && !path.is_done()
            && targets.contains(&target_pos)
        {
            return Some(path.clone());
        }
        // Paper: the world border and `entity.pathfind` drop targets.
        let hooks = mob.hooks();
        let scope = mob.world.context_ref().hook_scope();
        let border = mob.world.world_border();
        let id = mob.id;
        targets.retain(|&pos| {
            border.is_within_bounds_block(pos)
                && !matches!(
                    hooks.entity_pathfind(
                        scope,
                        &EntityPathfind {
                            entity: id,
                            target: entity,
                            pos,
                        },
                    ),
                    Decision::Cancel
                )
        });
        if targets.is_empty() {
            return None;
        }
        let mut path_mob = self.path_mob(mob);
        let mut random = mob.e().clone();
        let path = self.finder.find_path(
            &mut *mob.world,
            &mut self.evaluator,
            &mut path_mob,
            &targets,
            max_path_length,
            reach,
            self.max_visited_nodes_multiplier,
            &mut random,
        );
        *mob.e() = random;
        // An amphibious search leaves the water malus at 0 (vanilla keeps it on the mob).
        self.malus = path_mob.malus;
        if let Some(found) = &path {
            self.target_pos = Some(found.target);
            self.reach_range = reach;
            self.reset_stuck_timeout();
        }
        path
    }

    // ---- moveTo ----

    /// `moveTo(path, speed)`.
    fn move_to(&mut self, mob: &mut MobCtx<'_>, new_path: Option<Path>, speed: f64) -> bool {
        let Some(new_path) = new_path else {
            self.path = None;
            return false;
        };
        let path_changed = !self.path.as_ref().is_some_and(|old| new_path.same_as(old));
        if path_changed {
            self.path = Some(new_path);
        }
        if Navigator::is_done(self) {
            return false;
        }
        self.trim_path(mob);
        if self.path.as_ref().is_none_or(|path| path.nodes.is_empty()) {
            return false;
        }
        self.speed_modifier = speed;
        // 26.4 restarts the movement check only for a different path; 26.3 on every moveTo.
        if path_changed || !is_26_4() {
            let mob_pos = self.temp_mob_pos(mob);
            self.reset_stuck_check(mob_pos);
        }
        true
    }

    /// `trimPath`: cauldron nodes are lifted a block (the next node with them when it is not
    /// higher), then the ground navigation's sun avoidance.
    fn trim_path(&mut self, mob: &MobCtx<'_>) {
        let avoid_sun = self.avoids_sun();
        let Some(path) = self.path.as_mut() else {
            return;
        };
        for i in 0..path.nodes.len() {
            let node = path.nodes[i];
            let next = path.nodes.get(i + 1).copied();
            let state = mob.world.state(node.pos());
            if crate::blocks::families::state::in_static_tag(state, "minecraft:cauldrons") {
                path.replace(i, node.moved(node.x, node.y + 1, node.z));
                if let Some(next) = next
                    && node.y >= next.y
                {
                    path.replace(i + 1, node.moved(next.x, node.y + 1, next.z));
                }
            }
        }
        if avoid_sun {
            ground::trim_sun(mob, path);
        }
    }

    /// `avoidSun` of a ground navigation (vanilla's spiders never set it on their wall
    /// climber navigation).
    fn avoids_sun(&self) -> bool {
        matches!(
            self.kind,
            NavKind::Ground {
                avoid_sun: true,
                ..
            }
        )
    }

    // ---- tick ----

    /// `tick`.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>, moves: &mut MoveControl) {
        self.ensure_for(mob);
        // M11d BE: `Bee.createNavigation`'s anonymous navigation does not tick while the bee
        // pollinates (the pollinate goal drives the move control then).
        if let crate::entity::mob::species::Species::Bee(data) = &mob.mob().species
            && data.pollinating
        {
            return;
        }
        if matches!(self.kind, NavKind::WallClimber { .. }) && Navigator::is_done(self) {
            wall_climber::tick_pending(self, mob, moves);
            return;
        }
        self.tick += 1;
        if self.has_delayed_recomputation {
            self.recompute_path(mob);
        }
        if Navigator::is_done(self) {
            return;
        }
        if self.can_update_path(mob) {
            self.follow_the_path(mob);
        } else if let Some(path) = &self.path
            && !path.is_done()
        {
            let base = mob.base();
            let next = path.entity_pos_at(path.next, base.width);
            let advance = if matches!(self.kind, NavKind::Fly) {
                base.block_pos() == containing(next)
            } else {
                let temp = self.temp_mob_pos(mob);
                temp.y > next.y
                    && !base.on_ground
                    && floor(temp.x) == floor(next.x)
                    && floor(temp.z) == floor(next.z)
            };
            if advance {
                if let Some(path) = &mut self.path {
                    path.advance();
                }
                // 26.4's advancePath restarts the movement check; 26.3 advances directly.
                if is_26_4() {
                    let mob_pos = self.temp_mob_pos(mob);
                    self.reset_stuck_check(mob_pos);
                }
            }
        }
        if let Some(path) = &self.path
            && !path.is_done()
        {
            let target = path.entity_pos_at(path.next, mob.base().width);
            let y = self.ground_y(mob, target);
            moves.set_wanted_position(target.x, y, target.z, self.speed_modifier);
        }
    }

    /// `followThePath`: passes the next node when reached or cut, then watches for being stuck.
    fn follow_the_path(&mut self, mob: &MobCtx<'_>) {
        let mob_pos = self.temp_mob_pos(mob);
        let width = mob.base().width;
        self.max_distance_to_waypoint = if width > 0.75 {
            width / 2.0
        } else {
            0.75 - width / 2.0
        };
        let Some(next) = self.path.as_ref().and_then(Path::next_node).copied() else {
            return;
        };
        // The corner cut is only asked about a node the mob has not reached.
        if self.has_reached(mob, &next)
            || (Self::can_cut_corner(next.ty) && self.should_target_next_node(mob, mob_pos))
        {
            if let Some(path) = &mut self.path {
                path.advance();
            }
            // 26.4's advancePath restarts the movement check; 26.3 advances directly.
            if is_26_4() {
                self.reset_stuck_check(mob_pos);
            }
        }
        self.do_stuck_detection(mob, mob_pos);
    }

    /// Whether the mob's own position is within the waypoint tolerance of `node`: its column's
    /// centre in x and z, its floor in y.
    fn has_reached(&self, mob: &MobCtx<'_>, node: &PathNode) -> bool {
        let pos = mob.base().pos;
        let sideways = f64::from(self.max_distance_to_waypoint);
        (pos.x - (f64::from(node.x) + 0.5)).abs() < sideways
            && (pos.z - (f64::from(node.z) + 0.5)).abs() < sideways
            && (pos.y - f64::from(node.y)).abs()
                < f64::from(self.max_vertical_distance_to_waypoint())
    }

    /// `shouldTargetNextNodeInDirection(mobPos)`.
    fn should_target_next_node(&self, mob: &MobCtx<'_>, mob_pos: Vec3) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        if path.next + 1 >= path.nodes.len() {
            return false;
        }
        let current = bottom_center(path.nodes[path.next].pos());
        if length_sqr(sub(mob_pos, current)) >= 4.0 {
            return false;
        }
        let next_entity_pos = path.entity_pos_at(path.next, mob.base().width);
        if self.can_move_directly(mob, mob_pos, next_entity_pos) {
            return true;
        }
        let following = bottom_center(path.nodes[path.next + 1].pos());
        let to_current = sub(current, mob_pos);
        let to_following = sub(following, mob_pos);
        let current_sqr = length_sqr(to_current);
        let following_sqr = length_sqr(to_following);
        if following_sqr >= current_sqr && current_sqr >= 0.5 {
            return false;
        }
        let a = normalize(to_current);
        let b = normalize(to_following);
        b.x * a.x + b.y * a.y + b.z * a.z < 0.0
    }

    /// `doStuckDetection(mobPos)`: the movement check once per interval, then the node timeout.
    fn do_stuck_detection(&mut self, mob: &MobCtx<'_>, mob_pos: Vec3) {
        let speed = mob.mob().mob.body.speed;
        if self.tick - self.last_stuck_check > STUCK_CHECK_INTERVAL {
            let pace = if speed >= 1.0 { speed } else { speed * speed };
            let required = f64::from(pace * 100.0 * STUCK_THRESHOLD_DISTANCE_FACTOR);
            // Decided against the old snapshot, which is replaced afterwards.
            self.is_stuck =
                length_sqr(sub(mob_pos, self.last_stuck_check_pos)) < required * required;
            if self.is_stuck {
                self.path = None;
            }
            self.reset_stuck_check(mob_pos);
        }
        // A path dropped just above is no longer timed.
        self.check_node_timeout(mob, mob_pos, speed);
    }

    /// Drops the path when the mob takes three times the expected time to reach its next node.
    fn check_node_timeout(&mut self, mob: &MobCtx<'_>, mob_pos: Vec3, speed: f32) {
        let Some(path) = self.path.as_ref().filter(|path| !path.is_done()) else {
            return;
        };
        let heading = path.nodes[path.next].pos();
        let now = mob.game_time();
        if heading == self.timeout_cached_node {
            self.timeout_timer += now - self.last_timeout_check;
        } else {
            self.timeout_cached_node = heading;
            let distance = length_sqr(sub(mob_pos, bottom_center(heading))).sqrt();
            self.timeout_limit = if speed > 0.0 {
                distance / f64::from(speed) * 20.0
            } else {
                0.0
            };
        }
        #[allow(clippy::cast_precision_loss, reason = "vanilla's long to double")]
        let waited = self.timeout_timer as f64;
        if self.timeout_limit > 0.0 && waited > self.timeout_limit * 3.0 {
            self.reset_stuck_timeout();
            self.path = None;
        }
        self.last_timeout_check = now;
    }

    /// `resetStuckCheck`: restarts the 100-tick movement check at `mob_pos`.
    fn reset_stuck_check(&mut self, mob_pos: Vec3) {
        self.last_stuck_check = self.tick;
        self.last_stuck_check_pos = mob_pos;
    }

    /// `resetTimeout` (named `resetStuckTimeout` in 26.3): the per-node timeout and the
    /// stuck flag, not the movement check.
    fn reset_stuck_timeout(&mut self) {
        self.timeout_cached_node = BlockPos::new(0, 0, 0);
        self.timeout_timer = 0;
        self.timeout_limit = 0.0;
        self.is_stuck = false;
    }

    // ---- recompute ----

    /// `shouldRecomputePath(pos)` for a mob at `mob_pos`: not while a recompute is delayed;
    /// with a live path, whether the centre of `pos` is closer than the nodes left to the
    /// midpoint of the end node and the mob.
    pub fn should_recompute_path(&self, mob_pos: Vec3, pos: BlockPos) -> bool {
        if self.has_delayed_recomputation {
            return false;
        }
        let Some(path) = &self.path else {
            return false;
        };
        if path.is_done() || path.nodes.is_empty() {
            return false;
        }
        let Some(end) = path.end_node() else {
            return false;
        };
        let middle = Vec3::new(
            f64::midpoint(f64::from(end.x), mob_pos.x),
            f64::midpoint(f64::from(end.y), mob_pos.y),
            f64::midpoint(f64::from(end.z), mob_pos.z),
        );
        #[allow(clippy::cast_precision_loss, reason = "a node count")]
        let left = (path.nodes.len() - path.next) as f64;
        closer_to_center_than(pos, middle, left)
    }

    /// `recomputePath`: delayed within 20 ticks of the last one or while the path cannot be
    /// updated; otherwise a new path to the target position (through the kind's
    /// `createPath(pos, reach)`, without `moveTo`'s trim or stuck reset).
    pub fn recompute_path(&mut self, mob: &mut MobCtx<'_>) {
        self.ensure_for(mob);
        if mob.game_time() - self.time_last_recompute <= MAX_TIME_RECOMPUTE
            || !self.can_update_path(mob)
        {
            self.has_delayed_recomputation = true;
        } else if let Some(target) = self.target_pos {
            self.path = None;
            let reach = self.reach_range;
            self.path = self.create_path_pos(mob, target, None, reach);
            self.time_last_recompute = mob.game_time();
            self.has_delayed_recomputation = false;
        }
    }

    /// A block update this navigation hears (an `AiNote::BlockUpdated` or a pending update
    /// of the detached mob): recompute when it touches the path.
    pub fn block_updated(&mut self, mob: &mut MobCtx<'_>, pos: BlockPos) {
        if self.should_recompute_path(mob.base().pos, pos) {
            self.recompute_path(mob);
        }
    }

    /// Design §3.1 rule 3: the block updates the detached mob missed
    /// ([`crate::entity::mob::MobTickScratch::pending`]), heard now, in order. The holder of
    /// the detached AI calls it right after the mob's own `set_block` (and before putting the
    /// AI back).
    pub fn flush_pending(&mut self, mob: &mut MobCtx<'_>) {
        let pending = std::mem::take(&mut mob.world.context().mob_tick.pending);
        for pos in pending {
            self.block_updated(mob, pos);
        }
    }
}

/// `isClearForMovementBetween(mob, start, stop, fluids)`: a collider ray from `start` to the
/// middle height of `stop` misses. Fluids never stop it here (the flying navigation's
/// fluid-blocked ray is not modelled; no reference mob flies).
fn clear_for_movement_between(mob: &MobCtx<'_>, start: Vec3, stop: Vec3) -> bool {
    let to = Vec3::new(stop.x, stop.y + f64::from(mob.base().height) * 0.5, stop.z);
    crate::interaction::clip::clip_collider(mob.world.as_dyn(), start, to, false).is_none()
}

impl Navigator for PathNavigation {
    fn move_to_pos(&mut self, mob: &mut MobCtx<'_>, x: f64, y: f64, z: f64, speed: f64) -> bool {
        let path = self.create_path_pos(mob, containing(Vec3::new(x, y, z)), None, 1);
        self.move_to(mob, path, speed)
    }

    fn move_to_entity(&mut self, mob: &mut MobCtx<'_>, target: EntityRef, speed: f64) -> bool {
        self.ensure_for(mob);
        if let NavKind::WallClimber { .. } = self.kind {
            let path = self.create_path_entity(mob, target, 0);
            if path.is_some() {
                return self.move_to(mob, path, speed);
            }
            if let Some(pos) = entity_block_pos(mob, target) {
                self.kind = NavKind::WallClimber {
                    pending: Some((pos, speed)),
                };
            }
            self.speed_modifier = speed;
            return true;
        }
        self.move_to_entity_reach(mob, target, 1, speed)
    }

    fn move_to_entity_reach(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
        speed: f64,
    ) -> bool {
        self.ensure_for(mob);
        // Paper's failure throttle, by the server tick.
        let now = mob.world.context_ref().entities.activation.server_tick();
        if self.pathfind_failures > MAX_FAILURES
            && self.path.is_none()
            && now < self.last_failure + FAILURE_COOLDOWN
        {
            return false;
        }
        let path = self.create_path_entity(mob, target, reach);
        if path.is_some() && self.move_to(mob, path, speed) {
            self.last_failure = 0;
            self.pathfind_failures = 0;
            true
        } else {
            self.pathfind_failures += 1;
            self.last_failure = now;
            false
        }
    }

    fn create_path_to_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path> {
        self.create_path_pos(mob, pos, None, reach)
    }

    fn create_path_to_positions(
        &mut self,
        mob: &mut MobCtx<'_>,
        targets: &[BlockPos],
        reach: i32,
    ) -> Option<Path> {
        self.ensure_for(mob);
        self.create_path_in(mob, targets.to_vec(), None, false, reach)
    }

    fn create_path_to_entity(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path> {
        self.create_path_entity(mob, target, reach)
    }

    fn move_to_path(&mut self, mob: &mut MobCtx<'_>, path: Option<Path>, speed: f64) -> bool {
        self.ensure_for(mob);
        self.move_to(mob, path, speed)
    }

    fn is_done(&self) -> bool {
        self.path.as_ref().is_none_or(Path::is_done)
    }

    fn is_stuck(&self) -> bool {
        self.is_stuck
    }

    fn stop(&mut self) {
        self.path = None;
    }

    fn path(&self) -> Option<&Path> {
        self.path.as_ref()
    }

    fn target_pos(&self) -> Option<BlockPos> {
        self.target_pos
    }

    fn set_speed_modifier(&mut self, speed: f64) {
        self.speed_modifier = speed;
    }

    fn set_can_float(&mut self, value: bool) {
        if !matches!(self.kind, NavKind::Water | NavKind::Amphibious) {
            self.explicit |= set::FLOAT;
            self.evaluator.flags_mut().can_float = value;
        }
    }

    fn can_float(&self) -> bool {
        self.evaluator.flags().can_float
    }

    fn set_can_open_doors(&mut self, value: bool) {
        self.explicit |= set::DOORS;
        self.evaluator.flags_mut().can_open_doors = value;
    }

    fn set_can_path_below_surface(&mut self, value: bool) {
        PathNavigation::set_can_path_below_surface(self, value);
    }

    fn set_avoid_sun(&mut self, value: bool) {
        if let NavKind::Ground { avoid_sun, .. } = &mut self.kind {
            self.explicit |= set::SUN;
            *avoid_sun = value;
        }
    }

    fn is_ground(&self) -> bool {
        self.kind.can_navigate_ground()
    }

    fn is_stable_destination(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        let world = mob.world.as_dyn();
        // M11c1 NF: `Strider.StriderPathNavigation.isStableDestination` also accepts lava.
        if crate::entity::mob::kinds::strider::stands_on_lava_kind(mob.mob())
            && matches!(self.kind, NavKind::Ground { .. })
            && plank_data::blocks::block_of_state(world.state(pos))
                .is_some_and(|block| block.name == "minecraft:lava")
        {
            return true;
        }
        match self.kind {
            NavKind::Ground { .. } | NavKind::WallClimber { .. } => solid_render_at(world, below),
            NavKind::Water => !solid_render_at(world, pos),
            // M11d BE: `Bee`'s flying navigation only needs a non-air block below.
            NavKind::Fly if crate::entity::mob::kinds::bee::is_bee(&mob.mob().species) => {
                !plank_data::blocks::is_air(world.state(below))
            }
            NavKind::Fly => crate::blocks::support::is_face_sturdy(
                world.state(pos),
                plank_data::shapes::Face::Up,
                plank_data::physics::SupportType::Full,
            ),
            NavKind::Amphibious => {
                match crate::entity::mob::kinds::turtle::stable_destination(mob, pos) {
                    Some(stable) => stable,
                    None => !plank_data::blocks::is_air(world.state(below)),
                }
            }
        }
    }

    fn walkable_at(&mut self, mob: &MobCtx<'_>, x: i32, y: i32, z: i32) -> bool {
        self.ensure_for(mob);
        let path_mob = self.path_mob(mob);
        let mut cache = PathTypeCache::default();
        let mut cx = PathfindingContext {
            world: mob.world.as_dyn(),
            cache: &mut cache,
            mob_pos: path_mob.block_pos,
        };
        self.evaluator.path_type(&mut cx, &path_mob, x, y, z) == PathType::Walkable
    }

    fn malus(&self, path_type: PathType) -> f32 {
        self.malus.get(path_type)
    }

    fn set_malus(&mut self, path_type: PathType, malus: f32) {
        self.malus.set(path_type, malus);
    }

    fn set_visited_nodes_multiplier(&mut self, multiplier: f32) {
        PathNavigation::set_max_visited_nodes_multiplier(self, multiplier);
    }

    fn reset_visited_nodes_multiplier(&mut self) {
        PathNavigation::reset_max_visited_nodes_multiplier(self);
    }
}

/// Whether the collision shapes `old` and `state` at `pos` differ
/// (`Shapes.joinIsNotEmpty(old, new, NOT_SAME)`): the unions of their boxes cover different
/// volumes.
fn shapes_differ(world: &dyn BlockWorld, pos: BlockPos, old: u16, state: u16) -> bool {
    let context = CollisionContext::empty();
    let a = collision_shape_for(world, old, pos, &context);
    let b = collision_shape_for(world, state, pos, &context);
    !same_volume(&a, &b)
}

/// Whether two box unions cover the same volume: every cell of the grid their faces cut has
/// the same coverage.
pub(crate) fn same_volume(a: &[Aabb], b: &[Aabb]) -> bool {
    if a == b {
        return true;
    }
    let axis = |i: usize| {
        let mut values: Vec<f64> = a
            .iter()
            .chain(b)
            .flat_map(|aabb| [aabb[i], aabb[i + 3]])
            .collect();
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    };
    let (xs, ys, zs) = (axis(0), axis(1), axis(2));
    let covered = |shape: &[Aabb], p: [f64; 3]| {
        shape
            .iter()
            .any(|aabb| (0..3).all(|i| aabb[i] < p[i] && p[i] < aabb[i + 3]))
    };
    for x in xs.windows(2) {
        for y in ys.windows(2) {
            for z in zs.windows(2) {
                let p = [
                    f64::midpoint(x[0], x[1]),
                    f64::midpoint(y[0], y[1]),
                    f64::midpoint(z[0], z[1]),
                ];
                if covered(a, p) != covered(b, p) {
                    return false;
                }
            }
        }
    }
    true
}

/// The block at `pos` changed from `old` to `state` with a client update
/// (`ServerLevel.sendBlockUpdated`'s navigation part): the path type cache forgets it (PF);
/// when the collision shape changed, every navigating mob whose path it touches recomputes
/// (in the store's navigating order). The detached mob (design §3.1 rule 3) is skipped: the
/// position waits in [`crate::entity::mob::MobTickScratch::pending`] for
/// [`PathNavigation::flush_pending`].
pub fn on_block_updated(world: &mut dyn BlockWorld, pos: BlockPos, old: u16, state: u16) {
    super::path::cache::invalidate(world, pos);
    if !shapes_differ(world.as_dyn(), pos, old, state) {
        return;
    }
    let detached = world.context_ref().mob_tick.detached;
    let ids = world.context_ref().entities.navigating().to_vec();
    for id in ids {
        if detached == Some(id) {
            world.context().mob_tick.pending.push(pos);
            continue;
        }
        let Some(mut ai) = take_ai(world, id) else {
            continue;
        };
        let mut players = NoPlayers;
        {
            let mut mob = MobCtx {
                world: &mut *world,
                players: &mut players,
                id,
            };
            ai.navigation.block_updated(&mut mob, pos);
        }
        if let Some(EntityKind::Mob(mob)) = world
            .context()
            .entities
            .get_mut(id)
            .map(|entity| &mut entity.kind)
        {
            mob.ai = Some(ai);
        }
    }
}

/// Takes the attached AI of the mob `id` out of its record.
fn take_ai(world: &mut dyn BlockWorld, id: i32) -> Option<Box<super::MobAi>> {
    match world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        Some(EntityKind::Mob(mob)) => mob.ai.take(),
        _ => None,
    }
}
