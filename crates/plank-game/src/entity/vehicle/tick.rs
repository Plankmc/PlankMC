//! The vehicle tick and damage (M11d SK-V): the shared prologue of a boat's and a
//! minecart's tick (the hurt wobble and the damage decay), the damage rules of
//! `VehicleEntity.hurtServer` and the destroy drop, and the hook surface BT and MC fill in.
//!
//! The family physics (boats floating and steering, minecarts on rails) is BT's and MC's:
//! their tick hook is a no-op here. Passengers are ticked by the entity phase after the
//! vehicle (`mount::tick_passengers`), not here.
//!
//! The synched hurt values (`DATA_ID_HURT`, `DATA_ID_HURTDIR`, `DATA_ID_DAMAGE`) live on the
//! [`Vehicle`] record; the tracker derives them from it ([`Vehicle::synched_values`]).

use plank_items::ops::NbtOps;
use plank_items::{ItemId, ItemStack};

use super::record::{MinecartKind, Vehicle, VehicleKind};
use crate::entity::players::PlayerPort;
use crate::entity::{Entity, EntityKind, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// The damage above which a vehicle is destroyed (`VehicleEntity.hurtServer`): 40.
pub const DESTROY_DAMAGE: f32 = 40.0;
/// The hurt wobble time a hit sets (`hurtServer`): 10 ticks.
pub const HURT_TIME: i32 = 10;
/// The damage multiplier of a hit (`damage × 10`).
pub const DAMAGE_SCALE: f32 = 10.0;

/// The context a vehicle kind's hooks receive; BT and MC fill the hooks in.
pub struct VehicleCtx<'a> {
    /// The level.
    pub world: &'a mut dyn BlockWorld,
    /// The players, for a rider's input and a player's dismount.
    pub players: &'a mut dyn PlayerPort,
    /// The vehicle's entity id.
    pub id: i32,
}

impl VehicleCtx<'_> {
    /// The vehicle's kind, `None` when the record left the store.
    pub fn kind(&self) -> Option<VehicleKind> {
        match &self.world.context_ref().entities.get(self.id)?.kind {
            EntityKind::Vehicle(vehicle) => Some(vehicle.kind),
            _ => None,
        }
    }
}

/// The kind's tick hook: a boat's float and steering (BT), a minecart's rail movement (MC).
pub fn tick_kind(cx: &mut VehicleCtx<'_>) {
    match cx.kind() {
        Some(VehicleKind::Boat { .. }) => super::boat::tick(cx),
        Some(VehicleKind::Minecart(_)) => super::minecart::tick_kind(cx),
        None => {}
    }
}

/// The kind's hook when its record is destroyed: chest boats and chest and hopper carts
/// scatter their contents (`AbstractChestBoat.remove`, `AbstractMinecartContainer.remove`:
/// every reason that destroys, whatever `entity_drops` says). An unload or a change of
/// level never comes here. [`remove_entity`] is the one caller, so it happens once. A stack
/// Plank cannot decode is not scattered: a hit is refused for such a vehicle
/// (`holds_locked_stack`), and what still discards it (`/kill`, the void) loses it.
pub fn remove_kind(world: &mut dyn BlockWorld, id: i32) {
    match vehicle(world, id).map(|v| v.kind) {
        // The contents first, then the lead, as `AbstractChestBoat.remove` goes on to
        // `AbstractBoat.remove`.
        Some(VehicleKind::Boat { .. }) => {
            super::boat::on_remove(world, id);
            crate::entity::mob::leash::destroyed_boat(world, id);
        }
        Some(VehicleKind::Minecart(MinecartKind::Chest | MinecartKind::Hopper)) => {
            super::hopper_minecart::drop_contents(world, id);
        }
        _ => {}
    }
}

/// One vehicle tick (`AbstractBoat.tick` / `AbstractMinecart.tick` prologue, then the kind's
/// hook): the leash tick of `Entity.baseTick`, the hurt wobble decays, the damage decays by
/// one, then the family tick.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    // M11d LD: `Leashable.tickLeash`, the same path a mob runs (a vehicle has no AI to steer
    // or goal flag to drop).
    // M11d LD: `Leashable.tickLeash`, the same path a mob runs (a vehicle has no AI to steer
    // or goal flag to drop).
    super::super::mob::leash::tick(world, players, id, None);
    {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
            return;
        };
        if vehicle.hurt_time > 0 {
            vehicle.hurt_time -= 1;
        }
        if vehicle.damage > 0.0 {
            vehicle.damage -= 1.0;
        }
    }
    tick_kind(&mut VehicleCtx { world, players, id });
}

/// The part of an accepted hit that the vehicle's own record takes: the wobble turns over,
/// its timer restarts, the damage grows, and the tracker is told. Returns the damage now
/// stored, or `None` when `id` holds no vehicle.
fn shake_vehicle(world: &mut dyn BlockWorld, id: i32, amount: f32) -> Option<f32> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
        return None;
    };
    vehicle.hurt_time = HURT_TIME;
    vehicle.hurt_dir = -vehicle.hurt_dir;
    vehicle.damage += amount * DAMAGE_SCALE;
    let damage = vehicle.damage;
    // `markHurt`: the tracker sends the changed motion; the synched values changed too.
    entity.base.needs_sync = true;
    entity.base.sync_velocity = true;
    Some(damage)
}

/// `gameEvent(ENTITY_DAMAGE, source.getEntity())` of a hit: at the vehicle, with the causing
/// entity (if any) as the event's source.
fn post_damage_event(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    use crate::world::game_event::{GameEvent, GameEventContext};
    let Some(pos) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let context = source
        .causing
        .map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(GameEvent::ENTITY_DAMAGE, pos, &context);
}

