//! The panda's own goals (M11d PN), in the shape the goal selector needs: [`PandaGoal`] has
//! one variant per vanilla inner goal and the same method set as a `GoalKind` entry, so
//! `GoalKind::Panda` is a thin wrapper.
//!
//! Ported here: `PandaPanicGoal`, `PandaBreedGoal`, `PandaAttackGoal`, `PandaAvoidGoal`,
//! `PandaSitGoal`, `PandaLieOnBackGoal`, `PandaSneezeGoal`, `PandaLookAtPlayerGoal`,
//! `PandaRollGoal` and `PandaHurtByTargetGoal`.
//!
//! Draws are on the entity random `E` in vanilla's order. Known gaps, marked at the goal: the
//! breed goal's cross-goal look-at target (the goal instance is owned by the selector).

use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::entity::ai::goal::animal::{BreedGoal, PanicGoal};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::AvoidEntityGoal;
use crate::entity::ai::goal::target::{self, EntityClass, HurtByTargetGoal, inflate};
use crate::entity::ai::goal::{Flags, JUMP, LOOK, MOVE, TARGET, reduced_tick_delay};
use crate::entity::ai::targeting::TargetingConditions;

/// The panda's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum PandaGoal {
    /// `Panda.PandaPanicGoal`.
    Panic(PandaPanicGoal),
    /// `Panda.PandaBreedGoal`.
    Breed(PandaBreedGoal),
    /// `Panda.PandaAttackGoal`.
    Attack(PandaAttackGoal),
    /// `Panda.PandaAvoidGoal`.
    Avoid(PandaAvoidGoal),
    /// `Panda.PandaSitGoal`.
    Sit(PandaSitGoal),
    /// `Panda.PandaLieOnBackGoal`.
    LieOnBack(PandaLieOnBackGoal),
    /// `Panda.PandaSneezeGoal`.
    Sneeze(PandaSneezeGoal),
    /// `Panda.PandaLookAtPlayerGoal`.
    LookAtPlayer(PandaLookAtPlayerGoal),
    /// `Panda.PandaRollGoal`.
    Roll(PandaRollGoal),
    /// `Panda.PandaHurtByTargetGoal`.
    HurtByTarget(PandaHurtByTargetGoal),
}

