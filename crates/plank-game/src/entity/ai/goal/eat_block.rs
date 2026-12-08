//! `EatBlockGoal` (M11b WPS, the sheep's grazing).
//!
//! **canUse**: `E.nextInt(reducedTickDelay(50))` for a baby, `reducedTickDelay(1000)` for an
//! adult, must be 0; then the block at the feet is `#edible_for_sheep`, or the block below is
//! a grass block.
//!
//! **start**: the animation runs `reducedTickDelay(40)` ticks, entity event 10 (the head-down
//! animation) and the navigation stops. It continues while the animation runs.
//!
//! **tick**: the animation counts down; at `reducedTickDelay(4)` left the mob eats (Paper's
//! form): an edible plant at the feet asks `entity.change_block` (to the plant's fluid, i.e.
//! air or water; the event starts cancelled when `mob_griefing` is off) and, allowed, is
//! destroyed without drops (level event 2001); otherwise a grass block below asks the hook
//! (to dirt) and, allowed, plays level event 2001 with the grass block's state and becomes
//! dirt (flags 2). Either way the mob ate ([`crate::entity::mob::kinds::ate`]), even when the
//! hook refused the block change.

use plank_types::BlockPos;

use super::{Flags, JUMP, LOOK, MOVE, reduced_tick_delay};
use crate::entity::ai::AiCx;
use crate::hooks::{Decision, EntityChangeBlock};
use crate::world::events::WorldEvent;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};

/// Entity event 10: the eating animation (`EntityEvent.EAT_GRASS`).
pub const EAT_GRASS_EVENT: i8 = 10;
/// Level event 2001: block break particles and sound.
const DESTROY_BLOCK_EVENT: i32 = 2001;
/// `#minecraft:edible_for_sheep`.
const EDIBLE: &str = "minecraft:edible_for_sheep";

/// `EatBlockGoal`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EatBlockGoal {
    /// `eatAnimationTick`.
    pub eat_animation_tick: i32,
}

impl EatBlockGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK | JUMP
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "EatBlockGoal"
    }

    /// `canUse`: see the module documentation.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let chance = reduced_tick_delay(if cx.mob.mob().is_baby() { 50 } else { 1000 });
        if cx.mob.e().next_int(chance) != 0 {
            return false;
        }
        let pos = cx.mob.base().block_pos();
        let world = cx.mob.world.as_dyn();
        is_edible(world.state(pos)) || is_grass_block(world.state(below(pos)))
    }

    /// `canContinueToUse`: the animation still runs.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        self.eat_animation_tick > 0
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the animation, entity event 10, the navigation stopped.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.eat_animation_tick = reduced_tick_delay(40);
        cx.mob.entity_event(EAT_GRASS_EVENT);
        cx.nav.stop();
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.eat_animation_tick = 0;
    }

    /// `tick`: see the module documentation.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.eat_animation_tick = (self.eat_animation_tick - 1).max(0);
        if self.eat_animation_tick != reduced_tick_delay(4) {
            return;
        }
        let pos = cx.mob.base().block_pos();
        let state = cx.mob.world.state(pos);
        if is_edible(state) {
            let to = crate::world::fluid_block(state);
            if change_allowed(cx, pos, to) {
                let breaker = Some(cx.mob.id);
                crate::world::destroy_block(&mut *cx.mob.world, pos, false, breaker, UPDATE_LIMIT);
            }
            crate::entity::mob::kinds::ate(cx.mob);
            return;
        }
        let below = below(pos);
        if !is_grass_block(cx.mob.world.state(below)) {
            return;
        }
        let dirt = plank_data::blocks::default_state("minecraft:dirt").unwrap_or(0);
        if change_allowed(cx, below, dirt) {
            let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap_or(0);
            cx.mob.world.context().events.push(WorldEvent::LevelEvent {
                event: DESTROY_BLOCK_EVENT,
                pos: below,
                data: i32::from(grass),
                global: false,
                except: None,
            });
            cx.mob.set_block(below, dirt, UpdateFlags::CLIENTS);
        }
        crate::entity::mob::kinds::ate(cx.mob);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The block under `pos`.
fn below(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y - 1, pos.z)
}

/// `#edible_for_sheep`.
fn is_edible(state: u16) -> bool {
    crate::blocks::families::state::in_tag(state, EDIBLE)
}

/// `is(Blocks.GRASS_BLOCK)`.
fn is_grass_block(state: u16) -> bool {
    crate::blocks::families::state::name(state) == "minecraft:grass_block"
}

/// Paper's `callEntityChangeBlockEvent(mob, pos, to, !mob_griefing)`: whether the change
/// happens.
fn change_allowed(cx: &mut AiCx<'_, '_>, pos: BlockPos, to: u16) -> bool {
    let cancelled = !cx.mob.rules().mob_griefing;
    let event = EntityChangeBlock {
        entity: cx.mob.id,
        pos,
        to,
        cancelled,
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    match hooks.ask(|hooks| hooks.entity_change_block(scope, &event)) {
        Decision::Allow => !cancelled,
        Decision::Cancel => false,
        Decision::Modify(allowed) => allowed,
    }
}
