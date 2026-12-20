//! `DragonStrafePlayerPhase` and `DragonChargePlayerPhase`: the two attack flights.
//!
//! The strafe circles a player on the node graph and, when it lines up within ten degrees,
//! shoots a dragon fireball (the phase returns to the holding pattern as vanilla does after
//! a shot). The charge flies straight at the target position at speed 3.
//!
//! Draws: the strafe draws the node choice (`E.nextInt(8)`) and the target height
//! (`E.nextFloat`); the charge draws nothing.

#![allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float math casts explicitly"
)]

use crate::entity::EntityRef;
use crate::entity::mob::kinds::ender_dragon::flight::{DragonNode, DragonPath, mth_floor_double};
use crate::entity::mob::kinds::ender_dragon::movement::normalize;
use crate::entity::mob::kinds::ender_dragon::phases::{DragonPhase, PhaseCx, PhaseOutcome};
use crate::interaction::place_context::{mth_cos, mth_sin};
use plank_types::Vec3;

/// `DragonStrafePlayerPhase.FIREBALL_CHARGE_AMOUNT`.
const FIREBALL_CHARGE_AMOUNT: i32 = 5;
/// `DragonChargePlayerPhase.CHARGE_RECOVERY_TIME`.
const CHARGE_RECOVERY_TIME: i32 = 10;

/// The strafe's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StrafePhase {
    /// `fireballCharge`.
    pub fireball_charge: i32,
    /// `currentPath`.
    pub path: Option<DragonPath>,
    /// `targetLocation`.
    pub target: Option<Vec3>,
    /// `holdingPatternClockwise`.
    pub clockwise: bool,
}

/// The slot nearest the player and the endpoint on the player's block: the endpoint's
/// height offset is measured in double precision from the floored player block (the
/// float and double operations stay in this order so the result is bit-identical).
fn player_endpoint(cx: &PhaseCx<'_>, prey_feet: Vec3, dragon_feet: Vec3) -> (usize, DragonNode) {
    let player_slot = cx.find_closest_node_at(prey_feet.x, prey_feet.y, prey_feet.z);
    let end_x = mth_floor_double(prey_feet.x);
    let end_z = mth_floor_double(prey_feet.z);
    let offset_x = f64::from(end_x) - dragon_feet.x;
    let offset_z = f64::from(end_z) - dragon_feet.z;
    let horizontal = (offset_x * offset_x + offset_z * offset_z).sqrt();
    let rise = (f64::from(0.4_f32) + horizontal / 80.0 - 1.0).min(10.0);
    let endpoint = DragonNode::new(end_x, mth_floor_double(prey_feet.y + rise), end_z);
    (player_slot, endpoint)
}

/// The next slot on the strafe circle: from the current slot, half a circle further
/// when the flip draw hit, one slot on in the circling direction, then wrapped into
/// the ring the fight still allows (all twelve slots while crystals live, else the
/// outer eight shifted up by twelve).
fn strafe_circle_slot(
    current_slot: usize,
    flipped: bool,
    clockwise: bool,
    crystals_alive: bool,
) -> usize {
    let mut slot = i32::try_from(current_slot).unwrap_or(12);
    if flipped {
        slot = slot.wrapping_add(6);
    }
    if clockwise {
        slot = slot.wrapping_add(1);
    } else {
        slot = slot.wrapping_sub(1);
    }
    if crystals_alive {
        slot %= 12;
        if slot < 0 {
            slot += 12;
        }
    } else {
        slot -= 12;
        slot &= 7;
        slot += 12;
    }
    usize::try_from(slot).unwrap_or(12)
}