/// `VehicleEntity.hurtServer` on the stored vehicle `id`: `source` deals `amount`, and
/// `creative` is the attacker's instabuild flag. The hurt wobble flips, the timer resets,
/// the damage grows by ten times the amount, `entity_damage` posts at the vehicle with
/// the causing entity; a creative attacker discards the vehicle and
/// more than 40 damage destroys it (dropping its item). Returns whether the hit was
/// accepted: a record still in the store but already removed answers true with no change
/// (vanilla's `isRemoved` branch), an id no longer in the store answers false.
pub fn hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
    creative: bool,
) -> bool {
    // `MinecartTNT.hurtServer` runs its own part before the shared hurt.
    super::tnt_minecart::on_hurt(world, id, source);
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    if !entity.base.is_alive() {
        return true;
    }
    // Breaking it would destroy a locked stack, so it takes no hit.
    if invulnerable_to(entity, source, creative) || holds_locked_stack(world.as_dyn(), id) {
        return false;
    }
    let Some(damage) = shake_vehicle(world, id, amount) else {
        return true;
    };
    // The event goes out before anything is removed or destroyed.
    post_damage_event(world, id, source);
    // `VehicleEntity.hurtServer`: the destroy branch also runs for a source the kind says
    // destroys it (a TNT cart hit by fire or an explosion), even under 40 damage.
    let source_destroys = should_source_destroy(world.as_dyn(), id, source);
    if (creative || damage <= DESTROY_DAMAGE) && !source_destroys {
        if creative {
            remove_entity(world, id, RemovalReason::Discarded);
        }
    } else {
        destroy_with_source(world, id, source);
    }
    true
}

/// `VehicleEntity.shouldSourceDestroy`: false for every vehicle but the TNT cart, which is
/// destroyed by a fire, explosion or flaming projectile source.
fn should_source_destroy(world: &dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    matches!(vehicle_kind(world, id), Some(MinecartKind::Tnt))
        && super::tnt_minecart::ignites(world, source)
}

/// `VehicleEntity.destroy(level, source)`: the TNT cart's override lights a fuse instead of
/// dropping its item; every other vehicle drops.
fn destroy_with_source(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    if matches!(vehicle_kind(world.as_dyn(), id), Some(MinecartKind::Tnt)) {
        super::tnt_minecart::destroy(world, id, source);
    } else {
        destroy(world, id);
    }
}

/// The kind of a stored minecart.
fn vehicle_kind(world: &dyn BlockWorld, id: i32) -> Option<MinecartKind> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => match vehicle.kind {
            VehicleKind::Minecart(kind) => Some(kind),
            VehicleKind::Boat { .. } => None,
        },
        _ => None,
    }
}

/// `Entity.isInvulnerableToBase` for a vehicle: a removed one, an `Invulnerable` one unless
/// the source bypasses it or a creative player deals it. (The fire and fall immunity rules
/// need the damage-type tags and the entity type tags; SK-V has no fire or fall damage.)
fn invulnerable_to(entity: &Entity, source: &DamageSource, creative: bool) -> bool {
    !entity.base.is_alive()
        || (entity.base.invulnerable
            && !source.is_tagged("minecraft:bypasses_invulnerability")
            && !creative)
}

/// Whether the vehicle `id` carries a stack Plank cannot decode.
fn holds_locked_stack(world: &dyn BlockWorld, id: i32) -> bool {
    match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Vehicle(vehicle)) => vehicle.container().is_some_and(|container| {
            container
                .slots(27)
                .iter()
                .any(plank_items::ItemSlot::is_locked)
        }),
        _ => false,
    }
}

/// `VehicleEntity.destroy(level, source)`: kills the vehicle and drops its item (with its
/// custom name) at its position when the entity-drops rule is on.
pub fn destroy(world: &mut dyn BlockWorld, id: i32) {
    if holds_locked_stack(world.as_dyn(), id) {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        return;
    };
    let pos = [entity.base.pos.x, entity.base.pos.y, entity.base.pos.z];
    let item_name = vehicle.kind.drop_item();
    let custom_name = entity.base.custom_name.clone();
    // `Entity.kill`: removed, then `entity_die` at the vehicle, before its item drops.
    crate::entity::static_entity::kill_entity(world, id, None);
    if !world.context_ref().rules.entity_drops {
        return;
    }
    let Some(item) = ItemId::from_name(&item_name) else {
        return;
    };
    let mut stack = ItemStack::of(item, 1);
    if let Some(name) = custom_name
        && let Ok(value) = plank_items::components::ComponentValue::decode(
            plank_items::ComponentType::CUSTOM_NAME,
            &NbtOps,
            &name,
        )
    {
        stack.set(plank_items::ComponentType::CUSTOM_NAME, value);
    }
    crate::entity::mob::death::spawn_at_location(world, pos, stack);
}

/// Whether the on-fire shared flag (bit 0 of data 0) is set, as `Entity.baseTick` left it.
pub fn shows_fire(base: &crate::entity::EntityBase) -> bool {
    crate::entity::data::index(base.type_id, "DATA_SHARED_FLAGS_ID")
        .and_then(|index| base.data.get(index))
        .is_some_and(
            |value| matches!(value, crate::entity::data::DataValue::Byte(flags) if flags & 1 != 0),
        )
}

/// The vehicle's stored record, for the hooks.
pub fn vehicle(world: &dyn BlockWorld, id: i32) -> Option<&Vehicle> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(vehicle),
        _ => None,
    }
}

#[cfg(test)]
#[path = "removal_tests.rs"]
mod removal_tests;
