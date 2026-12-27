//! The ender dragon's phase machine (`EnderDragonPhase`, `DragonPhaseInstance` and the
//! `EnderDragonPhaseManager`): the eleven phases, their state and their transitions.
//!
//! The phases are, in vanilla's id order: holding pattern (0), strafe player (1), landing
//! approach (2), landing (3), takeoff (4), sitting flaming (5), sitting scanning (6), sitting
//! attacking (7), charging player (8), dying (9) and hover (10, the default).
//!
//! A phase instance keeps its fields across switches (`EnderDragonPhaseManager.getPhase`
//! reuses one instance per phase): the flame count of the flaming phase survives a scan, a
//! path survives a re-entry. `begin`/`end` are the vanilla hooks.
//!
//! Draws: the phases draw from `E` (the dragon's random) only where the reference does: the
//! holding pattern's node choice and target height, the landing approach's target height, the
//! takeoff's, the strafe's, and the flaming phase's cloud (server side: none).

#![allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float math casts explicitly"
)]

pub mod approach;
pub mod combat;
pub mod dying;
pub mod holding;
pub mod landing;
pub mod sitting;
pub mod takeoff;

use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::entity::ai::LivingFacts;
use crate::entity::ai::sensing::{Sensing, line_of_sight};
use crate::entity::ai::targeting::{TargetingConditions, visibility_percent_with};
use crate::entity::mob::kinds::ender_dragon::flight::{
    DragonFlightHistory, DragonNodes, DragonPath,
};
use crate::entity::mob::kinds::ender_dragon::{TYPE, can_attack_player};
use crate::entity::mob::player_facts;
use crate::world::BlockWorld;
/// The eleven dragon phases (`EnderDragonPhase`), in id order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum DragonPhase {
    /// 0: circle the island.
    HoldingPattern = 0,
    /// 1: fly at a player and shoot.
    StrafePlayer = 1,
    /// 2: head for the podium.
    LandingApproach = 2,
    /// 3: land on the podium.
    Landing = 3,
    /// 4: leave the podium.
    Takeoff = 4,
    /// 5: breathe dragon fire while sitting.
    SittingFlaming = 5,
    /// 6: look for a player while sitting.
    SittingScanning = 6,
    /// 7: roar while sitting.
    SittingAttacking = 7,
    /// 8: charge a player.
    ChargingPlayer = 8,
    /// 9: the death animation.
    Dying = 9,
    /// 10: hover in place (the default).
    #[default]
    Hovering = 10,
}

/// The number of phases.
pub const PHASE_COUNT: usize = 11;

impl DragonPhase {
    /// `getId`.
    pub const fn id(self) -> i32 {
        self as i32
    }

    /// `getById`: an unknown id (and 0) is the holding pattern.
    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::StrafePlayer,
            2 => Self::LandingApproach,
            3 => Self::Landing,
            4 => Self::Takeoff,
            5 => Self::SittingFlaming,
            6 => Self::SittingScanning,
            7 => Self::SittingAttacking,
            8 => Self::ChargingPlayer,
            9 => Self::Dying,
            10 => Self::Hovering,
            _ => Self::HoldingPattern,
        }
    }

    /// The vanilla phase name (`toString`'s name), and the fixture option's spelling.
    pub const fn name(self) -> &'static str {
        match self {
            Self::HoldingPattern => "HoldingPattern",
            Self::StrafePlayer => "StrafePlayer",
            Self::LandingApproach => "LandingApproach",
            Self::Landing => "Landing",
            Self::Takeoff => "Takeoff",
            Self::SittingFlaming => "SittingFlaming",
            Self::SittingScanning => "SittingScanning",
            Self::SittingAttacking => "SittingAttacking",
            Self::ChargingPlayer => "ChargingPlayer",
            Self::Dying => "Dying",
            Self::Hovering => "Hover",
        }
    }

    /// The phase named `name`: the trace fixture's `phase=` option spells short names
    /// (`holding`), matched as a prefix of the vanilla name, case-insensitively; an exact name
    /// wins over a prefix (`landing` is the landing phase, not the approach).
    pub fn by_name(name: &str) -> Option<Self> {
        let wanted = name.trim().to_ascii_lowercase();
        let all: Vec<Self> = (0..PHASE_COUNT)
            .map(|id| Self::from_id(i32::try_from(id).unwrap_or(0)))
            .collect();
        all.iter()
            .copied()
            .find(|phase| phase.name().eq_ignore_ascii_case(&wanted))
            .or_else(|| {
                all.iter()
                    .copied()
                    .find(|phase| phase.name().to_ascii_lowercase().starts_with(&wanted))
            })
    }
}

