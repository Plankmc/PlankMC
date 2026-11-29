//! Mob AI (M11a design §3.3–§3.5): the AI a mob carries ([`MobAi`]: goal selectors, brain,
//! navigation, controls, sensing), what goals and behaviors get ([`AiCx`]), the navigator
//! seam ([`Navigator`]) and the AI's snapshot of a living entity ([`LivingFacts`]).
//!
//! Modules and owners (design §5): this file, [`control`], [`sensing`], [`targeting`],
//! [`goal`]'s `mod` and `selector` (GS); the goal library (GL); [`brain`] (BR) and its
//! behaviors (BH); [`navigation`] and [`random_pos`] (NV); [`path`] (PF, PE).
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
    reason = "SK stub: GS fills the bodies and drops this allow"
)]

pub mod brain;
pub mod control;
pub mod goal;
pub mod navigation;
pub mod path;
pub mod random_pos;
pub mod sensing;
pub mod targeting;

use plank_data::shapes::Aabb;
use plank_items::ItemId;
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use brain::Brain;
use control::{BodyRotationControl, JumpControl, LookControl, MoveControl};
use goal::selector::GoalSelector;
use navigation::PathNavigation;
use path::path::Path;
use path::types::PathType;
use sensing::Sensing;

/// The AI's snapshot of a living entity (a player or a stored living entity).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LivingFacts {
    /// The entity.
    pub entity: EntityRef,
    /// Its `minecraft:entity_type` id.
    pub type_id: i32,
    /// Feet position.
    pub pos: Vec3,
    /// Eye position.
    pub eye_pos: Vec3,
    /// Its box.
    pub bounding_box: Aabb,
    /// Alive.
    pub alive: bool,
    /// A spectator.
    pub spectator: bool,
    /// A creative player.
    pub creative: bool,
    /// The `Invulnerable` flag.
    pub invulnerable: bool,
    /// A player.
    pub is_player: bool,
    /// A baby.
    pub baby: bool,
    /// Sprinting.
    pub sprinting: bool,
    /// Invisible.
    pub invisible: bool,
    /// Sneaking.
    pub sneaking: bool,
    /// The item id in the head slot.
    pub head: ItemId,
    /// The item ids in the main and off hand.
    pub hands: [ItemId; 2],
    /// An animal in love.
    pub in_love: bool,
    /// The entity that last hurt it (`getLastHurtByMob`).
    pub last_hurt_by: Option<EntityRef>,
}

/// The AI of a mob (design §3.3): leaves the record during the mob's own tick (design D16).
#[derive(Debug, Clone, Default)]
pub struct MobAi {
    /// `goalSelector`.
    pub goals: GoalSelector,
    /// `targetSelector`.
    pub targets: GoalSelector,
    /// The brain of a brain mob; `None` for a goal mob (its NBT still writes
    /// `Brain:{memories:{}}`).
    pub brain: Option<Box<Brain>>,
    /// `navigation`.
    pub navigation: PathNavigation,
    /// `moveControl`.
    pub moves: MoveControl,
    /// `lookControl`.
    pub look: LookControl,
    /// `jumpControl`.
    pub jump: JumpControl,
    /// `bodyRotationControl`.
    pub body: BodyRotationControl,
    /// `sensing`.
    pub sensing: Sensing,
}

/// The AI is not part of a record's equality (records compare their saved state).
impl PartialEq for MobAi {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The parts of a [`MobAi`] besides the selectors and the brain.
pub struct AiParts<'a> {
    /// The navigation.
    pub navigation: &'a mut PathNavigation,
    /// The move control.
    pub moves: &'a mut MoveControl,
    /// The look control.
    pub look: &'a mut LookControl,
    /// The jump control.
    pub jump: &'a mut JumpControl,
    /// The body rotation control.
    pub body: &'a mut BodyRotationControl,
    /// The sensing.
    pub sensing: &'a mut Sensing,
}

/// What goals and behaviors get (design §3.3).
pub struct AiCx<'c, 'w> {
    /// The mob.
    pub mob: &'c mut MobCtx<'w>,
    /// The navigation.
    pub nav: &'c mut dyn Navigator,
    /// The move control.
    pub moves: &'c mut MoveControl,
    /// The look control.
    pub look: &'c mut LookControl,
    /// The jump control.
    pub jump: &'c mut JumpControl,
    /// The sensing.
    pub sensing: &'c mut Sensing,
}

impl MobAi {
    /// The selectors, the brain and the other parts, borrowed apart.
    pub fn split(
        &mut self,
    ) -> (
        &mut GoalSelector,
        &mut GoalSelector,
        Option<&mut Brain>,
        AiParts<'_>,
    ) {
        (
            &mut self.goals,
            &mut self.targets,
            self.brain.as_deref_mut(),
            AiParts {
                navigation: &mut self.navigation,
                moves: &mut self.moves,
                look: &mut self.look,
                jump: &mut self.jump,
                body: &mut self.body,
                sensing: &mut self.sensing,
            },
        )
    }
}

impl AiParts<'_> {
    /// The context of goals and behaviors for `mob`.
    pub fn cx<'c, 'w>(&'c mut self, mob: &'c mut MobCtx<'w>) -> AiCx<'c, 'w> {
        AiCx {
            mob,
            nav: &mut *self.navigation,
            moves: &mut *self.moves,
            look: &mut *self.look,
            jump: &mut *self.jump,
            sensing: &mut *self.sensing,
        }
    }
}

