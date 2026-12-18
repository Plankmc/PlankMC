//! Scheduled block and fluid ticks (M9 design D3, D4).
//!
//! Each chunk keeps its ticks in [`ScheduledTicks`](plank_world::ScheduledTicks); the level's
//! runners ([`level::LevelTicks`], one for blocks and one for fluids, in the
//! [`WorldContext`](super::WorldContext)) index the chunks by their next trigger and run the due
//! ticks in phase 5a ([`super::level::scheduled_ticks`]).
//!
//! Vanilla's `Level.scheduleTick` turns a delay into an absolute trigger tick
//! (`trigger = game_time + delay`) and takes the next level-wide sub-tick number, even when
//! the chunk already holds a tick of that type at that position (the new tick is then
//! dropped). Scheduling into an unloaded chunk is a no-op (vanilla logs it in development
//! builds only). When the new tick becomes its chunk's head, the runner's index follows, so a
//! fluid tick scheduled with a due trigger during the block phase runs in the same tick's
//! fluid phase (TK §1.5.4).
//!
//! Tick types are numeric: the `minecraft:block` registry id ([`super::block_id`]) for block
//! ticks, the `minecraft:fluid` registry id ([`crate::fluids::WATER`], ...) for fluid ticks.

pub mod level;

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
    /// `block_ticks`, typed by `minecraft:block` registry id.
    Block,
    /// `fluid_ticks`, typed by `minecraft:fluid` registry id.
    Fluid,
}

/// `Level.scheduleTick(pos, type, delay, priority)`: records a tick of `kind` typed `type_id`
/// at `pos`, firing `delay` ticks from now. Returns whether the chunk took it (`false` when
/// the chunk is not loaded or already holds a tick of that type at `pos`).
pub fn schedule_tick(
    world: &mut dyn BlockWorld,
    kind: TickKind,
    pos: BlockPos,
    type_id: u32,
    delay: i32,
    priority: TickPriority,
) -> bool {
    let flowing = kind == TickKind::Fluid
        && plank_data::game_data::current() == plank_data::GameVersion::V26_3
        && {
            let fluid = crate::fluids::state::fluid_state(world.state(pos));
            !fluid.is_empty() && !fluid.is_source()
        };
    schedule_tick_inner(world, kind, pos, type_id, delay, priority, flowing)
}

/// `scheduleTick(pos, fluid, delay)` of the liquid block state `state`: the fluid tick type
/// and whether it is flowing come from `state`, not from a lookup of the world (which can
/// already hold a converted block during a shape update).
pub fn schedule_fluid_tick(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    delay: i32,
    priority: TickPriority,
) -> bool {
    let fluid = crate::fluids::state::fluid_state(state);
    let type_id = crate::fluids::state::fluid_type(state);
    let flowing = plank_data::game_data::current() == plank_data::GameVersion::V26_3
        && !fluid.is_empty()
        && !fluid.is_source();
    schedule_tick_inner(
        world,
        TickKind::Fluid,
        pos,
        type_id,
        delay,
        priority,
        flowing,
    )
}

fn schedule_tick_inner(
    world: &mut dyn BlockWorld,
    kind: TickKind,
    pos: BlockPos,
    type_id: u32,
    delay: i32,
    priority: TickPriority,
    flowing: bool,
) -> bool {
    let trigger_tick = world.game_time().saturating_add(i64::from(delay));
    let context = world.context();
    let sub_tick_order = context.sub_tick;
    context.sub_tick += 1;
    let Some(ticks) = world.ticks_mut(pos) else {
        return false;
    };
    let container = level::list_mut(ticks, kind);
    let added = container.schedule(ScheduledTick {
        kind: type_id,
        pos,
        trigger_tick,
        priority: priority as i32,
        sub_tick_order,
        flowing,
    });
    if !added {
        return false;
    }
    // Scheduled sub-ticks are unique, so the head is this tick exactly when they match.
    let is_head = container
        .peek()
        .is_some_and(|head| head.sub_tick_order == sub_tick_order && head.pos == pos);
    if is_head {
        level::runner(world.context(), kind).head_scheduled(pos.chunk(), trigger_tick);
    }
    true
}

/// `scheduleTick(pos, block, delay)` with the normal priority: a block tick typed by the block
/// of `state`.
pub fn schedule_block_tick(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, delay: i32) {
    schedule_tick(
        world,
        TickKind::Block,
        pos,
        super::block_id(state),
        delay,
        TickPriority::Normal,
    );
}