impl StrafePhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.fireball_charge = 0;
        self.target = None;
        self.path = None;
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>, attack_target: Option<EntityRef>) -> PhaseOutcome {
        let Some(attack_target) = attack_target else {
            return PhaseOutcome::to(DragonPhase::HoldingPattern);
        };
        let Some(target_pos) = living_position(cx, attack_target) else {
            return PhaseOutcome::to(DragonPhase::HoldingPattern);
        };
        // `DragonStrafePlayerPhase.setTarget` runs right after the phase switch: the dragon's
        // path ends on the player's block so the strafe dives at them.
        if self.path.is_none() && self.target.is_none() {
            self.set_target(cx, attack_target);
        }
        if self.path.as_ref().is_some_and(DragonPath::is_done) {
            let x_target = target_pos.x;
            let z_target = target_pos.z;
            let x_dist = x_target - cx.body.pos.x;
            let z_dist = z_target - cx.body.pos.z;
            let dist = (x_dist * x_dist + z_dist * z_dist).sqrt();
            let height_offset = (0.4 + dist / 80.0 - 1.0).min(10.0);
            self.target = Some(Vec3::new(x_target, target_pos.y + height_offset, z_target));
        }
        let dist_to_target = self
            .target
            .map_or(0.0, |target| target.distance_squared(cx.body.pos));
        if dist_to_target < 100.0 || dist_to_target > 22500.0 {
            self.find_new_target(cx);
        }
        // `DragonStrafePlayerPhase.doServerTick`: within 64 blocks and with line of sight
        // the charge goes up (and the shot may fire); out of sight or out of range it goes
        // down by one.
        if attack_target_position(cx, attack_target)
            .is_some_and(|pos| pos.distance_squared(cx.body.pos) < 4096.0)
            && dragon_has_line_of_sight(cx, attack_target)
        {
            self.fireball_charge += 1;
            let aim = normalize(Vec3::new(
                target_pos.x - cx.body.pos.x,
                0.0,
                target_pos.z - cx.body.pos.z,
            ));
            let yaw_rad = cx.body.yaw * (std::f32::consts::PI / 180.0);
            let dir = normalize(Vec3::new(
                f64::from(mth_sin(f64::from(yaw_rad))),
                0.0,
                -f64::from(mth_cos(f64::from(yaw_rad))),
            ));
            let dot = (dir.x * aim.x + dir.y * aim.y + dir.z * aim.z) as f32;
            let angle = strafe_angle_degrees(dot);
            if self.fireball_charge >= FIREBALL_CHARGE_AMOUNT && (0.0..10.0).contains(&angle) {
                self.fireball_charge = 0;
                if let Some(path) = &mut self.path {
                    while !path.is_done() {
                        path.advance();
                    }
                }
                shoot_fireball(cx, attack_target);
                return PhaseOutcome::to(DragonPhase::HoldingPattern);
            }
        } else if self.fireball_charge > 0 {
            self.fireball_charge -= 1;
        }
        PhaseOutcome::NONE
    }

    /// `setTarget(target)`: the path from the closest node to the player's node, ending on
    /// the player's block (its height offset above the player's feet).
    pub fn set_target(&mut self, cx: &mut PhaseCx<'_>, target: EntityRef) {
        let Some(prey_feet) = living_position(cx, target) else {
            return;
        };
        let dragon_feet = cx.body.pos;
        let origin_slot = cx.find_closest_node();
        let (player_slot, endpoint) = player_endpoint(cx, prey_feet, dragon_feet);
        self.path = cx.find_path(origin_slot, player_slot, Some(endpoint));
        if let Some(flown) = &mut self.path {
            flown.advance();
            self.navigate(cx);
        }
    }

    /// `findNewTarget`.
    fn find_new_target(&mut self, cx: &mut PhaseCx<'_>) {
        if self.path.as_ref().is_none_or(DragonPath::is_done) {
            let origin_slot = cx.find_closest_node();
            // Draw order matters: this flip draw is the only draw here and it
            // comes before the direction step in the slot computation.
            let flipped = cx.random().next_int(8) == 0;
            if flipped {
                self.clockwise = !self.clockwise;
            }
            let crystals_alive = cx.fight.is_some_and(|fight| fight.alive_crystals > 0);
            let circle_slot =
                strafe_circle_slot(origin_slot, flipped, self.clockwise, crystals_alive);
            self.path = cx.find_path(origin_slot, circle_slot, None);
            if let Some(flown) = &mut self.path {
                flown.advance();
            }
        }
        self.navigate(cx);
    }

    /// `navigateToNextPathNode`.
    fn navigate(&mut self, cx: &mut PhaseCx<'_>) {
        let Some(path) = &mut self.path else {
            return;
        };
        if path.is_done() {
            return;
        }
        let current = path.next_node_pos();
        path.advance();
        #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
        let base = current.1 as f32;
        let y = loop {
            let y = base + cx.random().next_float() * 20.0;
            if y >= base {
                break y;
            }
        };
        self.target = Some(Vec3::new(
            f64::from(current.0),
            f64::from(y),
            f64::from(current.2),
        ));
    }
}

/// The charging phase's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChargingPhase {
    /// `targetLocation`.
    pub target: Option<Vec3>,
    /// `timeSinceCharge`.
    pub time_since_charge: i32,
}

impl ChargingPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.target = None;
        self.time_since_charge = 0;
    }

    /// `setTarget`.
    pub fn set_target(&mut self, target: Vec3) {
        self.target = Some(target);
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        let Some(target) = self.target else {
            return PhaseOutcome::to(DragonPhase::HoldingPattern);
        };
        // `timeSinceCharge > 0 && timeSinceCharge++ >= 10`: the post-increment happens only
        // when the first test passes, and the else branch can increment again.
        let recovering = self.time_since_charge > 0;
        let old = self.time_since_charge;
        if recovering {
            self.time_since_charge += 1;
        }
        if recovering && old >= CHARGE_RECOVERY_TIME {
            return PhaseOutcome::to(DragonPhase::HoldingPattern);
        }
        let dist = target.distance_squared(cx.body.pos);
        if dist < 100.0 || dist > 22500.0 {
            self.time_since_charge += 1;
        }
        PhaseOutcome::NONE
    }
}

