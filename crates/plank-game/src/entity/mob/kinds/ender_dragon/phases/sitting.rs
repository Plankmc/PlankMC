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

use crate::entity::ai::sensing::Sensing;
use crate::entity::mob::kinds::ender_dragon::phases::{
    DragonPhase, PhaseCx, PhaseOutcome, nearest_player_in_sight,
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
    /// The dragon's sensing as the scan and the charge search fill it (never cleared, not
    /// saved).
    pub sight: Sensing,
}

impl ScanningPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.scanning_time = 0;
    }

    /// One scanning spell; the watching itself is in `watch_passersby`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        self.watch_passersby(cx)
    }

    /// Advance the clock first (it decides both exits), then watch: a close passerby is
    /// seen and turned toward, an absent one ends the spell after the long idle.
    fn watch_passersby(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        self.scanning_time += 1;
        let passerby = nearest_player_in_sight(
            cx,
            SITTING_ATTACK_RANGE,
            SITTING_ATTACK_Y_RANGE,
            &mut self.sight,
        );
        match passerby {
            Some(close_visitor) => {
                if self.scanning_time > 25 {
                    return PhaseOutcome::to(DragonPhase::SittingAttacking);
                }
                if !(0.0..=10.0).contains(&Self::bearing_gap(cx, close_visitor)) {
                    Self::nudge_head_toward(cx, close_visitor);
                }
                PhaseOutcome::NONE
            }
            None if self.scanning_time >= SITTING_SCANNING_IDLE_TICKS => {
                let far_visitor =
                    nearest_player_in_sight(cx, SITTING_CHARGE_RANGE, f64::MAX, &mut self.sight);
                let mut verdict = PhaseOutcome::to(DragonPhase::Takeoff);
                if let Some(charger) = far_visitor {
                    verdict.then = Some(DragonPhase::ChargingPlayer);
                    verdict.charge_target = Some(charger);
                }
                verdict
            }
            None => PhaseOutcome::NONE,
        }
    }

    /// The sideways gap between facing and the passerby, in degrees. The arithmetic
    /// grouping is pinned: single-precision facing, alignment narrowed before the
    /// arccosine, then the half-degree allowance added last.
    fn bearing_gap(cx: &PhaseCx<'_>, passerby: plank_types::Vec3) -> f32 {
        let sight_line = crate::entity::mob::kinds::ender_dragon::movement::normalize(
            plank_types::Vec3::new(passerby.x - cx.body.pos.x, 0.0, passerby.z - cx.body.pos.z),
        );
        let facing_rad = cx.body.yaw * (std::f32::consts::PI / 180.0);
        let facing_line =
            crate::entity::mob::kinds::ender_dragon::movement::normalize(plank_types::Vec3::new(
                f64::from(mth_sin(f64::from(facing_rad))),
                0.0,
                -f64::from(mth_cos(f64::from(facing_rad))),
            ));
        let alignment = (facing_line.x * sight_line.x
            + facing_line.y * sight_line.y
            + facing_line.z * sight_line.z) as f32;
        (f64::from(alignment).acos() * 180.0 / f64::from(std::f32::consts::PI)) as f32 + 0.5
    }

    /// Nudge the head toward the passerby. The turn terms stay in their pinned order:
    /// decay, then the clamped bearing error scaled by the span divisions, then the yaw
    /// gains the whole velocity.
    fn nudge_head_toward(cx: &mut PhaseCx<'_>, passerby: plank_types::Vec3) {
        let cranium = cx.body.head_pos;
        let sideways_span = passerby.x - cranium.x;
        let depth_span = passerby.z - cranium.z;
        let bearing_error = crate::entity::mob::kinds::ender_dragon::movement::wrap_degrees_f64(
            180.0
                - crate::util::mth::atan2(sideways_span, depth_span) * 180.0
                    / f64::from(std::f32::consts::PI)
                - f64::from(cx.body.yaw),
        )
        .clamp(-100.0, 100.0) as f32;
        let mut turn_velocity = cx.body.y_rot_a * 0.8;
        let mut span_length =
            (sideways_span * sideways_span + depth_span * depth_span).sqrt() as f32 + 1.0;
        let full_span = span_length;
        if span_length > 40.0 {
            span_length = 40.0;
        }
        turn_velocity += bearing_error * (0.7 / span_length / full_span);
        cx.body.y_rot_a = turn_velocity;
        cx.body.yaw += turn_velocity;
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