impl PandaGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Panic(goal) => goal.flags(),
            Self::Breed(goal) => goal.flags(),
            Self::Attack(goal) => goal.flags(),
            Self::Avoid(goal) => goal.flags(),
            Self::Sit(goal) => goal.flags(),
            Self::LieOnBack(goal) => goal.flags(),
            Self::Sneeze(goal) => goal.flags(),
            Self::LookAtPlayer(goal) => goal.flags(),
            Self::Roll(goal) => goal.flags(),
            Self::HurtByTarget(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Panic(goal) => goal.java_name(),
            Self::Breed(goal) => goal.java_name(),
            Self::Attack(goal) => goal.java_name(),
            Self::Avoid(goal) => goal.java_name(),
            Self::Sit(goal) => goal.java_name(),
            Self::LieOnBack(goal) => goal.java_name(),
            Self::Sneeze(goal) => goal.java_name(),
            Self::LookAtPlayer(goal) => goal.java_name(),
            Self::Roll(goal) => goal.java_name(),
            Self::HurtByTarget(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        match self {
            Self::Panic(goal) => goal.can_use(cx),
            Self::Breed(goal) => goal.can_use(cx),
            Self::Attack(goal) => goal.can_use(cx),
            Self::Avoid(goal) => goal.can_use(cx),
            Self::Sit(goal) => goal.can_use(cx),
            Self::LieOnBack(goal) => goal.can_use(cx),
            Self::Sneeze(goal) => goal.can_use(cx),
            Self::LookAtPlayer(goal) => goal.can_use(cx),
            Self::Roll(goal) => goal.can_use(cx),
            Self::HurtByTarget(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        match self {
            Self::Panic(goal) => goal.can_continue(cx),
            Self::Breed(goal) => goal.can_continue(cx),
            Self::Attack(goal) => goal.can_continue(cx),
            Self::Avoid(goal) => goal.can_continue(cx),
            Self::Sit(goal) => goal.can_continue(cx),
            Self::LieOnBack(goal) => goal.can_continue(cx),
            Self::Sneeze(goal) => goal.can_continue(cx),
            Self::LookAtPlayer(goal) => goal.can_continue(cx),
            Self::Roll(goal) => goal.can_continue(cx),
            Self::HurtByTarget(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Panic(goal) => goal.is_interruptable(),
            Self::Breed(goal) => goal.is_interruptable(),
            Self::Attack(goal) => goal.is_interruptable(),
            Self::Avoid(goal) => goal.is_interruptable(),
            Self::Sit(goal) => goal.is_interruptable(),
            Self::LieOnBack(goal) => goal.is_interruptable(),
            Self::Sneeze(goal) => goal.is_interruptable(),
            Self::LookAtPlayer(goal) => goal.is_interruptable(),
            Self::Roll(goal) => goal.is_interruptable(),
            Self::HurtByTarget(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        match self {
            Self::Panic(goal) => goal.start(cx),
            Self::Breed(goal) => goal.start(cx),
            Self::Attack(goal) => goal.start(cx),
            Self::Avoid(goal) => goal.start(cx),
            Self::Sit(goal) => goal.start(cx),
            Self::LieOnBack(goal) => goal.start(cx),
            Self::Sneeze(goal) => goal.start(cx),
            Self::LookAtPlayer(goal) => goal.start(cx),
            Self::Roll(goal) => goal.start(cx),
            Self::HurtByTarget(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        match self {
            Self::Panic(goal) => goal.stop(cx),
            Self::Breed(goal) => goal.stop(cx),
            Self::Attack(goal) => goal.stop(cx),
            Self::Avoid(goal) => goal.stop(cx),
            Self::Sit(goal) => goal.stop(cx),
            Self::LieOnBack(goal) => goal.stop(cx),
            Self::Sneeze(goal) => goal.stop(cx),
            Self::LookAtPlayer(goal) => goal.stop(cx),
            Self::Roll(goal) => goal.stop(cx),
            Self::HurtByTarget(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        match self {
            Self::Panic(goal) => goal.tick(cx),
            Self::Breed(goal) => goal.tick(cx),
            Self::Attack(goal) => goal.tick(cx),
            Self::Avoid(goal) => goal.tick(cx),
            Self::Sit(goal) => goal.tick(cx),
            Self::LieOnBack(goal) => goal.tick(cx),
            Self::Sneeze(goal) => goal.tick(cx),
            Self::LookAtPlayer(goal) => goal.tick(cx),
            Self::Roll(goal) => goal.tick(cx),
            Self::HurtByTarget(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Panic(goal) => goal.requires_update_every_tick(),
            Self::Breed(goal) => goal.requires_update_every_tick(),
            Self::Attack(goal) => goal.requires_update_every_tick(),
            Self::Avoid(goal) => goal.requires_update_every_tick(),
            Self::Sit(goal) => goal.requires_update_every_tick(),
            Self::LieOnBack(goal) => goal.requires_update_every_tick(),
            Self::Sneeze(goal) => goal.requires_update_every_tick(),
            Self::LookAtPlayer(goal) => goal.requires_update_every_tick(),
            Self::Roll(goal) => goal.requires_update_every_tick(),
            Self::HurtByTarget(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `Panda.PandaPanicGoal`: vanilla's panic, stopped while sitting.
#[derive(Debug, Clone, PartialEq)]
pub struct PandaPanicGoal {
    /// The wrapped `PanicGoal`.
    pub inner: PanicGoal,
}

impl PandaPanicGoal {
    /// `new PandaPanicGoal(panda, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            inner: PanicGoal::new(speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaPanicGoal"
    }

    /// `canUse`: vanilla's (no panda gate).
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`: stops the navigation and fails while sitting.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        if super::panda_data(cx.mob).is_some_and(|data| data.is_sitting()) {
            cx.nav.stop();
            false
        } else {
            self.inner.can_continue(cx)
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Panda.PandaBreedGoal`: the breed goal, refused while unhappy and when no bamboo is near.
#[derive(Debug, Clone, PartialEq)]
pub struct PandaBreedGoal {
    /// The wrapped `BreedGoal`.
    pub inner: BreedGoal,
    /// `unhappyCooldown`.
    pub unhappy_cooldown: i32,
}

impl PandaBreedGoal {
    /// `new PandaBreedGoal(panda, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            inner: BreedGoal::new(speed),
            unhappy_cooldown: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaBreedGoal"
    }

    /// `canUse`: the breed goal, an unhappy counter of 0 and bamboo within reach; without
    /// bamboo it sets the unhappy counter (with a 600-tick cooldown) and fails. The look-at
    /// player target of the vanilla goal is not modelled.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        if !self.inner.can_use(cx)
            || super::panda_data(cx.mob).is_none_or(|data| data.unhappy_counter != 0)
        {
            return false;
        }
        if !can_find_bamboo(cx) {
            let ticks = cx.mob.base().tick_count;
            if self.unhappy_cooldown <= ticks {
                super::update(cx.mob, |data| {
                    data.unhappy_counter = super::TOTAL_UNHAPPY_TIME;
                });
                self.unhappy_cooldown = ticks + 600;
            }
            return false;
        }
        true
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `PandaBreedGoal.canFindBamboo`: the bamboo blocks in a 8-block square around the mob, three
/// blocks up, in the vanilla scan order.
fn can_find_bamboo(cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
    let origin = cx.mob.base().block_pos();
    let world = cx.mob.world.as_dyn();
    let is_bamboo = |pos: BlockPos| {
        plank_data::blocks::block_of_state(world.state(pos))
            .is_some_and(|block| block.name == "minecraft:bamboo")
    };
    for y_off in 0..3 {
        for r in 0..8 {
            let mut x = 0;
            while x <= r {
                let start_z = if x < r && x > -r { r } else { 0 };
                let mut z = start_z;
                loop {
                    let pos = BlockPos::new(origin.x + x, origin.y + y_off, origin.z + z);
                    if is_bamboo(pos) {
                        return true;
                    }
                    z = if z > 0 { -z } else { 1 - z };
                    if z > r {
                        break;
                    }
                }
                x = if x > 0 { -x } else { 1 - x };
            }
        }
    }
    false
}

/// `Panda.PandaAttackGoal`: the melee attack, only while the panda can perform an action.
#[derive(Debug, Clone, PartialEq)]
pub struct PandaAttackGoal {
    /// The wrapped `MeleeAttackGoal`.
    pub inner: MeleeAttackGoal,
}

impl PandaAttackGoal {
    /// `new PandaAttackGoal(panda, speed, trackTarget)`.
    pub fn new(speed: f64, track_target: bool) -> Self {
        Self {
            inner: MeleeAttackGoal::new(MeleeKind::Plain, speed, track_target),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaAttackGoal"
    }

    /// `canUse`: the panda can perform an action and the melee goal can run.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        super::can_perform_action(cx.mob) && self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Panda.PandaAvoidGoal`: the avoid goal, only for a worried panda that can act.
#[derive(Debug, Clone, PartialEq)]
pub struct PandaAvoidGoal {
    /// The wrapped `AvoidEntityGoal`.
    pub inner: AvoidEntityGoal,
}

impl PandaAvoidGoal {
    /// `new PandaAvoidGoal(panda, class, maxDist, walk, sprint)`.
    pub fn new(class: EntityClass, max_dist: f32, walk_speed: f64, sprint_speed: f64) -> Self {
        Self {
            inner: AvoidEntityGoal::new(class, max_dist, walk_speed, sprint_speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaAvoidGoal"
    }

    /// `canUse`: a worried panda that can act, and the avoid goal.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        super::panda_data(cx.mob).is_some_and(|data| data.is_worried())
            && super::can_perform_action(cx.mob)
            && self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `tryToSit()` of a goal: no forward input, the navigation stops and it sits.
fn try_to_sit(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    if super::in_water(cx.mob) {
        return;
    }
    cx.mob.mob_mut().mob.body.zza = 0.0;
    cx.nav.stop();
    super::update(cx.mob, |data| data.sit(true));
}

/// `Panda.PandaSitGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PandaSitGoal {
    /// `cooldown`.
    pub cooldown: i32,
}

impl PandaSitGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaSitGoal"
    }

    /// `canUse`: not a baby, not in water, able to act, not unhappy, and holding an item or
    /// with a panda-eatable item nearby.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        let ticks = cx.mob.base().tick_count;
        let data = super::panda_data(cx.mob);
        if self.cooldown > ticks
            || cx.mob.mob().is_baby()
            || super::in_water(cx.mob)
            || !super::can_perform_action(cx.mob)
            || data.is_none_or(|data| data.unhappy_counter > 0)
        {
            return false;
        }
        let hand = cx
            .mob
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .clone();
        !hand.is_empty() || !super::nearby_ground_food(cx.mob, 6.0).is_empty()
    }

    /// `canContinueToUse`: not in water, and the 600/2000 rolls (the lazy variant skips the
    /// 600 one).
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        if super::in_water(cx.mob) {
            return false;
        }
        let lazy = super::panda_data(cx.mob).is_some_and(|data| data.is_lazy());
        if !lazy && cx.mob.e().next_int(reduced_tick_delay(600)) == 1 {
            return false;
        }
        cx.mob.e().next_int(reduced_tick_delay(2000)) != 1
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: walks to the first nearby item at 1.2, or sits with an item in hand.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        let hand = cx
            .mob
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .clone();
        if hand.is_empty() {
            if let Some(first) = super::nearby_ground_food(cx.mob, 8.0).first() {
                cx.nav
                    .move_to_entity(cx.mob, EntityRef::Stored(*first), 1.2);
            }
        } else {
            try_to_sit(cx);
        }
        self.cooldown = 0;
    }

    /// Drops the hand snack and sets a cooldown (lazy pandas wait less), then
    /// stands the panda up either way.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.release_snack_and_rest(cx);
    }

    /// Release the held snack and settle the rest pause in one pass. The snack
    /// comes out of the hand first; only a real snack is then dropped in the
    /// world and priced into the cooldown — dropped before the pause is drawn
    /// (lazy pandas draw from the short bound), the draw spent on the way to
    /// `tick + (draw + 10) * 20`. An empty hand draws nothing and leaves the
    /// cooldown alone. The sitting flag clears last, either way.
    fn release_snack_and_rest(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        let dropped_stack = cx
            .mob
            .mob_mut()
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, plank_items::ItemStack::EMPTY);
        match (!dropped_stack.is_empty()).then_some(dropped_stack) {
            None => {}
            Some(released_stack) => {
                super::super::chicken::spawn_at_location(cx.mob, released_stack);
                let pause_bound =
                    if super::panda_data(cx.mob).is_some_and(|posture| posture.is_lazy()) {
                        50
                    } else {
                        150
                    };
                self.cooldown =
                    cx.mob.base().tick_count + (cx.mob.e().next_int(pause_bound) + 10) * 20;
            }
        }
        super::update(cx.mob, |posture| posture.sit(false));
    }

    /// `tick`: sits once it holds an item.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        let sitting = super::panda_data(cx.mob).is_some_and(|data| data.is_sitting());
        let hand = cx
            .mob
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .clone();
        if !sitting && !hand.is_empty() {
            try_to_sit(cx);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Panda.PandaLieOnBackGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PandaLieOnBackGoal {
    /// `cooldown`.
    pub cooldown: i32,
}

impl PandaLieOnBackGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaLieOnBackGoal"
    }

    /// `canUse`: a lazy panda that can act, 1 in 400.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        let ticks = cx.mob.base().tick_count;
        self.cooldown < ticks
            && super::panda_data(cx.mob).is_some_and(|data| data.is_lazy())
            && super::can_perform_action(cx.mob)
            && cx.mob.e().next_int(reduced_tick_delay(400)) == 1
    }

    /// `canContinueToUse`: the 600 roll (skipped when lazy) and the 2000 one.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        if super::in_water(cx.mob) {
            return false;
        }
        let lazy = super::panda_data(cx.mob).is_some_and(|data| data.is_lazy());
        if !lazy && cx.mob.e().next_int(reduced_tick_delay(600)) == 1 {
            return false;
        }
        cx.mob.e().next_int(reduced_tick_delay(2000)) != 1
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: lying on the back.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        super::update(cx.mob, |data| data.set_on_back(true));
        self.cooldown = 0;
    }

    /// `stop`: up again with a 200-tick cooldown.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        super::update(cx.mob, |data| data.set_on_back(false));
        self.cooldown = cx.mob.base().tick_count + 200;
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Panda.PandaSneezeGoal`: a baby sneezes now and then (weak ones much more often).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PandaSneezeGoal;

impl PandaSneezeGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaSneezeGoal"
    }

    /// `canUse`: a baby that can act: weak 1 in 500, else 1 in 6000 (the second roll only
    /// when the first missed).
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        if !cx.mob.mob().is_baby() || !super::can_perform_action(cx.mob) {
            return false;
        }
        if super::panda_data(cx.mob).is_some_and(|data| data.is_weak())
            && cx.mob.e().next_int(reduced_tick_delay(500)) == 1
        {
            return true;
        }
        cx.mob.e().next_int(reduced_tick_delay(6000)) == 1
    }

    /// `canContinueToUse`: never (one-shot).
    pub fn can_continue(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: sneezing.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        super::update(cx.mob, |data| data.sneeze(true));
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Panda.PandaLookAtPlayerGoal`: the look goal that remembers an entity set from outside.
#[derive(Debug, Clone, PartialEq)]
pub struct PandaLookAtPlayerGoal {
    /// The wrapped `LookAtPlayerGoal`.
    pub inner: LookAtPlayerGoal,
}

impl PandaLookAtPlayerGoal {
    /// `new PandaLookAtPlayerGoal(panda, type, lookDistance)`.
    pub fn new(class: EntityClass, look_distance: f32) -> Self {
        Self {
            inner: LookAtPlayerGoal::new(class, look_distance),
        }
    }

    /// `setTarget(entity)`: the remembered entity.
    pub fn set_target(&mut self, target: Option<EntityRef>) {
        self.inner.look_at = target;
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaLookAtPlayerGoal"
    }

    /// `canUse`: the probability float, then the nearest player only when nothing is
    /// remembered; the panda must be able to act.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        if cx.mob.e().next_float() >= self.inner.probability {
            return false;
        }
        if self.inner.look_at.is_none() {
            let distance = f64::from(self.inner.look_distance);
            let conditions = TargetingConditions::non_combat().range(distance);
            let candidates = target::players(cx.mob);
            let pos = cx.mob.base().pos;
            let from = Vec3::new(pos.x, cx.mob.eye_pos().y, pos.z);
            self.inner.look_at =
                target::nearest(cx, &candidates, &conditions, from).map(|facts| facts.entity);
        }
        super::can_perform_action(cx.mob) && self.inner.look_at.is_some()
    }

    /// `canContinueToUse`: a remembered entity and the shared goal's test.
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        self.inner.look_at.is_some() && self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`: only with a remembered entity.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        if self.inner.look_at.is_some() {
            self.inner.tick(cx);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Panda.PandaRollGoal`: a baby or playful panda rolls now and then.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PandaRollGoal;

impl PandaRollGoal {
    /// The goal's flags: it takes the move, look and jump flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK | JUMP
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaRollGoal"
    }

    /// `canUse`: a baby or playful panda on the ground that can act, when the block in front
    /// (from the yaw) is air below, or the playful 1-in-60, or the 1-in-500.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        let panda = super::panda_data(cx.mob);
        let baby = cx.mob.mob().is_baby();
        let playful = panda.is_some_and(|data| data.is_playful());
        if !(baby || playful) || !cx.mob.base().on_ground {
            return false;
        }
        if !super::can_perform_action(cx.mob) {
            return false;
        }
        let angle = cx.mob.base().yaw * (std::f32::consts::PI / 180.0);
        let x_dir = -crate::util::mth::sin(angle);
        let z_dir = crate::util::mth::cos(angle);
        let step = |dir: f32| {
            if dir.abs() > 0.5 {
                if dir > 0.0 { 1 } else { -1 }
            } else {
                0
            }
        };
        let base = cx.mob.base().block_pos();
        let front = BlockPos::new(base.x + step(x_dir), base.y - 1, base.z + step(z_dir));
        let air = plank_data::blocks::block_of_state(cx.mob.world.state(front))
            .is_some_and(|block| block.name == "minecraft:air");
        if air {
            return true;
        }
        if playful && cx.mob.e().next_int(reduced_tick_delay(60)) == 1 {
            return true;
        }
        cx.mob.e().next_int(reduced_tick_delay(500)) == 1
    }

    /// `canContinueToUse`: never (it starts the roll and ends).
    pub fn can_continue(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`: false.
    pub fn is_interruptable(&self) -> bool {
        false
    }

    /// `start`: rolling.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        super::update(cx.mob, |data| data.roll(true));
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut crate::entity::ai::AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Panda.PandaHurtByTargetGoal`: the hurt-by target, dropped once bamboo was taken or a bite
/// happened, and alerting only aggressive pandas.
#[derive(Debug, Clone, PartialEq)]
pub struct PandaHurtByTargetGoal {
    /// The wrapped `HurtByTargetGoal` (without the shared alerting).
    pub inner: HurtByTargetGoal,
}

impl PandaHurtByTargetGoal {
    /// `new PandaHurtByTargetGoal(panda).setAlertOthers()`.
    pub fn new() -> Self {
        Self {
            inner: HurtByTargetGoal::new(Vec::new()),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PandaHurtByTargetGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`: the shared one, unless bamboo was taken or a bite happened (then
    /// the target is cleared).
    pub fn can_continue(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) -> bool {
        let data = super::panda_data(cx.mob);
        if data.is_none_or(|data| !data.got_bamboo && !data.did_bite) {
            return self.inner.can_continue(cx);
        }
        cx.mob.set_target(None, crate::hooks::TargetReason::Unknown);
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the shared target, then the aggressive pandas alerted.
    pub fn start(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.start(cx);
        alert_aggressive_pandas(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut crate::entity::ai::AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

impl Default for PandaHurtByTargetGoal {
    fn default() -> Self {
        Self::new()
    }
}

/// `alertOther(other, hurtByMob)`: a nearby panda without a target that is aggressive takes
/// the attacker as target.
fn alert_aggressive_pandas(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    let Some(attacker) = cx.mob.mob().mob.last_hurt_by_mob.map(|(entity, _)| entity) else {
        return;
    };
    let within = cx.mob.attribute("minecraft:follow_range");
    let pos = cx.mob.base().pos;
    let cube = [pos.x, pos.y, pos.z, pos.x + 1.0, pos.y + 1.0, pos.z + 1.0];
    let area = inflate(cube, within, 10.0, within);
    let me = cx.mob.id;
    let panda_type = cx.mob.type_id();
    let nearby: Vec<i32> = cx
        .mob
        .living_in(&area, &mut |facts| {
            !facts.is_player && facts.type_id == panda_type
        })
        .into_iter()
        .filter_map(|facts| match facts.entity {
            EntityRef::Stored(id) => Some(id),
            EntityRef::Player(_) => None,
        })
        .collect();
    for id in nearby {
        if id == me {
            continue;
        }
        let (aggressive, has_target) = {
            let Some(entity) = cx.mob.world.context_ref().entities.get(id) else {
                continue;
            };
            let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
                continue;
            };
            (
                super::data(&mob.species).is_some_and(super::PandaData::is_aggressive),
                mob.mob.target.is_some(),
            )
        };
        if !aggressive || has_target {
            continue;
        }
        let mut ctx = crate::entity::mob::MobCtx {
            world: &mut *cx.mob.world,
            players: &mut *cx.mob.players,
            id,
        };
        ctx.set_target(
            Some(attacker),
            crate::hooks::TargetReason::TargetAttackedNearbyEntity,
        );
    }
}
