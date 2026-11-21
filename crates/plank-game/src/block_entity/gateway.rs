//! End gateways (M9b design D35; package ST, GR §1.12): the age and the beam block event every
//! 2400 game ticks with its 40-tick cooldown (teleporting is M10).
//!
//! The server ticker (`TheEndGatewayBlockEntity.portalTick`) adds 1 to the age (`Age`, a long
//! kept in the block entity's NBT); a gateway that is not cooling down and whose new age is a
//! multiple of [`ATTENTION_INTERVAL`] starts the cooldown: block event (1, 0) — the beam
//! clients draw — and one `setChanged`. One more `setChanged` follows whenever the tick ends
//! the spawn phase (age 200) or starts or ends the cooldown. The age is written through
//! quietly on the other ticks (vanilla changes it without `setChanged`: the dirty rule of
//! D23). The block event (`triggerEvent` 1) is sent while the gateway's block entity is there.
//!
//! The cooldown is transient in vanilla (never saved). End gateways have no live entry in the
//! store, so Plank derives it from the age: 40 ticks after a beam at a positive multiple of
//! 2400, counting down by one per tick. A gateway reloaded during those 40 ticks therefore
//! keeps cooling down where vanilla's starts again at 0 (and a gateway whose saved age is
//! within 40 ticks past a multiple of 2400 cools down until then), and an entity's teleport
//! (M10) does not start one.

use plank_nbt::Tag;
use plank_types::BlockPos;

use crate::world::block_events::block_event;
use crate::world::{BlockWorld, block_id};

/// The saved age.
const AGE: &str = "Age";
/// Ticks of the spawn phase (`SPAWN_TIME`).
pub const SPAWN_TIME: i64 = 200;
/// Ticks of the cooldown (`COOLDOWN_TIME`).
pub const COOLDOWN_TIME: i64 = 40;
/// Ticks between two beams (`ATTENTION_INTERVAL`).
pub const ATTENTION_INTERVAL: i64 = 2400;
/// The beam's block event type (`triggerCooldown`).
pub const EVENT_COOLDOWN: i32 = 1;

/// The cooldown left at the end of the tick that brought the gateway to `age`: the 40 ticks
/// after a beam at a positive multiple of [`ATTENTION_INTERVAL`] (see the module
/// documentation).
pub fn cooldown_at(age: i64) -> i64 {
    let since = age.rem_euclid(ATTENTION_INTERVAL);
    if age - since > 0 && since <= COOLDOWN_TIME {
        COOLDOWN_TIME - since
    } else {
        0
    }
}

/// `isSpawning`.
const fn is_spawning(age: i64) -> bool {
    age < SPAWN_TIME
}

/// Whether the block entity at `pos` is an end gateway's.
fn has_gateway(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.block_entity(pos).is_some_and(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
            == Some("minecraft:end_gateway")
    })
}

/// The saved age of the gateway at `pos` (`getLongOr("Age", 0)`).
fn age(world: &dyn BlockWorld, pos: BlockPos) -> i64 {
    world
        .block_entity(pos)
        .and_then(|entity| match entity.nbt.get(AGE) {
            Some(&Tag::Long(age)) => Some(age),
            Some(&Tag::Int(age)) => Some(i64::from(age)),
            Some(&Tag::Short(age)) => Some(i64::from(age)),
            Some(&Tag::Byte(age)) => Some(i64::from(age)),
            _ => None,
        })
        .unwrap_or(0)
}

/// `BlockEntity.setChanged(level, pos, state)`: the chunk becomes unsaved (the age written
/// with it), then the comparators hear it.
fn set_changed(world: &mut dyn BlockWorld, pos: BlockPos, age: i64) {
    if let Some(entity) = world.block_entity_mut(pos) {
        entity.nbt.insert(AGE, age);
    }
    let state = world.state(pos);
    if !plank_data::blocks::is_air(state) {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(state));
    }
}

/// The ticker of end gateways (see the module documentation).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if !has_gateway(world.as_dyn(), pos) {
        return;
    }
    let old = age(world.as_dyn(), pos);
    let spawning = is_spawning(old);
    let cooling_down = cooldown_at(old) > 0;
    let age = old.wrapping_add(1);
    let mut changes = 0;
    if !cooling_down && age % ATTENTION_INTERVAL == 0 && age > 0 {
        // `triggerCooldown`.
        let state = world.state(pos);
        block_event(world, pos, state, EVENT_COOLDOWN, 0);
        changes += 1;
    }
    if spawning != is_spawning(age) || cooling_down != (cooldown_at(age) > 0) {
        changes += 1;
    }
    if changes == 0 {
        if let Some(entity) = world.block_entity_quiet_mut(pos) {
            entity.nbt.insert(AGE, age);
        }
        return;
    }
    for _ in 0..changes {
        set_changed(world, pos, age);
    }
}