/// `TargetingConditions.MIN_VISIBILITY_DISTANCE_FOR_INVISIBLE_TARGET`.
const MIN_VISIBILITY_DISTANCE: f64 = 2.0;

/// The dragon's body during its own tick, as the phases read and write it
/// (`EnderDragon`'s position, motion, rotation and health).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragonBody {
    /// The position (feet).
    pub pos: Vec3,
    /// `deltaMovement`.
    pub motion: Vec3,
    /// `getYRot`.
    pub yaw: f32,
    /// `getXRot`.
    pub pitch: f32,
    /// The health.
    pub health: f32,
    /// `getMaxHealth`.
    pub max_health: f32,
    /// `tickCount`.
    pub tick_count: i32,
    /// `hurtTime`.
    pub hurt_time: i32,
    /// `yRotA`: the head's lag behind the body, a per-tick field (not saved).
    pub y_rot_a: f32,
    /// The head part's position from the previous tick (the phases read it).
    pub head_pos: Vec3,
}

impl DragonBody {
    /// The horizontal speed of the motion (`Vec3.horizontalDistance`).
    pub fn horizontal_distance(&self) -> f64 {
        (self.motion.x * self.motion.x + self.motion.z * self.motion.z).sqrt()
    }
}

/// A link to the fight manager (DF): the crystals it still has alive, whether a dragon was
/// killed before, and whether there is a fight at all. The dragon fights only in the end, and
/// the manager is per dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DragonFightLink {
    /// `EnderDragonFight.aliveCrystals`.
    pub alive_crystals: i32,
    /// `EnderDragonFight.hasPreviouslyKilledDragon` (the death animation's experience).
    pub previously_killed: bool,
}

/// What a phase reads and writes while it runs: the world, the dragon's body, its flight
/// history and node graph, the fight link and the entity id.
pub struct PhaseCx<'a> {
    /// The level.
    pub world: &'a mut dyn BlockWorld,
    /// The dragon's entity id.
    pub id: i32,
    /// The body (position, motion, yaw, health).
    pub body: &'a mut DragonBody,
    /// The flight history (read only: the tick records it before the phase).
    pub history: &'a DragonFlightHistory,
    /// The node graph and its pathfinder state.
    pub nodes: &'a mut DragonNodes,
    /// The fight manager, when one is attached.
    pub fight: Option<DragonFightLink>,
    /// `getFightOrigin`: the exit portal's block (zero until the fight attaches one).
    pub fight_origin: (i32, i32, i32),
}

impl PhaseCx<'_> {
    /// The minimum node index of the graph searches: 12 without a fight or with no crystals
    /// alive (`EnderDragon.findClosestNode`), 0 when the fight still has crystals.
    pub fn minimum_node(&self) -> usize {
        match self.fight {
            Some(fight) if fight.alive_crystals > 0 => 0,
            _ => 12,
        }
    }

    /// The closest node of the island graph to the dragon.
    pub fn find_closest_node(&self) -> usize {
        let body = &*self.body;
        self.nodes
            .find_closest(body.pos.x, body.pos.y, body.pos.z, self.minimum_node())
    }

    /// The closest node to an arbitrary point.
    pub fn find_closest_node_at(&self, x: f64, y: f64, z: f64) -> usize {
        self.nodes.find_closest(x, y, z, self.minimum_node())
    }

    /// `findPath`.
    pub fn find_path(
        &mut self,
        start: usize,
        end: usize,
        final_node: Option<super::flight::DragonNode>,
    ) -> Option<DragonPath> {
        let minimum = self.minimum_node();
        self.nodes.find_path(start, end, final_node, minimum)
    }

    /// `getHeightmapPos(MOTION_BLOCKING_NO_LEAVES, pos)` as a block position.
    pub fn heightmap_pos(&self, x: i32, z: i32) -> (i32, i32, i32) {
        (
            x,
            crate::world::weather::motion_blocking_height(self.world, x, z),
            z,
        )
    }

    /// The dragon's random (`getRandom`, the shared entity random).
    pub fn random(&mut self) -> &mut crate::util::java_random::JavaRandom {
        &mut self.world.context().entity_random
    }
}

