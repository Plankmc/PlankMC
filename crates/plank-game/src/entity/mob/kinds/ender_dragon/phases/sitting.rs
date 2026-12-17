//! The sitting phases: `DragonSittingFlamingPhase` (breathe fire, four times),
//! `DragonSittingScanningPhase` (look for a player, turn the head toward one, else leave) and
//! `DragonSittingAttackingPhase` (a 40-tick roar).
//!
//! Sitting phases are `isSitting`: the head drops by one block for the parts, and the body
//! takes the full damage (the phase's `onHurt` is DE's hurt hook).
//!
//! Draws: the flaming phase's server tick draws nothing (the breath cloud's placement is a
//! block scan); the scanning and attacking phases draw nothing on the server.

#![allow(
    clippy::cast_possible_truncation,
    clippy::suboptimal_flops,
    reason = "vanilla's float math casts and rounds explicitly"
)]

use crate::entity::mob::kinds::ender_dragon::phases::{
    DragonPhase, PhaseCx, PhaseOutcome, nearest_player_below,
};
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::world::BlockWorld;

/// `DragonSittingFlamingPhase.FLAME_DURATION`.
const FLAME_DURATION: i32 = 200;
/// `SITTING_FLAME_ATTACKS_COUNT`.
const SITTING_FLAME_ATTACKS: i32 = 4;
/// `WARMUP_TIME`.
const WARMUP_TIME: i32 = 10;

/// The flaming phase's fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FlamingPhase {
    /// `flameTicks`.
    pub flame_ticks: i32,
    /// `flameCount`.
    pub flame_count: i32,
    /// `flame`: the breath cloud this attack spawned (not saved).
    pub flame: Option<i32>,
}

impl FlamingPhase {
    /// `begin`: the tick counter restarts and the attack count grows.
    pub fn begin(&mut self) {
        self.flame_ticks = 0;
        self.flame_count += 1;
    }

    /// `end`: the breath cloud is discarded.
    pub fn discard(&mut self, world: &mut dyn BlockWorld) {
        if let Some(flame) = self.flame.take() {
            crate::entity::remove_entity(world, flame, crate::entity::RemovalReason::Discarded);
        }
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        self.flame_ticks += 1;
        if self.flame_ticks >= FLAME_DURATION {
            if self.flame_count >= SITTING_FLAME_ATTACKS {
                return PhaseOutcome::to(DragonPhase::Takeoff);
            }
            return PhaseOutcome::to(DragonPhase::SittingScanning);
        }
        if self.flame_ticks == WARMUP_TIME {
            // The breath cloud is placed at the head's ground: a block scan from the head's
            // half height down while the column is empty.
            let head = cx.body.head_pos;
            let look = crate::entity::mob::kinds::ender_dragon::movement::normalize(
                plank_types::Vec3::new(head.x - cx.body.pos.x, 0.0, head.z - cx.body.pos.z),
            );
            let x = head.x + look.x * 5.0 / 2.0;
            let z = head.z + look.z * 5.0 / 2.0;
            // `head.getY(0.5)`: the middle of the head's box.
            let initial_y = head.y + 0.5;
            let mut y = initial_y;
            loop {
                let pos = plank_types::BlockPos::new(
                    crate::entity::mob::kinds::ender_dragon::flight::mth_floor_double(x),
                    crate::entity::mob::kinds::ender_dragon::flight::mth_floor_double(y),
                    crate::entity::mob::kinds::ender_dragon::flight::mth_floor_double(z),
                );
                if !plank_data::blocks::is_air(cx.world.state(pos)) {
                    break;
                }
                y -= 1.0;
                if y < 0.0 {
                    y = initial_y;
                    break;
                }
            }
            let y = crate::entity::mob::kinds::ender_dragon::flight::mth_floor_double(y) + 1;
            let owner = cx
                .world
                .context_ref()
                .entities
                .get(cx.id)
                .map(|entity| entity.base.uuid);
            // `new AreaEffectCloud(level, x, y, z)`: radius 5, duration 200, the dragon breath
            // particle, the 0.25 duration scale and `new MobEffectInstance(INSTANT_DAMAGE)`
            // (amplifier 0, duration 0); wait 20 and reapplication 20 are the defaults.
            self.flame = crate::entity::cloud::spawn_dragon_breath(
                cx.world,
                plank_types::Vec3::new(x, f64::from(y), z),
                owner,
                5.0,
                200,
                0.0,
                crate::entity::cloud::BreathEffect {
                    amplifier: 0,
                    duration: 0,
                },
            );
        }
        PhaseOutcome::NONE
    }
}