/// The navigator seam (design §3.3): NV implements it for [`PathNavigation`]; goal and
/// behavior tests use [`RecordingNavigator`].
pub trait Navigator {
    /// `moveTo(x, y, z, speed)`: whether a path was found.
    fn move_to_pos(&mut self, mob: &mut MobCtx<'_>, x: f64, y: f64, z: f64, speed: f64) -> bool;
    /// `moveTo(entity, speed)`: whether a path was found.
    fn move_to_entity(&mut self, mob: &mut MobCtx<'_>, target: EntityRef, speed: f64) -> bool;
    /// `createPath(pos, reach)`.
    fn create_path_to_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path>;
    /// `createPath(entity, reach)`.
    fn create_path_to_entity(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path>;
    /// `moveTo(path, speed)`: whether the path was accepted.
    fn move_to_path(&mut self, mob: &mut MobCtx<'_>, path: Option<Path>, speed: f64) -> bool;
    /// `isDone`.
    fn is_done(&self) -> bool;
    /// `stop`.
    fn stop(&mut self);
    /// `getPath`.
    fn path(&self) -> Option<&Path>;
    /// `getTargetPos`.
    fn target_pos(&self) -> Option<BlockPos>;
    /// `setSpeedModifier`.
    fn set_speed_modifier(&mut self, speed: f64);
    /// `setCanFloat`.
    fn set_can_float(&mut self, value: bool);
    /// `canFloat`.
    fn can_float(&self) -> bool;
    /// `setCanOpenDoors`.
    fn set_can_open_doors(&mut self, value: bool);
    /// `setAvoidSun` (ground navigation).
    fn set_avoid_sun(&mut self, value: bool);
    /// Whether this is a ground navigation (`RestrictSun`, `BreakDoor`, `setCanBreakDoors`).
    fn is_ground(&self) -> bool;
    /// `isStableDestination(pos)`.
    fn is_stable_destination(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool;
    /// Whether the evaluator finds `(x, y, z)` walkable (`MoveControl`'s strafe).
    fn walkable_at(&mut self, mob: &MobCtx<'_>, x: i32, y: i32, z: i32) -> bool;
    /// The mob's malus for `path_type` (`LandRandomPos`, `GoalUtils`).
    fn malus(&self, path_type: PathType) -> f32;
}

/// A request a [`RecordingNavigator`] recorded.
#[derive(Debug, Clone, PartialEq)]
pub enum NavRequest {
    /// `moveTo(x, y, z, speed)`.
    MoveToPos {
        /// Target x.
        x: f64,
        /// Target y.
        y: f64,
        /// Target z.
        z: f64,
        /// Speed modifier.
        speed: f64,
    },
    /// `moveTo(entity, speed)`.
    MoveToEntity {
        /// The target.
        target: EntityRef,
        /// Speed modifier.
        speed: f64,
    },
    /// `createPath(pos, reach)`.
    CreatePathToPos {
        /// The target.
        pos: BlockPos,
        /// The reach.
        reach: i32,
    },
    /// `createPath(entity, reach)`.
    CreatePathToEntity {
        /// The target.
        target: EntityRef,
        /// The reach.
        reach: i32,
    },
    /// `moveTo(path, speed)`.
    MoveToPath {
        /// Whether a path was given.
        some: bool,
        /// Speed modifier.
        speed: f64,
    },
    /// `stop`.
    Stop,
}

/// A navigator for goal and behavior tests: records every request, answers what the test
/// scripted and reports `is_done` as the test sets it.
#[derive(Debug, Clone, Default)]
pub struct RecordingNavigator {
    /// The requests so far, in order.
    pub requests: Vec<NavRequest>,
    /// What `is_done` answers.
    pub done: bool,
    /// What the `move_to_*` calls answer.
    pub accept: bool,
}

impl Navigator for RecordingNavigator {
    fn move_to_pos(&mut self, mob: &mut MobCtx<'_>, x: f64, y: f64, z: f64, speed: f64) -> bool {
        self.requests.push(NavRequest::MoveToPos { x, y, z, speed });
        self.accept
    }

    fn move_to_entity(&mut self, mob: &mut MobCtx<'_>, target: EntityRef, speed: f64) -> bool {
        self.requests
            .push(NavRequest::MoveToEntity { target, speed });
        self.accept
    }

    fn create_path_to_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path> {
        self.requests
            .push(NavRequest::CreatePathToPos { pos, reach });
        None
    }

    fn create_path_to_entity(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path> {
        self.requests
            .push(NavRequest::CreatePathToEntity { target, reach });
        None
    }

    fn move_to_path(&mut self, mob: &mut MobCtx<'_>, path: Option<Path>, speed: f64) -> bool {
        self.requests.push(NavRequest::MoveToPath {
            some: path.is_some(),
            speed,
        });
        self.accept && path.is_some()
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn stop(&mut self) {
        self.requests.push(NavRequest::Stop);
    }

    fn path(&self) -> Option<&Path> {
        None
    }

    fn target_pos(&self) -> Option<BlockPos> {
        None
    }

    fn set_speed_modifier(&mut self, speed: f64) {}

    fn set_can_float(&mut self, value: bool) {}

    fn can_float(&self) -> bool {
        false
    }

    fn set_can_open_doors(&mut self, value: bool) {}

    fn set_avoid_sun(&mut self, value: bool) {}

    fn is_ground(&self) -> bool {
        true
    }

    fn is_stable_destination(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        false
    }

    fn walkable_at(&mut self, mob: &MobCtx<'_>, x: i32, y: i32, z: i32) -> bool {
        false
    }

    fn malus(&self, path_type: PathType) -> f32 {
        0.0
    }
}