/// `hasScheduledTick(pos, type)`: whether a tick of `kind` typed `type_id` is pending at
/// `pos`, loaded ticks included. `false` in unloaded chunks, and for a tick the running game
/// tick already collected ([`will_tick_this_tick`] answers for those).
pub fn has_scheduled_tick(
    world: &dyn BlockWorld,
    kind: TickKind,
    pos: BlockPos,
    type_id: u32,
) -> bool {
    world.ticks(pos).is_some_and(|ticks| match kind {
        TickKind::Block => ticks.blocks.has(pos, type_id),
        TickKind::Fluid => ticks.fluids.has(pos, type_id),
    })
}

/// `willTickThisTick(pos, type)`: whether a tick of `kind` typed `type_id` at `pos` was
/// collected by this tick's run and has not run yet (D4; redstone torches and diodes guard
/// their schedules with it).
pub fn will_tick_this_tick(
    world: &dyn BlockWorld,
    kind: TickKind,
    pos: BlockPos,
    type_id: u32,
) -> bool {
    let context = world.context_ref();
    match kind {
        TickKind::Block => context.block_ticks.will_tick_this_tick(pos, type_id),
        TickKind::Fluid => context.fluid_ticks.will_tick_this_tick(pos, type_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fluids;
    use crate::world::memory::MemoryWorld;

    fn sand() -> u32 {
        crate::world::block_id(plank_data::blocks::default_state("minecraft:sand").unwrap())
    }

    #[test]
    fn ticks_are_recorded_once_per_type_and_position() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(3, 70, -2);
        assert!(schedule_tick(
            &mut world,
            TickKind::Block,
            pos,
            sand(),
            2,
            TickPriority::Normal
        ));
        assert!(!schedule_tick(
            &mut world,
            TickKind::Block,
            pos,
            sand(),
            5,
            TickPriority::High
        ));
        assert!(schedule_tick(
            &mut world,
            TickKind::Fluid,
            pos,
            fluids::WATER,
            5,
            TickPriority::Normal
        ));
        assert!(has_scheduled_tick(&world, TickKind::Block, pos, sand()));
        assert!(!has_scheduled_tick(&world, TickKind::Fluid, pos, sand()));
        assert!(has_scheduled_tick(
            &world,
            TickKind::Fluid,
            pos,
            fluids::WATER
        ));
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Fluid,
            pos,
            fluids::LAVA
        ));
        assert!(!will_tick_this_tick(&world, TickKind::Block, pos, sand()));
        let ticks = world.ticks(pos).unwrap();
        let block = ticks.blocks.peek().unwrap();
        assert_eq!((block.trigger_tick, block.sub_tick_order), (102, 0));
        // The rejected tick still used sub-tick 1.
        assert_eq!(ticks.fluids.peek().unwrap().sub_tick_order, 2);
        assert_eq!(ticks.fluids.pack(103)[0].delay, 2);
        // Both heads are indexed by their runners.
        let context = world.context_ref();
        assert_eq!(context.block_ticks.next_trigger(pos.chunk()), Some(102));
        assert_eq!(context.fluid_ticks.next_trigger(pos.chunk()), Some(105));
    }

    #[test]
    fn index_follows_new_heads_only() {
        let mut world = MemoryWorld::new();
        let chunk = BlockPos::new(0, 64, 0).chunk();
        let at = |x| BlockPos::new(x, 64, 0);
        schedule_tick(
            &mut world,
            TickKind::Block,
            at(0),
            sand(),
            5,
            TickPriority::Normal,
        );
        assert_eq!(world.context_ref().block_ticks.next_trigger(chunk), Some(5));
        // Not the head: the index keeps the earlier trigger.
        schedule_tick(
            &mut world,
            TickKind::Block,
            at(1),
            sand(),
            9,
            TickPriority::Normal,
        );
        assert_eq!(world.context_ref().block_ticks.next_trigger(chunk), Some(5));
        // A new head moves it.
        schedule_tick(
            &mut world,
            TickKind::Block,
            at(2),
            sand(),
            2,
            TickPriority::Low,
        );
        assert_eq!(world.context_ref().block_ticks.next_trigger(chunk), Some(2));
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
            sand(),
            2,
            TickPriority::Normal
        ));
        assert!(!has_scheduled_tick(&world, TickKind::Block, pos, sand()));
        // The sub-tick was consumed anyway.
        assert_eq!(world.context_ref().sub_tick, 1);
    }
}