/// `getNearestPlayer(conditions, dragon, x, y, z)`, the one player search of the phases: of
/// the players the dragon can attack ([`can_attack_player`]), inside the conditions' range of
/// the dragon (scaled by their visibility to it, never below two blocks) and that `passes`
/// (the selector and the line of sight, asked last), the one nearest to `from`; the first in
/// join order wins a tie. Returns the player's reference and feet position.
fn nearest_player(
    cx: &PhaseCx<'_>,
    conditions: TargetingConditions,
    from: Vec3,
    mut passes: impl FnMut(&LivingFacts) -> bool,
) -> Option<(EntityRef, Vec3)> {
    let dragon_type = crate::entity::types::type_id(TYPE).unwrap_or(-1);
    let mut best: Option<(f64, EntityRef, Vec3)> = None;
    for player in cx.world.players() {
        let target = player_facts(player);
        if !can_attack_player(&target) {
            continue;
        }
        if let Some(range) = conditions.range {
            let worn = player.armor.iter().filter(|item| !item.is_air()).count();
            #[allow(clippy::cast_precision_loss, reason = "at most four slots")]
            let cover = worn as f32 / 4.0;
            let visibility = visibility_percent_with(&target, cover, dragon_type);
            let allowed = (range * visibility).max(MIN_VISIBILITY_DISTANCE);
            if target.pos.distance_squared(cx.body.pos) > allowed * allowed {
                continue;
            }
        }
        if !passes(&target) {
            continue;
        }
        let dist = target.pos.distance_squared(from);
        if best.is_none_or(|(d, _, _)| dist < d) {
            best = Some((dist, target.entity, target.pos));
        }
    }
    best.map(|(_, reference, pos)| (reference, pos))
}

/// The holding pattern's and the landing approach's search around the podium: no range and no
/// line of sight, nearest to the podium block's coordinates.
pub fn nearest_player_to(cx: &PhaseCx<'_>, block: (i32, i32, i32)) -> Option<(EntityRef, Vec3)> {
    let conditions = TargetingConditions::combat().ignore_line_of_sight();
    let from = Vec3::new(f64::from(block.0), f64::from(block.1), f64::from(block.2));
    nearest_player(cx, conditions, from, |_| true)
}

/// The sitting phases' searches around the dragon: within `range`, at most `max_dy` above or
/// below it, and in line of sight as `sight` remembers it. The dragon's `aiStep` runs no
/// `serverAiStep`, so its sensing is never cleared: the first answer about a player stays for
/// as long as the dragon is loaded.
pub fn nearest_player_in_sight(
    cx: &PhaseCx<'_>,
    range: f64,
    max_dy: f64,
    sight: &mut Sensing,
) -> Option<Vec3> {
    let conditions = TargetingConditions::combat().range(range);
    let eye = combat::dragon_eye(cx);
    nearest_player(cx, conditions, cx.body.pos, |target| {
        (target.pos.y - cx.body.pos.y).abs() <= max_dy
            && sight.cached(target.entity.id(), || {
                let to = Vec3::new(target.pos.x, target.eye_pos.y, target.pos.z);
                Some(line_of_sight(&*cx.world, eye, to))
            })
    })
    .map(|(_, pos)| pos)
}

