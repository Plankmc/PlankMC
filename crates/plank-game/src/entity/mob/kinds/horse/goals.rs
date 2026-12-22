//! The horse's own goals (M11d HA): [`RunAroundLikeCrazyGoal`] (the taming ride),
//! [`RandomStandGoal`] (the idle rear) and [`MountPanicGoal`] (the panic a mounted horse
//! keeps), in vanilla's registration order.
//!
//! The horse family's shared goals live in the goal library; this enum only wraps the three
//! that are the horse's own (the `Horse` arm of [`crate::entity::ai::goal::GoalKind`]).

use plank_types::Vec3;

use crate::entity::ai::goal::{Flags, MOVE, adjusted_tick_delay, animal::PanicGoal};
use crate::entity::ai::{AiCx, random_pos};
use crate::entity::mob::MobCtx;
use crate::entity::mob::kinds::horse::HorseData;

/// `AbstractHorse.getAmbientSoundInterval`: 400 ticks.
pub const AMBIENT_STAND_INTERVAL: i32 = 400;

/// `AbstractHorse.isMobControlled`: the base answers false (a camel overrides it in its own
/// species).
const fn is_mob_controlled(_cx: &MobCtx<'_>) -> bool {
    false
}

/// The horse's own goals, one variant per goal struct.
#[derive(Debug, Clone, PartialEq)]
pub enum HorseGoal {
    /// `RunAroundLikeCrazyGoal`.
    RunAroundLikeCrazy(RunAroundLikeCrazyGoal),
    /// `RandomStandGoal`.
    RandomStand(RandomStandGoal),
    /// `AbstractHorse.MountPanicGoal`.
    MountPanic(MountPanicGoal),
}