/// The strafe's aim angle in degrees: `(float)(acos(dot) * 180.0F / (float)π) + 0.5F` —
/// the divisor is the float π widened to double.
pub(crate) fn strafe_angle_degrees(dot: f32) -> f32 {
    (f64::from(dot).acos() * 180.0 / f64::from(std::f32::consts::PI)) as f32 + 0.5
}

/// `DragonStrafePlayerPhase`'s shot: the level event 1017 at the dragon, then a dragon
/// fireball at the head aimed at the target's centre, owned by the dragon.
fn shoot_fireball(cx: &mut PhaseCx<'_>, target: EntityRef) {
    let Some(target_pos) = living_position(cx, target) else {
        return;
    };
    let Some(target_y) = living_center_y(cx, target) else {
        return;
    };
    let look = crate::entity::mob::kinds::ender_dragon::movement::head_look_vector(cx.body);
    let head = cx.body.head_pos;
    let start = Vec3::new(head.x - look.x, head.y + 1.0, head.z - look.z);
    let direction = Vec3::new(
        target_pos.x - start.x,
        target_y - start.y,
        target_pos.z - start.z,
    );
    let Some(dragon) = cx.world.context_ref().entities.get(cx.id) else {
        return;
    };
    let owner = dragon.base.uuid;
    let block = dragon.base.block_pos();
    let silent = dragon.base.silent;
    if !silent {
        cx.world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::LevelEvent {
                event: 1017,
                pos: block,
                data: 0,
            });
    }
    let Some(mut fireball) = crate::interaction::shoot::fresh_projectile(
        cx.world,
        "minecraft:dragon_fireball",
        start,
        owner,
    ) else {
        return;
    };
    let unit = crate::entity::mob::kinds::ender_dragon::movement::normalize(direction);
    let speed = crate::entity::projectile::DEFAULT_ACCELERATION_POWER;
    fireball.base.motion = Vec3::new(unit.x * speed, unit.y * speed, unit.z * speed);
    fireball.base.needs_sync = true;
    crate::entity::add_fresh_entity(cx.world, fireball);
}

/// `entity.getY(0.5)`: the middle of the living entity's box.
fn living_center_y(cx: &PhaseCx<'_>, target: EntityRef) -> Option<f64> {
    let middle = |[min, _, _, _, max, _]: [f64; 6]| min + (max - min) * 0.5;
    match target {
        EntityRef::Player(id) => cx
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == id && player.alive)
            .map(|player| middle(player.bounding_box)),
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| middle(entity.base.bounding_box())),
    }
}

/// The position of the living entity `target` (a player's feet, a stored mob's feet).
fn living_position(cx: &PhaseCx<'_>, target: EntityRef) -> Option<Vec3> {
    match target {
        EntityRef::Player(id) => cx
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == id && player.alive)
            .map(|player| player.feet),
        EntityRef::Stored(id) => {
            let entity = cx.world.context_ref().entities.get(id)?;
            matches!(entity.kind, crate::entity::EntityKind::Mob(_)).then(|| entity.base.pos)
        }
    }
}

/// The same position through a mutable context (the aim reads it after the target moved).
fn attack_target_position(cx: &mut PhaseCx<'_>, target: EntityRef) -> Option<Vec3> {
    living_position(cx, target)
}

/// `EnderDragon.hasLineOfSight(target)`: the collider clip from the dragon's eye to the
/// target's eye misses every block (`LivingEntity.hasLineOfSight`, 128 blocks at most).
fn dragon_has_line_of_sight(cx: &PhaseCx<'_>, target: EntityRef) -> bool {
    let Some(to) = living_eye(cx, target) else {
        return false;
    };
    let from = dragon_eye(cx);
    crate::entity::ai::sensing::line_of_sight(cx.world, from, to)
}

/// The dragon's eye position at its current body position.
fn dragon_eye(cx: &PhaseCx<'_>) -> Vec3 {
    let eye = cx
        .world
        .context_ref()
        .entities
        .get(cx.id)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => Some(crate::entity::mob::scaled_dimensions(
                entity.base.type_id,
                &mob.species,
                mob.is_baby(),
                crate::entity::mob::scale_of(mob),
            )),
            _ => None,
        })
        .map_or(6.8, |(_, _, eye)| f64::from(eye));
    Vec3::new(cx.body.pos.x, cx.body.pos.y + eye, cx.body.pos.z)
}

/// The eye position of the living entity `target`.
fn living_eye(cx: &PhaseCx<'_>, target: EntityRef) -> Option<Vec3> {
    match target {
        EntityRef::Player(id) => cx
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == id && player.alive)
            .map(|player| player.eyes),
        EntityRef::Stored(id) => {
            let entity = cx.world.context_ref().entities.get(id)?;
            let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
                return None;
            };
            let (_, _, eye) = crate::entity::mob::scaled_dimensions(
                entity.base.type_id,
                &mob.species,
                mob.is_baby(),
                crate::entity::mob::scale_of(mob),
            );
            Some(Vec3::new(
                entity.base.pos.x,
                entity.base.pos.y + f64::from(eye),
                entity.base.pos.z,
            ))
        }
    }
}
