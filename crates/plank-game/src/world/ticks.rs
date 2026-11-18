//! Scheduled block and fluid ticks: recorded into the chunk's
//! [`ScheduledTicks`](plank_world::ScheduledTicks), never run (D9).
//!
//! Vanilla's `Level.scheduleTick` turns a delay into an absolute trigger tick and takes the
//! next level-wide sub-tick number, even when the chunk already holds a tick of that type at
//! that position (the new tick is then dropped). Scheduling into an unloaded chunk is a
//! no-op (vanilla logs it in development builds only).

use plank_types::BlockPos;
use plank_world::ScheduledTick;

use super::BlockWorld;

/// Tick priority (`TickPriority`): lower runs first among ticks of the same game tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[allow(missing_docs)] // named after the vanilla constants
pub enum TickPriority {
    ExtremelyHigh = -3,
    VeryHigh = -2,
    High = -1,
    #[default]
    Normal = 0,
    Low = 1,
    VeryLow = 2,
    ExtremelyLow = 3,
}

/// Which list a tick goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TickKind {
    /// `block_ticks`, typed by block id (e.g. `minecraft:sand`).
    Block,
    /// `fluid_ticks`, typed by fluid id (e.g. `minecraft:water`).
    Fluid,
}

/// `Level.scheduleTick(pos, type, delay, priority)`: records a tick of `kind` typed `type_id`
/// at `pos`, firing `delay` ticks from now. Returns whether the chunk took it (`false` when
/// the chunk is not loaded or already holds a tick of that type at `pos`).
pub fn schedule_tick(
    world: &mut dyn BlockWorld,
    kind: TickKind,
    pos: BlockPos,
    type_id: &str,
    delay: i32,
    priority: TickPriority,
) -> bool {
    let trigger_tick = world.game_time().saturating_add(i64::from(delay));
    let context = world.context();
    let sub_tick_order = context.sub_tick;
    context.sub_tick += 1;
    let Some(ticks) = world.ticks_mut(pos) else {
        return false;
    };
    let list = match kind {
        TickKind::Block => &mut ticks.blocks,
        TickKind::Fluid => &mut ticks.fluids,
    };
    list.schedule(ScheduledTick {
        kind: type_id.to_owned(),
        pos,
        trigger_tick,
        priority: priority as i32,
        sub_tick_order,
    })
}

/// `hasScheduledTick(pos, type)`: whether a tick of `kind` typed `type_id` is pending at
/// `pos`, loaded ticks included. `false` in unloaded chunks.
pub fn has_scheduled_tick(
    world: &dyn BlockWorld,
    kind: TickKind,
    pos: BlockPos,
    type_id: &str,
) -> bool {
    world.ticks(pos).is_some_and(|ticks| match kind {
        TickKind::Block => ticks.blocks.has(pos, type_id),
        TickKind::Fluid => ticks.fluids.has(pos, type_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn ticks_are_recorded_once_per_type_and_position() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(3, 70, -2);
        assert!(schedule_tick(
            &mut world,
            TickKind::Block,
            pos,
            "minecraft:sand",
            2,
            TickPriority::Normal
        ));
        assert!(!schedule_tick(
            &mut world,
            TickKind::Block,
            pos,
            "minecraft:sand",
            5,
            TickPriority::High
        ));
        assert!(schedule_tick(
            &mut world,
            TickKind::Fluid,
            pos,
            "minecraft:water",
            5,
            TickPriority::Normal
        ));
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            pos,
            "minecraft:sand"
        ));
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Fluid,
            pos,
            "minecraft:sand"
        ));
        let ticks = world.ticks(pos).unwrap();
        let block = &ticks.blocks.scheduled()[0];
        assert_eq!((block.trigger_tick, block.sub_tick_order), (102, 0));
        // The rejected tick still used sub-tick 1.
        assert_eq!(ticks.fluids.scheduled()[0].sub_tick_order, 2);
        assert_eq!(ticks.fluids.to_saved(103)[0].delay, 2);
    }

    #[test]
    fn unloaded_chunks_take_no_ticks() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(1000, 70, 0);
        world.unload(pos.chunk());
        assert!(!schedule_tick(
            &mut world,
            TickKind::Block,
            pos,
            "minecraft:sand",
            2,
            TickPriority::Normal
        ));
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Block,
            pos,
            "minecraft:sand"
        ));
    }
}