impl HorseGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.flags(),
            Self::RandomStand(goal) => goal.flags(),
            Self::MountPanic(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.java_name(),
            Self::RandomStand(goal) => goal.java_name(),
            Self::MountPanic(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.can_use(cx),
            Self::RandomStand(goal) => goal.can_use(cx),
            Self::MountPanic(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.can_continue(cx),
            Self::RandomStand(goal) => goal.can_continue(cx),
            Self::MountPanic(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.is_interruptable(),
            Self::RandomStand(goal) => goal.is_interruptable(),
            Self::MountPanic(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.start(cx),
            Self::RandomStand(goal) => goal.start(cx),
            Self::MountPanic(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.stop(cx),
            Self::RandomStand(goal) => goal.stop(cx),
            Self::MountPanic(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.tick(cx),
            Self::RandomStand(goal) => goal.tick(cx),
            Self::MountPanic(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::RunAroundLikeCrazy(goal) => goal.requires_update_every_tick(),
            Self::RandomStand(goal) => goal.requires_update_every_tick(),
            Self::MountPanic(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `RunAroundLikeCrazyGoal`: an untamed horse carrying a rider runs to a random spot; every
/// adjusted 50 ticks the rider's taming roll decides, and a failed roll raises the temper,
/// throws the rider and rears.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunAroundLikeCrazyGoal {
    /// `speedModifier`.
    pub speed_modifier: f64,
    /// `posX`, `posY`, `posZ`: where the horse runs.
    pub pos: Vec3,
}

impl RunAroundLikeCrazyGoal {
    /// `new RunAroundLikeCrazyGoal(horse, speedModifier)`.
    pub fn new(speed_modifier: f64) -> Self {
        Self {
            speed_modifier,
            pos: Vec3::ZERO,
        }
    }

    /// The goal's flags: `MOVE`.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RunAroundLikeCrazyGoal"
    }

    /// `canUse`: not mob controlled, not tamed, carrying a rider, and a random position was
    /// found (`DefaultRandomPos.getPos(horse, 5, 4)`).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let tamed = super::horse_of(cx.mob.mob()).is_some_and(HorseData::is_tamed);
        let vehicle = !cx.mob.base().passenger_ids.is_empty();
        if is_mob_controlled(cx.mob) || tamed || !vehicle {
            return false;
        }
        let Some(pos) = random_pos::default_pos(cx.mob, &*cx.nav, 5, 4) else {
            return false;
        };
        self.pos = pos;
        true
    }

    /// `start`: the navigation runs to the drawn position.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.pos;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed_modifier);
    }

    /// `canContinueToUse`: still untamed and carrying a rider, with the path not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let tamed = super::horse_of(cx.mob.mob()).is_some_and(HorseData::is_tamed);
        !tamed && !cx.nav.is_done() && !cx.mob.base().passenger_ids.is_empty()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
    }

    /// `tick`: the taming roll every `adjustedTickDelay(50)` (25, not updating every tick).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if super::horse_of(cx.mob.mob()).is_some_and(HorseData::is_tamed) {
            return;
        }
        // The gate draw comes first; the rider and temper rolls only happen on a pass.
        let gate_delay = adjusted_tick_delay(self.requires_update_every_tick(), 50);
        if cx.mob.e().next_int(gate_delay) != 0 {
            return;
        }
        let Some(mounted_rider) = cx.mob.base().passenger_ids.first().copied() else {
            return;
        };
        if cx.mob.players.living(mounted_rider).is_some() {
            let current_temper = match super::horse_of(cx.mob.mob()) {
                Some(mounted_horse) => mounted_horse.temper,
                None => 0,
            };
            let temper_ceiling =
                crate::entity::mob::kinds::abstract_horse::max_temper(cx.mob.mob());
            let temper_roll_wins =
                temper_ceiling > 0 && cx.mob.e().next_int(temper_ceiling) < current_temper;
            if temper_roll_wins {
                super::tame_with_name(cx.mob, mounted_rider);
                return;
            }
            if let Some(mounted_horse) = super::horse_of_mut(cx.mob.mob_mut()) {
                mounted_horse.modify_temper_capped(5, temper_ceiling);
            }
        }
        eject_passengers(cx.mob);
        super::make_mad(cx.mob);
        cx.mob.entity_event(6);
        super::refresh(cx.mob);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Entity.ejectPassengers` of the horse's riders: a player leaves through the player port,
/// a stored mob through the mount module.
fn eject_passengers(mob: &mut MobCtx<'_>) {
    for passenger in mob.base().passenger_ids.clone() {
        if mob.players.living(passenger).is_some() {
            crate::entity::mount::dismount_player(mob.world, mob.players, passenger);
        } else {
            crate::entity::mount::dismount(mob.world, passenger);
        }
    }
}

/// `RandomStandGoal`: now and then an idle horse rears with its ambient sound.
#[derive(Debug, Clone, PartialEq)]
pub struct RandomStandGoal {
    /// `nextStand`: negative after a reset, counted up every `canUse`.
    pub next_stand: i32,
}

impl Default for RandomStandGoal {
    fn default() -> Self {
        Self::new()
    }
}

impl RandomStandGoal {
    /// `new RandomStandGoal(horse)`: the interval starts negative.
    pub fn new() -> Self {
        Self {
            next_stand: -AMBIENT_STAND_INTERVAL,
        }
    }

    /// The goal's flags: none.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RandomStandGoal"
    }

    /// `canUse`: the counter grows past zero, then a `nextInt(1000) < nextStand` hit resets it
    /// and a second roll (`nextInt(10)`) starts the rear when the horse may move.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.next_stand += 1;
        if self.next_stand > 0 && cx.mob.e().next_int(1000) < self.next_stand {
            self.next_stand = -AMBIENT_STAND_INTERVAL;
            !is_immobile(cx) && cx.mob.e().next_int(10) == 0
        } else {
            false
        }
    }

    /// `canContinueToUse`: false (a one-shot goal).
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: rear and play the ambient stand sound at 1.0 volume and pitch.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        super::stand_if_possible(cx.mob);
        let sound = super::sounds(cx.mob.mob()).ambient;
        if let Some(sound) = sound {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`: true.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `AbstractHorse.isImmobile` for the horse: dead or dying, or mounted on a saddle, or
/// eating, or standing.
fn is_immobile(cx: &AiCx<'_, '_>) -> bool {
    let mob = cx.mob.mob();
    let dead = !cx.mob.base().is_alive() || mob.living.health <= 0.0;
    let vehicle = !cx.mob.base().passenger_ids.is_empty();
    let saddled = crate::entity::mob::saddle::is_saddled(mob);
    let horse = super::horse_of(mob);
    dead || (vehicle && saddled) || horse.is_some_and(|horse| horse.eating || horse.is_standing())
}

/// `AbstractHorse.MountPanicGoal`: `PanicGoal` unless a mob controls the mount.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MountPanicGoal {
    /// The wrapped panic.
    pub panic: PanicGoal,
}

impl MountPanicGoal {
    /// `new MountPanicGoal(speedModifier)`.
    pub fn new(speed_modifier: f64) -> Self {
        Self {
            panic: PanicGoal::new(speed_modifier),
        }
    }

    /// The goal's flags: `MOVE`.
    pub fn flags(&self) -> Flags {
        self.panic.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "MountPanicGoal"
    }

    /// `canUse`: the panic's, unless a mob controls the mount.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !is_mob_controlled(cx.mob) && self.panic.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.panic.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.panic.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.panic.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.panic.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.panic.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.panic.requires_update_every_tick()
    }
}
