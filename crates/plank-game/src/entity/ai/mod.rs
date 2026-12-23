//! Mob AI (M11a design §3.3–§3.5): the AI a mob carries ([`MobAi`]: goal selectors, brain,
//! navigation, controls, sensing), what goals and behaviors get ([`AiCx`]), the navigator
//! seam ([`Navigator`]) and the AI's snapshot of a living entity ([`LivingFacts`]).
//!
//! Modules and owners (design §5): this file, [`control`], [`sensing`], [`targeting`],
//! [`goal`]'s `mod` and `selector` (GS); the goal library (GL); [`brain`] (BR) and its
//! behaviors (BH); [`navigation`] and [`random_pos`] (NV); [`path`] (PF, PE).

pub mod brain;
pub mod control;
pub mod goal;
pub mod navigation;
#[cfg(test)]
pub(crate) mod oracle_c1;
#[cfg(test)]
pub(crate) mod oracle_c2;
#[cfg(test)]
pub(crate) mod oracle_d;
#[cfg(test)]
pub(crate) mod oracle_or2;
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
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the entity"
)]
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
    /// In water (`Entity.isInWater`: was touching water last tick).
    pub in_water: bool,
    /// Sprinting.
    pub sprinting: bool,
    /// Invisible.
    pub invisible: bool,
    /// `isSilent()` (a player's silent flag is not modelled: always false).
    pub silent: bool,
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
    /// `moveTo(entity, reach, speed)` with Paper's failure throttle: whether a path was found
    /// and followed (`MeleeAttackGoal`'s repath uses reach 0).
    fn move_to_entity_reach(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
        speed: f64,
    ) -> bool;
    /// `createPath(pos, reach)`.
    fn create_path_to_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path>;
    /// `createPath(Set<BlockPos>, reach)` (M11e BJ): a path to any of `targets`, searched
    /// together so the nearest reached target wins. The default searches the targets one by
    /// one and keeps the first path found.
    fn create_path_to_positions(
        &mut self,
        mob: &mut MobCtx<'_>,
        targets: &[BlockPos],
        reach: i32,
    ) -> Option<Path> {
        targets
            .iter()
            .find_map(|&pos| self.create_path_to_pos(mob, pos, reach))
    }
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
    /// `isStuck`: the last stuck check found no progress (`MoveToTargetSink`).
    fn is_stuck(&self) -> bool;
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
    /// `setCanPathToTargetsBelowSurface` (ground navigation). Does nothing by default.
    fn set_can_path_below_surface(&mut self, value: bool) {
        let _ = value;
    }
    /// Whether this is a ground navigation (`RestrictSun`, `BreakDoor`, `setCanBreakDoors`).
    fn is_ground(&self) -> bool;
    /// `isStableDestination(pos)`.
    fn is_stable_destination(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool;
    /// Whether the evaluator finds `(x, y, z)` walkable (`MoveControl`'s strafe).
    fn walkable_at(&mut self, mob: &MobCtx<'_>, x: i32, y: i32, z: i32) -> bool;
    /// The mob's malus for `path_type` (`LandRandomPos`, `GoalUtils`).
    fn malus(&self, path_type: PathType) -> f32;
    /// Sets the mob's malus for `path_type` (`Mob.setPathfindingMalus`, the goals' temporary
    /// water cost). Does nothing by default.
    fn set_malus(&mut self, path_type: PathType, malus: f32) {
        let _ = (path_type, malus);
    }
    /// `setMaxVisitedNodesMultiplier` (the bee's paths scale the node cap). Does nothing by
    /// default.
    fn set_visited_nodes_multiplier(&mut self, multiplier: f32) {
        let _ = multiplier;
    }
    /// `resetMaxVisitedNodesMultiplier`. Does nothing by default.
    fn reset_visited_nodes_multiplier(&mut self) {}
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
    /// `moveTo(entity, reach, speed)`.
    MoveToEntityReach {
        /// The target.
        target: EntityRef,
        /// The reach.
        reach: i32,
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
    /// `createPath(targets, reach)`.
    CreatePathToPositions {
        /// The targets.
        targets: Vec<BlockPos>,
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
/// scripted and reports `is_done` as the test sets it. `move_to_pos` and `move_to_entity`
/// answer `accept`; `move_to_path` answers `accept` for a given path and
/// `move_to_entity_reach` `accept` when `path` is set (the path it would create);
/// `create_path_*` answer a clone of `path`; a successful move clears `done`, `stop` sets it.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent scripted answers"
)]
pub struct RecordingNavigator {
    /// The requests so far, in order.
    pub requests: Vec<NavRequest>,
    /// What `is_done` answers.
    pub done: bool,
    /// What the `move_to_*` calls answer.
    pub accept: bool,
    /// What `create_path_*` answer (cloned), and what `path` reports.
    pub path: Option<Path>,
    /// What `target_pos` answers.
    pub target: Option<BlockPos>,
    /// The last `set_speed_modifier`.
    pub speed: f64,
    /// `canFloat`.
    pub float: bool,
    /// The last `set_can_open_doors`.
    pub open_doors: bool,
    /// The last `set_avoid_sun`.
    pub avoid_sun: bool,
    /// What `is_ground` answers (`true` by default).
    pub ground: bool,
    /// What `is_stable_destination` answers.
    pub stable: bool,
    /// What `walkable_at` answers.
    pub walkable: bool,
    /// What `malus` answers for every type.
    pub malus: f32,
    /// What `is_stuck` answers.
    pub stuck: bool,
}

impl Default for RecordingNavigator {
    /// A ground navigator that refuses every move and is not done, with nothing recorded.
    fn default() -> Self {
        Self {
            requests: Vec::new(),
            done: false,
            accept: false,
            path: None,
            target: None,
            speed: 0.0,
            float: false,
            open_doors: false,
            avoid_sun: false,
            ground: true,
            stable: false,
            walkable: false,
            malus: 0.0,
            stuck: false,
        }
    }
}

impl RecordingNavigator {
    /// The default navigator.
    pub fn new() -> Self {
        Self::default()
    }

    /// A ground navigator that accepts every move.
    pub fn accepting() -> Self {
        Self {
            accept: true,
            ..Self::new()
        }
    }

    /// The answer of a move: `accept`, which also clears `done`.
    fn moved(&mut self, accepted: bool) -> bool {
        if accepted {
            self.done = false;
        }
        accepted
    }
}

impl Navigator for RecordingNavigator {
    fn move_to_pos(&mut self, _mob: &mut MobCtx<'_>, x: f64, y: f64, z: f64, speed: f64) -> bool {
        self.requests.push(NavRequest::MoveToPos { x, y, z, speed });
        self.moved(self.accept)
    }

    fn move_to_entity(&mut self, _mob: &mut MobCtx<'_>, target: EntityRef, speed: f64) -> bool {
        self.requests
            .push(NavRequest::MoveToEntity { target, speed });
        self.moved(self.accept)
    }

    fn move_to_entity_reach(
        &mut self,
        _mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
        speed: f64,
    ) -> bool {
        self.requests.push(NavRequest::MoveToEntityReach {
            target,
            reach,
            speed,
        });
        let accepted = self.accept && self.path.is_some();
        self.moved(accepted)
    }

    fn create_path_to_pos(
        &mut self,
        _mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path> {
        self.requests
            .push(NavRequest::CreatePathToPos { pos, reach });
        self.path.clone()
    }

    fn create_path_to_positions(
        &mut self,
        _mob: &mut MobCtx<'_>,
        targets: &[BlockPos],
        reach: i32,
    ) -> Option<Path> {
        self.requests.push(NavRequest::CreatePathToPositions {
            targets: targets.to_vec(),
            reach,
        });
        self.path.clone()
    }

    fn create_path_to_entity(
        &mut self,
        _mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path> {
        self.requests
            .push(NavRequest::CreatePathToEntity { target, reach });
        self.path.clone()
    }

    fn move_to_path(&mut self, _mob: &mut MobCtx<'_>, path: Option<Path>, speed: f64) -> bool {
        self.requests.push(NavRequest::MoveToPath {
            some: path.is_some(),
            speed,
        });
        let accepted = self.accept && path.is_some();
        self.moved(accepted)
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn is_stuck(&self) -> bool {
        self.stuck
    }

    fn stop(&mut self) {
        self.requests.push(NavRequest::Stop);
        self.done = true;
    }

    fn path(&self) -> Option<&Path> {
        self.path.as_ref()
    }

    fn target_pos(&self) -> Option<BlockPos> {
        self.target
    }

    fn set_speed_modifier(&mut self, speed: f64) {
        self.speed = speed;
    }

    fn set_can_float(&mut self, value: bool) {
        self.float = value;
    }

    fn can_float(&self) -> bool {
        self.float
    }

    fn set_can_open_doors(&mut self, value: bool) {
        self.open_doors = value;
    }

    fn set_avoid_sun(&mut self, value: bool) {
        self.avoid_sun = value;
    }

    fn is_ground(&self) -> bool {
        self.ground
    }

    fn is_stable_destination(&self, _mob: &MobCtx<'_>, _pos: BlockPos) -> bool {
        self.stable
    }

    fn walkable_at(&mut self, _mob: &MobCtx<'_>, _x: i32, _y: i32, _z: i32) -> bool {
        self.walkable
    }

    fn malus(&self, _path_type: PathType) -> f32 {
        self.malus
    }
}

/// The vehicle the mob in `cx` controls (M11c1 design 3.4, `getControlledVehicle() instanceof
/// Mob`): its navigation and move control stand in for the rider's (see [`with_cx`]).
pub fn controlled_vehicle(cx: &AiCx<'_, '_>) -> Option<i32> {
    controlled_vehicle_of(cx.mob.world.as_dyn(), cx.mob.id)
}

/// [`controlled_vehicle`] of the stored mob `id`: the mob vehicle it rides when it is that
/// vehicle's controlling passenger ([`crate::entity::mount::controlling_passenger`]).
pub fn controlled_vehicle_of(world: &dyn crate::world::BlockWorld, id: i32) -> Option<i32> {
    let vehicle = world.context_ref().entities.get(id)?.base.vehicle?;
    (crate::entity::mount::controlling_passenger(world, vehicle) == Some(id)).then_some(vehicle)
}

/// Runs `f` with the context of goals and behaviors for `mob` and its AI `parts` (design 4.7).
///
/// When the mob controls a vehicle whose AI sits in its record, the vehicle's AI is lent for
/// the call: `getNavigation` and `getMoveControl` answer the vehicle's (the navigation through
/// a [`VehicleNavigator`], which plans from the vehicle and keeps the rider's own path malus
/// unless the vehicle passes its own on, `shouldPassengersInheritMalus`); the look and jump
/// controls and the sensing stay the rider's. The vehicle's AI goes back right after, with the
/// notes written to it meanwhile (`give_back_ai` in the mob tick). Never two
/// `&mut` mob records at once: the lent AI is out of the vehicle's record. A block update
/// while it is out does not reach the vehicle's path (the rider's own step is short).
pub fn with_cx<R>(
    parts: &mut AiParts<'_>,
    mob: &mut MobCtx<'_>,
    f: impl FnOnce(&mut AiCx<'_, '_>) -> R,
) -> R {
    let lent =
        controlled_vehicle_of(mob.world.as_dyn(), mob.id).and_then(|vehicle| {
            match &mut mob.world.context().entities.get_mut(vehicle)?.kind {
                crate::entity::EntityKind::Mob(ridden) => {
                    let inherit = passengers_inherit_malus(&ridden.species);
                    ridden.ai.take().map(|ai| (vehicle, inherit, ai))
                }
                _ => None,
            }
        });
    let Some((vehicle, inherit, mut lent_ai)) = lent else {
        let mut cx = parts.cx(mob);
        return f(&mut cx);
    };
    let result = {
        let lent_ai = &mut *lent_ai;
        let mut nav = VehicleNavigator {
            vehicle,
            nav: &mut lent_ai.navigation,
            rider_malus: (!inherit).then_some(parts.navigation.maluses()),
        };
        let mut cx = AiCx {
            mob: &mut *mob,
            nav: &mut nav,
            moves: &mut lent_ai.moves,
            look: &mut *parts.look,
            jump: &mut *parts.jump,
            sensing: &mut *parts.sensing,
        };
        f(&mut cx)
    };
    crate::entity::mob::tick::give_back_ai(&mut *mob.world, &mut *mob.players, vehicle, lent_ai);
    result
}

/// `shouldPassengersInheritMalus`: only the strider passes its path malus on to its rider.
fn passengers_inherit_malus(species: &crate::entity::mob::species::Species) -> bool {
    matches!(species, crate::entity::mob::species::Species::Strider(_))
}

/// A controlled vehicle's navigation seen from its rider ([`with_cx`]): every request plans
/// and moves for the vehicle (the mob context is turned to the vehicle for the call), and
/// [`Navigator::malus`] answers the rider's own malus unless the vehicle passes its own on.
pub struct VehicleNavigator<'a> {
    /// The vehicle's entity id.
    pub vehicle: i32,
    /// The vehicle's navigation.
    pub nav: &'a mut PathNavigation,
    /// The rider's own malus; `None` when the vehicle's stands in for it.
    pub rider_malus: Option<&'a path::types::Malus>,
}

impl VehicleNavigator<'_> {
    /// Runs `f` with `mob` turned to the vehicle.
    fn as_vehicle<R>(
        &mut self,
        mob: &mut MobCtx<'_>,
        f: impl FnOnce(&mut PathNavigation, &mut MobCtx<'_>) -> R,
    ) -> R {
        let rider = mob.id;
        mob.id = self.vehicle;
        let result = f(self.nav, mob);
        mob.id = rider;
        result
    }
}

impl Navigator for VehicleNavigator<'_> {
    fn move_to_pos(&mut self, mob: &mut MobCtx<'_>, x: f64, y: f64, z: f64, speed: f64) -> bool {
        self.as_vehicle(mob, |nav, mob| nav.move_to_pos(mob, x, y, z, speed))
    }

    fn move_to_entity(&mut self, mob: &mut MobCtx<'_>, target: EntityRef, speed: f64) -> bool {
        self.as_vehicle(mob, |nav, mob| nav.move_to_entity(mob, target, speed))
    }

    fn move_to_entity_reach(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
        speed: f64,
    ) -> bool {
        self.as_vehicle(mob, |nav, mob| {
            nav.move_to_entity_reach(mob, target, reach, speed)
        })
    }

    fn create_path_to_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path> {
        self.as_vehicle(mob, |nav, mob| nav.create_path_to_pos(mob, pos, reach))
    }

    fn create_path_to_positions(
        &mut self,
        mob: &mut MobCtx<'_>,
        targets: &[BlockPos],
        reach: i32,
    ) -> Option<Path> {
        self.as_vehicle(mob, |nav, mob| {
            Navigator::create_path_to_positions(nav, mob, targets, reach)
        })
    }

    fn create_path_to_entity(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path> {
        self.as_vehicle(mob, |nav, mob| {
            nav.create_path_to_entity(mob, target, reach)
        })
    }

    fn move_to_path(&mut self, mob: &mut MobCtx<'_>, path: Option<Path>, speed: f64) -> bool {
        self.as_vehicle(mob, |nav, mob| nav.move_to_path(mob, path, speed))
    }

    fn is_done(&self) -> bool {
        Navigator::is_done(&*self.nav)
    }

    fn is_stuck(&self) -> bool {
        Navigator::is_stuck(&*self.nav)
    }

    fn stop(&mut self) {
        Navigator::stop(self.nav);
    }

    fn path(&self) -> Option<&Path> {
        Navigator::path(&*self.nav)
    }

    fn target_pos(&self) -> Option<BlockPos> {
        Navigator::target_pos(&*self.nav)
    }

    fn set_speed_modifier(&mut self, speed: f64) {
        Navigator::set_speed_modifier(self.nav, speed);
    }

    fn set_can_float(&mut self, value: bool) {
        Navigator::set_can_float(self.nav, value);
    }

    fn can_float(&self) -> bool {
        Navigator::can_float(&*self.nav)
    }

    fn set_can_open_doors(&mut self, value: bool) {
        Navigator::set_can_open_doors(self.nav, value);
    }

    fn set_can_path_below_surface(&mut self, value: bool) {
        self.nav.set_can_path_below_surface(value);
    }

    fn set_avoid_sun(&mut self, value: bool) {
        Navigator::set_avoid_sun(self.nav, value);
    }

    fn is_ground(&self) -> bool {
        Navigator::is_ground(&*self.nav)
    }

    /// The vehicle's navigation kind decides; the answer does not depend on the mob.
    fn is_stable_destination(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        Navigator::is_stable_destination(&*self.nav, mob, pos)
    }

    /// Only a move control asks, and a vehicle's move control ticks in the vehicle's own step
    /// with its own navigation; this answers for the mob given.
    fn walkable_at(&mut self, mob: &MobCtx<'_>, x: i32, y: i32, z: i32) -> bool {
        Navigator::walkable_at(self.nav, mob, x, y, z)
    }

    fn malus(&self, path_type: PathType) -> f32 {
        match self.rider_malus {
            Some(malus) => malus.get(path_type),
            None => Navigator::malus(&*self.nav, path_type),
        }
    }
}

/// A mob with its own AI parts for goal, control and behavior tests (GS; any AI package may
/// use it).
#[cfg(test)]
pub(crate) mod test_support {
    use plank_types::Vec3;

    use super::control::{JumpControl, LookControl, MoveControl};
    use super::sensing::Sensing;
    use super::{AiCx, RecordingNavigator};
    use crate::entity::mob::MobCtx;
    use crate::entity::players::NoPlayers;
    use crate::world::memory::MemoryWorld;

    /// A level with one mob, a recording navigator and the mob's controls.
    pub(crate) struct Harness {
        /// The level.
        pub world: MemoryWorld,
        /// The mob's id.
        pub id: i32,
        /// The navigator.
        pub nav: RecordingNavigator,
        /// The move control.
        pub moves: MoveControl,
        /// The look control.
        pub look: LookControl,
        /// The jump control.
        pub jump: JumpControl,
        /// The sensing.
        pub sensing: Sensing,
    }

    impl Harness {
        /// A mob of type `type_name` at `pos` in an empty level.
        pub(crate) fn new(type_name: &str, pos: Vec3) -> Self {
            let mut world = MemoryWorld::new();
            let id = world.add_mob(type_name, pos);
            Self {
                world,
                id,
                nav: RecordingNavigator::new(),
                moves: MoveControl::default(),
                look: LookControl::default(),
                jump: JumpControl::default(),
                sensing: Sensing::default(),
            }
        }

        /// Runs `f` with the mob's context.
        pub(crate) fn run<R>(&mut self, f: impl FnOnce(&mut AiCx<'_, '_>) -> R) -> R {
            let mut players = NoPlayers;
            let mut mob = MobCtx {
                world: &mut self.world,
                players: &mut players,
                id: self.id,
            };
            let mut cx = AiCx {
                mob: &mut mob,
                nav: &mut self.nav,
                moves: &mut self.moves,
                look: &mut self.look,
                jump: &mut self.jump,
                sensing: &mut self.sensing,
            };
            f(&mut cx)
        }

        /// Runs `f` with the mob's context only.
        pub(crate) fn mob<R>(&mut self, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
            let mut players = NoPlayers;
            let mut mob = MobCtx {
                world: &mut self.world,
                players: &mut players,
                id: self.id,
            };
            f(&mut mob)
        }
    }
}