/// `triggerEvent`: the beam (event 1) is sent while the gateway's block entity is there (it
/// restarts the cooldown, which Plank derives from the age); any other event is not.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (state, b1);
    b0 == EVENT_COOLDOWN && has_gateway(world.as_dyn(), pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::events::WorldEvent;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;

    const POS: BlockPos = BlockPos::new(2, -60, 2);

    fn unsaved(world: &MemoryWorld) -> bool {
        world.chunk(POS.chunk()).unwrap().is_unsaved()
    }

    fn saved_age(world: &MemoryWorld) -> Option<i64> {
        world.block_entity(POS)?.nbt.long(AGE)
    }

    /// The beams sent since the last call: `(b0, b1)` of the `block_event`s at `POS`.
    fn take_beams(world: &mut MemoryWorld) -> Vec<(u8, u8)> {
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::BlockEvent { pos, b0, b1, .. } if pos == POS => Some((b0, b1)),
                _ => None,
            })
            .collect()
    }

    fn gateway_with_age(world: &mut MemoryWorld, age: i64) {
        let gateway = plank_data::blocks::default_state("minecraft:end_gateway").unwrap();
        world.set_block_default(POS, gateway, UpdateFlags::ALL);
        world.block_entity_mut(POS).unwrap().nbt.insert(AGE, age);
        world.context().events.drain().for_each(drop);
        world.mark_saved(POS.chunk());
    }

    /// D35, GR §1.12: the age goes up by one per tick, written through quietly; at a multiple
    /// of 2400 the gateway queues the beam block event (1, 0), sent in the next tick's
    /// block-event phase, and calls `setChanged` (the chunk becomes unsaved); the 40-tick
    /// cooldown that follows calls `setChanged` again only when it ends; the end of the spawn
    /// phase (age 200) calls it too. `triggerEvent` answers the beam only, with the block
    /// entity there.
    #[test]
    fn end_gateway_beam_events() {
        let mut world = MemoryWorld::new();
        gateway_with_age(&mut world, 2390);
        world.step(9);
        assert_eq!(saved_age(&world), Some(2399));
        assert!(!unsaved(&world), "the age alone is written quietly");
        assert!(take_beams(&mut world).is_empty());
        world.step(1);
        assert_eq!(saved_age(&world), Some(2400));
        assert!(unsaved(&world), "the beam calls setChanged");
        let queued: Vec<(i32, i32)> = world
            .context()
            .block_events
            .records()
            .iter()
            .map(|record| (record.b0, record.b1))
            .collect();
        assert_eq!(queued, [(EVENT_COOLDOWN, 0)]);
        assert!(take_beams(&mut world).is_empty());
        world.mark_saved(POS.chunk());
        world.step(1);
        assert_eq!(take_beams(&mut world), [(1, 0)]);
        assert!(!unsaved(&world));
        // The cooldown: 40 ticks, quiet until it ends at age 2440.
        world.step(38);
        assert_eq!(cooldown_at(2439), 1);
        assert!(!unsaved(&world));
        world.step(1);
        assert_eq!(saved_age(&world), Some(2440));
        assert!(unsaved(&world), "the end of the cooldown calls setChanged");
        world.mark_saved(POS.chunk());
        world.step(2359);
        assert!(take_beams(&mut world).is_empty());
        assert!(!unsaved(&world));
        world.step(2);
        assert_eq!(take_beams(&mut world), [(1, 0)]);
        assert_eq!(saved_age(&world), Some(4801));

        // A fresh gateway: the spawn phase ends at age 200 with a `setChanged`.
        gateway_with_age(&mut world, 0);
        world.step(199);
        assert!(!unsaved(&world));
        world.step(1);
        assert_eq!(saved_age(&world), Some(200));
        assert!(unsaved(&world));

        // `triggerEvent`: the beam only, with the block entity there.
        let state = world.state(POS);
        assert!(trigger_event(&mut world, state, POS, 1, 0));
        assert!(!trigger_event(&mut world, state, POS, 2, 0));
        world.take_block_entity(POS);
        assert!(!trigger_event(&mut world, state, POS, 1, 0));
    }

    #[test]
    fn cooldown_follows_the_beams() {
        assert_eq!(cooldown_at(0), 0);
        assert_eq!(cooldown_at(39), 0);
        assert_eq!(cooldown_at(2399), 0);
        assert_eq!(cooldown_at(2400), 40);
        assert_eq!(cooldown_at(2401), 39);
        assert_eq!(cooldown_at(2440), 0);
        assert_eq!(cooldown_at(4810), 30);
        assert_eq!(cooldown_at(-10), 0);
    }
}