/// `Vec3i.distToCenterSqr(Vec3)`: the squared distance from the block's centre to `pos`.
pub fn center_dist_sqr(block: (i32, i32, i32), pos: Vec3) -> f64 {
    let dx = f64::from(block.0) + 0.5 - pos.x;
    let dy = f64::from(block.1) + 0.5 - pos.y;
    let dz = f64::from(block.2) + 0.5 - pos.z;
    dx * dx + dy * dy + dz * dz
}

/// What a phase's server tick asks the manager to do after it: the vanilla phases call
/// `setPhase` (sometimes twice, as the scanning phase's takeoff then charge) and reset the
/// flame count.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PhaseOutcome {
    /// The phase to switch to.
    pub set: Option<DragonPhase>,
    /// A second switch right after (without ticking in between).
    pub then: Option<DragonPhase>,
    /// `DragonSittingFlamingPhase.resetFlameCount`.
    pub reset_flame_count: bool,
    /// The target the charging phase starts with (`DragonChargePlayerPhase.setTarget`).
    pub charge_target: Option<Vec3>,
    /// The player a strafe starts on (`DragonStrafePlayerPhase.setTarget`).
    pub strafe_target: Option<EntityRef>,
}

impl PhaseOutcome {
    /// Nothing.
    pub const NONE: Self = Self {
        set: None,
        then: None,
        reset_flame_count: false,
        charge_target: None,
        strafe_target: None,
    };

    /// Switch to `phase`.
    pub const fn to(phase: DragonPhase) -> Self {
        Self {
            set: Some(phase),
            then: None,
            reset_flame_count: false,
            charge_target: None,
            strafe_target: None,
        }
    }
}

/// The per-phase instances' fields (`EnderDragonPhaseManager.phases`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PhaseStates {
    /// The current phase.
    pub current: DragonPhase,
    /// The holding pattern's fields.
    pub holding: holding::HoldingPhase,
    /// The strafe's fields.
    pub strafe: combat::StrafePhase,
    /// The landing approach's fields.
    pub approach: approach::ApproachPhase,
    /// The landing's fields.
    pub landing: landing::LandingPhase,
    /// The takeoff's fields.
    pub takeoff: takeoff::TakeoffPhase,
    /// The sitting flaming phase's fields.
    pub flaming: sitting::FlamingPhase,
    /// The sitting scanning phase's fields.
    pub scanning: sitting::ScanningPhase,
    /// The sitting attacking phase's fields.
    pub attacking: sitting::AttackingPhase,
    /// The charging phase's fields.
    pub charging: combat::ChargingPhase,
    /// The dying phase's fields.
    pub dying: dying::DyingPhase,
    /// The hover's fields.
    pub hover: landing::HoverPhase,
    /// The strafe's chosen target (set by the holding pattern).
    pub strafe_target: Option<EntityRef>,
}

impl PhaseStates {
    /// `EnderDragonPhaseManager.setPhase`: the one way to change a phase. Ends the old phase
    /// first (the flaming phase discards its breath cloud, `DragonSittingFlamingPhase.end`),
    /// then begins the new one (nothing when it is the same phase).
    pub fn set_phase(&mut self, world: &mut dyn BlockWorld, phase: DragonPhase) {
        if self.current == phase {
            return;
        }
        self.end_current(world);
        self.current = phase;
        self.begin_current();
    }

    /// The phase of a record just decoded from disk (`readAdditionalSaveData`'s
    /// `DragonPhase`): a fresh phase manager is in the hover phase, whose `end` touches
    /// nothing, so this is `set_phase` without a level. A live phase changes only through
    /// [`PhaseStates::set_phase`].
    pub(crate) fn begin_loaded(&mut self, phase: DragonPhase) {
        if self.current == phase {
            return;
        }
        self.current = phase;
        self.begin_current();
    }