/// `DragonSittingScanningPhase.SITTING_SCANNING_IDLE_TICKS`.
const SITTING_SCANNING_IDLE_TICKS: i32 = 100;
/// `SITTING_ATTACK_Y_VIEW_RANGE`.
const SITTING_ATTACK_Y_RANGE: f64 = 10.0;
/// `SITTING_ATTACK_VIEW_RANGE`.
const SITTING_ATTACK_RANGE: f64 = 20.0;
/// `SITTING_CHARGE_VIEW_RANGE`.
const SITTING_CHARGE_RANGE: f64 = 150.0;

/// The scanning phase's fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanningPhase {
    /// `scanningTime`.
    pub scanning_time: i32,
}

impl ScanningPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.scanning_time = 0;
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        self.scanning_time += 1;
        let target = nearest_player_below(
            cx,
            cx.body.pos,
            SITTING_ATTACK_RANGE,
            SITTING_ATTACK_Y_RANGE,
        );
        if let Some(target) = target {
            if self.scanning_time > 25 {
                return PhaseOutcome::to(DragonPhase::SittingAttacking);
            }
            let aim = crate::entity::mob::kinds::ender_dragon::movement::normalize(
                plank_types::Vec3::new(target.x - cx.body.pos.x, 0.0, target.z - cx.body.pos.z),
            );
            let yaw_rad = cx.body.yaw * (std::f32::consts::PI / 180.0);
            let dir = crate::entity::mob::kinds::ender_dragon::movement::normalize(
                plank_types::Vec3::new(
                    f64::from(mth_sin(f64::from(yaw_rad))),
                    0.0,
                    -f64::from(mth_cos(f64::from(yaw_rad))),
                ),
            );
            let dot = (dir.x * aim.x + dir.y * aim.y + dir.z * aim.z) as f32;
            let angle =
                (f64::from(dot).acos() * 180.0 / f64::from(std::f32::consts::PI)) as f32 + 0.5;
            if !(0.0..=10.0).contains(&angle) {
                let head = cx.body.head_pos;
                let x_attack_dist = target.x - head.x;
                let z_attack_dist = target.z - head.z;
                let y_rot_delta =
                    crate::entity::mob::kinds::ender_dragon::movement::wrap_degrees_f64(
                        180.0
                            - crate::util::mth::atan2(x_attack_dist, z_attack_dist) * 180.0
                                / f64::from(std::f32::consts::PI)
                            - f64::from(cx.body.yaw),
                    )
                    .clamp(-100.0, 100.0) as f32;
                let mut y_rot_a = cx.body.y_rot_a * 0.8;
                let mut dist = (x_attack_dist * x_attack_dist + z_attack_dist * z_attack_dist)
                    .sqrt() as f32
                    + 1.0;
                let rot_speed = dist;
                if dist > 40.0 {
                    dist = 40.0;
                }
                y_rot_a += y_rot_delta * (0.7 / dist / rot_speed);
                cx.body.y_rot_a = y_rot_a;
                cx.body.yaw += y_rot_a;
            }
        } else if self.scanning_time >= SITTING_SCANNING_IDLE_TICKS {
            let charge = nearest_player_below(cx, cx.body.pos, SITTING_CHARGE_RANGE, f64::MAX);
            let mut outcome = PhaseOutcome::to(DragonPhase::Takeoff);
            if let Some(target) = charge {
                outcome.then = Some(DragonPhase::ChargingPlayer);
                outcome.charge_target = Some(target);
            }
            return outcome;
        }
        PhaseOutcome::NONE
    }
}

/// The attacking phase's fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AttackingPhase {
    /// `attackingTicks`.
    pub attacking_ticks: i32,
}

impl AttackingPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.attacking_ticks = 0;
    }

    /// `doServerTick`: the 40-tick roar (the sound is a level event; the client plays it).
    pub fn tick(&mut self, _cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        let old = self.attacking_ticks;
        self.attacking_ticks += 1;
        if old >= 40 {
            return PhaseOutcome::to(DragonPhase::SittingFlaming);
        }
        PhaseOutcome::NONE
    }
}
