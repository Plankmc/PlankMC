//! End gateways (M9b design D35; package ST, GR §1.12): the age and the beam block event every
//! 2400 game ticks with its 40-tick cooldown (teleporting: [`crate::fire::portal`]).
//!
//! The server ticker (`TheEndGatewayBlockEntity.portalTick`) adds 1 to the age (`Age`, a long
//! kept in the block entity's NBT); a gateway that is not cooling down and whose new age is a
//! multiple of [`ATTENTION_INTERVAL`] starts the cooldown: block event (1, 0) — the beam
//! clients draw — and one `setChanged`. One more `setChanged` follows whenever the tick ends
//! the spawn phase (age 200) or starts or ends the cooldown. The age is written through
//! quietly on the other ticks (vanilla changes it without `setChanged`: the dirty rule of
//! D23). The block event (`triggerEvent` 1) is sent while the gateway's block entity is there.
//!
//! The cooldown (`teleportCooldown`, 40 ticks) is transient, as in vanilla: the level keeps it
//! by position ([`crate::world::WorldContext::gateway_cooldowns`], M12 Q2). It starts with the
//! beam, with an entity entering the gateway ([`trigger_cooldown`]) and again when the beam's
//! block event is run (`triggerEvent` sets it to 40 on the server too), and counts down by one
//! per tick. It is never saved: a freshly loaded gateway (a new level, or a chunk unload and
//! reload) has none, whatever its saved age sits inside ([`cooldown_at`] only describes the
//! live ticking sequence after a beam).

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

/// The cooldown a gateway ticking since its last beam has at the end of the tick that brought
/// it to `age`: the 40 ticks after a beam at a positive multiple of [`ATTENTION_INTERVAL`].
/// A freshly loaded gateway does not have this (see the module documentation); the live
/// ticker stores its cooldown by position instead.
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

/// The gateway's cooldown at `pos`: the level's live value stored at this `age` (a gateway
/// placed again starts over). With no live entry the gateway was just loaded (or placed):
/// vanilla restores no cooldown from the save, so it is 0 whatever the age.
fn cooldown(world: &dyn BlockWorld, pos: BlockPos, age: i64) -> i64 {
    match world.context_ref().gateway_cooldowns.get(&pos) {
        Some(&(left, stored)) if stored == age => left,
        _ => 0,
    }
}

/// Stores the live cooldown of the gateway at `pos` of age `age`.
fn store_cooldown(world: &mut dyn BlockWorld, pos: BlockPos, left: i64, age: i64) {
    world.context().gateway_cooldowns.insert(pos, (left, age));
}

/// `isCoolingDown` of the gateway at `pos`.
pub fn is_cooling_down(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    cooldown(world, pos, age(world, pos)) > 0
}

/// `TheEndGatewayBlockEntity.triggerCooldown`: the cooldown restarts at 40, the beam's block
/// event (1, 0) is queued and the gateway calls `setChanged`.
pub fn trigger_cooldown(world: &mut dyn BlockWorld, pos: BlockPos) {
    let age = age(world.as_dyn(), pos);
    store_cooldown(world, pos, COOLDOWN_TIME, age);
    let state = world.state(pos);
    block_event(world, pos, state, EVENT_COOLDOWN, 0);
    set_changed(world, pos, age);
}

/// The ticker of end gateways (`portalTick`, see the module documentation).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if !has_gateway(world.as_dyn(), pos) {
        world.context().gateway_cooldowns.remove(&pos);
        return;
    }
    let old = age(world.as_dyn(), pos);
    let spawning = is_spawning(old);
    let mut left = cooldown(world.as_dyn(), pos, old);
    let cooling_down = left > 0;
    let age = old.wrapping_add(1);
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(AGE, age);
    }
    if cooling_down {
        left -= 1;
        store_cooldown(world, pos, left, age);
    } else if age % ATTENTION_INTERVAL == 0 {
        trigger_cooldown(world, pos);
        left = COOLDOWN_TIME;
    } else {
        store_cooldown(world, pos, left, age);
    }
    if spawning != is_spawning(age) || cooling_down != (left > 0) {
        set_changed(world, pos, age);
    }
}

/// `triggerEvent`: the beam (event 1) restarts the cooldown while the gateway's block entity
/// is there and is sent; any other event is not.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (state, b1);
    if b0 == EVENT_COOLDOWN && has_gateway(world.as_dyn(), pos) {
        let age = age(world.as_dyn(), pos);
        store_cooldown(world, pos, COOLDOWN_TIME, age);
        return true;
    }
    false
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

    /// Official 26.3 and 26.4 `TheEndGatewayBlockEntity`: `loadAdditional` restores the
    /// age and the exit but no cooldown (`teleportCooldown` is transient, never saved), so
    /// a freshly loaded gateway whose saved age sits inside a beam's 40 ticks is not
    /// cooling down, and its ticker starts counting it from there without a beam until
    /// the next multiple of 2400.
    #[test]
    fn a_freshly_loaded_gateway_is_not_cooling_down() {
        let mut world = MemoryWorld::new();
        gateway_with_age(&mut world, 2401);
        assert!(!is_cooling_down(&world, POS), "no cooldown survives a load");
        assert_eq!(
            cooldown_at(2401),
            39,
            "the live-tick derivation the load discards"
        );
        world.step(39);
        assert_eq!(saved_age(&world), Some(2440));
        assert!(!is_cooling_down(&world, POS));
        assert!(
            take_beams(&mut world).is_empty(),
            "no beam at 2440 on a fresh load"
        );
        world.step(2359);
        assert!(take_beams(&mut world).is_empty());
        world.step(2);
        assert_eq!(take_beams(&mut world), [(1, 0)]);
        assert!(is_cooling_down(&world, POS), "the beam at 4800 restarts it");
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