    /// `begin` of the current phase.
    fn begin_current(&mut self) {
        match self.current {
            DragonPhase::HoldingPattern => self.holding.begin(),
            DragonPhase::StrafePlayer => self.strafe.begin(),
            DragonPhase::LandingApproach => self.approach.begin(),
            DragonPhase::Landing => self.landing.begin(),
            DragonPhase::Takeoff => self.takeoff.begin(),
            DragonPhase::SittingFlaming => self.flaming.begin(),
            DragonPhase::SittingScanning => self.scanning.begin(),
            DragonPhase::SittingAttacking => self.attacking.begin(),
            DragonPhase::ChargingPlayer => self.charging.begin(),
            DragonPhase::Dying => self.dying.begin(),
            DragonPhase::Hovering => self.hover.begin(),
        }
    }

    /// `end` of the current phase: the flaming phase's breath cloud is discarded.
    fn end_current(&mut self, world: &mut dyn BlockWorld) {
        if self.current == DragonPhase::SittingFlaming {
            self.flaming.discard(world);
        }
    }

    /// `doServerTick` of the current phase.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) {
        let outcome = match self.current {
            DragonPhase::HoldingPattern => self.holding.tick(cx),
            DragonPhase::StrafePlayer => self.strafe.tick(cx, self.strafe_target),
            DragonPhase::LandingApproach => self.approach.tick(cx),
            DragonPhase::Landing => self.landing.tick(cx),
            DragonPhase::Takeoff => self.takeoff.tick(cx),
            DragonPhase::SittingFlaming => self.flaming.tick(cx),
            DragonPhase::SittingScanning => self.scanning.tick(cx),
            DragonPhase::SittingAttacking => self.attacking.tick(cx),
            DragonPhase::ChargingPlayer => self.charging.tick(cx),
            DragonPhase::Dying => self.dying.tick(cx),
            DragonPhase::Hovering => self.hover.tick(cx),
        };
        if outcome.reset_flame_count {
            self.flaming.flame_count = 0;
        }
        if let Some(phase) = outcome.set {
            self.set_phase(cx.world, phase);
        }
        if let Some(phase) = outcome.then {
            self.set_phase(cx.world, phase);
        }
        // The targets are set after the phase switches (vanilla's `setPhase` then
        // `getPhase(...).setTarget(...)`; the new phase's `begin` clears them).
        if let Some(target) = outcome.charge_target {
            self.charging.target = Some(target);
        }
        if let Some(target) = outcome.strafe_target {
            self.strafe_target = Some(target);
        }
    }

    /// `getFlySpeed` of the current phase.
    pub fn fly_speed(&self) -> f32 {
        match self.current {
            DragonPhase::Landing => 1.5,
            DragonPhase::ChargingPlayer | DragonPhase::Dying => 3.0,
            DragonPhase::Hovering => 1.0,
            _ => 0.6,
        }
    }

    /// `getTurnSpeed` of the current phase (the landing phase's own).
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    pub fn turn_speed(&self, motion: Vec3) -> f32 {
        let rot_speed = horizontal(motion) as f32 + 1.0;
        let dist = rot_speed.min(40.0);
        if self.current == DragonPhase::Landing {
            dist / rot_speed
        } else {
            0.7 / dist / rot_speed
        }
    }

    /// `getFlyTargetLocation` of the current phase.
    pub fn fly_target(&self) -> Option<Vec3> {
        match self.current {
            DragonPhase::HoldingPattern => self.holding.target,
            DragonPhase::StrafePlayer => self.strafe.target,
            DragonPhase::LandingApproach => self.approach.target,
            DragonPhase::Landing => self.landing.target,
            DragonPhase::Takeoff => self.takeoff.target,
            DragonPhase::ChargingPlayer => self.charging.target,
            DragonPhase::Dying => self.dying.target,
            DragonPhase::Hovering => self.hover.target,
            DragonPhase::SittingFlaming
            | DragonPhase::SittingScanning
            | DragonPhase::SittingAttacking => None,
        }
    }

    /// `isSitting` of the current phase.
    pub fn is_sitting(&self) -> bool {
        matches!(
            self.current,
            DragonPhase::SittingFlaming
                | DragonPhase::SittingScanning
                | DragonPhase::SittingAttacking
                | DragonPhase::Hovering
        )
    }
}

/// The horizontal length of a vector (`Vec3.horizontalDistance`).
pub fn horizontal(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}
