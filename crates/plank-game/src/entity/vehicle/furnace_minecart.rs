//! Furnace minecart (M11d MH): its fuel, the push it gains from a player feeding it, and its
//! overrides of the shared minecart movement.
//!
//! The fuel and push are the saved keys `Fuel` (a short), `PushX` and `PushZ` (doubles), kept
//! in the vehicle's stored compound like vanilla writes them. A coal-like item adds 3600
//! ticks up to 32000 and sets the push away from the player; the push decays the motion with
//! 0.8 (0.98 without it) and aligns itself with the motion each tick; and the cart's speed cap
//! is half the shared one (three quarters in water).

use plank_items::ItemId;
use plank_nbt::Tag;
use plank_types::Vec3;

use crate::entity::EntityKind;
use crate::entity::data::{DataValue, index};
use crate::world::BlockWorld;

/// `FUEL_TICKS_PER_ITEM`: one coal-like item burns this long.
pub const FUEL_TICKS_PER_ITEM: i32 = 3600;
/// `MAX_FUEL_TICKS`: the fuel tank's cap.
pub const MAX_FUEL_TICKS: i32 = 32_000;

/// The cart's stored compound.
fn raw(world: &dyn BlockWorld, id: i32) -> Option<&plank_nbt::Compound> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&vehicle.raw),
        _ => None,
    }
}

/// The cart's stored compound, mutably.
fn raw_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut plank_nbt::Compound> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&mut vehicle.raw),
        _ => None,
    }
}

/// `Fuel`: the remaining burn ticks.
pub fn fuel(world: &dyn BlockWorld, id: i32) -> i32 {
    raw(world, id)
        .and_then(|raw| raw.short("Fuel"))
        .map_or(0, i32::from)
}

fn set_fuel(world: &mut dyn BlockWorld, id: i32, fuel: i32) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("Fuel", Tag::Short(i16::try_from(fuel).unwrap_or(i16::MAX)));
    }
}

/// `push`: the saved push direction (`PushX`, `PushZ`).
pub fn push(world: &dyn BlockWorld, id: i32) -> Vec3 {
    let Some(raw) = raw(world, id) else {
        return Vec3::ZERO;
    };
    Vec3::new(
        raw.double("PushX").unwrap_or(0.0),
        0.0,
        raw.double("PushZ").unwrap_or(0.0),
    )
}

fn set_push(world: &mut dyn BlockWorld, id: i32, push: Vec3) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("PushX", Tag::Double(push.x));
        raw.insert("PushZ", Tag::Double(push.z));
    }
}

/// `hasFuel`: a positive fuel count (the synched `DATA_ID_FUEL`).
pub fn has_fuel(world: &dyn BlockWorld, id: i32) -> bool {
    fuel(world, id) > 0
}

/// The furnace's post-movement tick (`MinecartFurnace.tick` after `super.tick`): the fuel
/// burns down, and an empty tank clears the push.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let mut fuel = fuel(world, id);
    if fuel > 0 {
        fuel -= 1;
    }
    if fuel <= 0 {
        set_push(world, id, Vec3::ZERO);
    }
    set_fuel(world, id, fuel);
    set_has_fuel(world, id, fuel > 0);
}

/// `setHasFuel`: the synched `DATA_ID_FUEL` the client draws the smoke and the lit furnace
/// from.
fn set_has_fuel(world: &mut dyn BlockWorld, id: i32, has_fuel: bool) {
    if let Some(entity) = world.context().entities.get_mut(id)
        && let Some(slot) = index(entity.base.type_id, "DATA_ID_FUEL")
    {
        let type_id = entity.base.type_id;
        entity
            .base
            .data
            .set_typed(type_id, slot, DataValue::Boolean(has_fuel));
    }
}

/// `getMaxSpeed`'s factor over the shared cap: 0.75 in water, 0.5 otherwise.
pub const fn max_speed_factor(in_water: bool) -> f64 {
    if in_water { 0.75 } else { 0.5 }
}

/// `MinecartFurnace.applyNaturalSlowdown`'s own part: the push-driven drag and the push's
/// alignment with the motion.
pub fn apply_natural_slowdown(world: &mut dyn BlockWorld, id: i32, movement: Vec3) -> Vec3 {
    let mut push = push(world, id);
    if length_sqr(push) > 1.0e-7 {
        push = calculate_new_push_along(push, movement);
        set_push(world, id, push);
        let mut out = Vec3::new(movement.x * 0.8, movement.y * 0.0, movement.z * 0.8);
        out = add(out, push);
        if super::minecart::in_water(world, id) {
            out = Vec3::new(out.x * 0.1, out.y * 0.1, out.z * 0.1);
        }
        out
    } else {
        Vec3::new(movement.x * 0.98, movement.y * 0.0, movement.z * 0.98)
    }
}

/// `calculateNewPushAlong`: keep the push's length but align it with the motion once both are
/// long enough.
fn calculate_new_push_along(push: Vec3, movement: Vec3) -> Vec3 {
    if horizontal_distance_sqr(push) > 1.0e-4 && horizontal_distance_sqr(movement) > 0.001 {
        let projected = scale(movement, dot(push, movement) / length_sqr(movement));
        scale(normalize(projected), length(push))
    } else {
        push
    }
}

/// `MinecartFurnace.addFuel`: a furnace-fuel item adds 3600 ticks when the tank has room,
/// pushing the cart away from the interacting player. Whether the stack is to be consumed.
pub fn add_fuel(world: &mut dyn BlockWorld, id: i32, interacting_pos: Vec3, item: ItemId) -> bool {
    if !item_tagged(item, "minecraft:furnace_minecart_fuel") {
        return false;
    }
    let current = fuel(world, id);
    if current + FUEL_TICKS_PER_ITEM > MAX_FUEL_TICKS {
        return false;
    }
    set_fuel(world, id, current + FUEL_TICKS_PER_ITEM);
    if fuel(world, id) > 0 {
        let pos = world
            .context_ref()
            .entities
            .get(id)
            .map_or(Vec3::ZERO, |e| e.base.pos);
        set_push(
            world,
            id,
            Vec3::new(pos.x - interacting_pos.x, 0.0, pos.z - interacting_pos.z),
        );
    }
    true
}

/// Whether `item` is in the item tag `tag`.
fn item_tagged(item: ItemId, tag: &'static str) -> bool {
    plank_data::tags::static_tag("minecraft:item", tag)
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn scale(v: Vec3, factor: f64) -> Vec3 {
    Vec3::new(v.x * factor, v.y * factor, v.z * factor)
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn length_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

fn length(v: Vec3) -> f64 {
    length_sqr(v).sqrt()
}

fn horizontal_distance_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.z * v.z
}

/// `Vec3.normalize`: the unit vector, or zero when shorter than 1e-4.
fn normalize(v: Vec3) -> Vec3 {
    let length = length(v);
    if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        scale(v, 1.0 / length)
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::vehicle::minecart;
    use crate::entity::vehicle::record::MinecartKind;
    use crate::world::memory::MemoryWorld;

    fn coal() -> ItemId {
        ItemId::from_name("minecraft:coal").expect("coal")
    }

    fn cart(world: &mut MemoryWorld, pos: Vec3) -> i32 {
        minecart::spawn(world, MinecartKind::Furnace, pos, Vec3::ZERO).expect("a furnace cart")
    }

    /// A player's coal fills the tank and pushes the cart away (west of a cart at x=4.5, the
    /// push is east); the tank caps at 32000 and the push clears when it empties.
    #[test]
    fn fuel_and_push_round_trip() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, Vec3::new(4.5, 64.0, 0.5));
        assert_eq!(fuel(&world, id), 0);
        assert!(add_fuel(&mut world, id, Vec3::new(2.5, 64.0, 0.5), coal()));
        assert_eq!(fuel(&world, id), FUEL_TICKS_PER_ITEM);
        assert_eq!(push(&world, id), Vec3::new(2.0, 0.0, 0.0));
        // Eight items are 28800; a ninth would pass the 32000 cap and is refused.
        for _ in 0..7 {
            assert!(add_fuel(&mut world, id, Vec3::new(2.5, 64.0, 0.5), coal()));
        }
        assert_eq!(fuel(&world, id), 8 * FUEL_TICKS_PER_ITEM);
        assert!(!add_fuel(&mut world, id, Vec3::new(2.5, 64.0, 0.5), coal()));
        // A non-fuel item is refused.
        let stick = ItemId::from_name("minecraft:stick").expect("stick");
        assert!(!add_fuel(&mut world, id, Vec3::new(2.5, 64.0, 0.5), stick));
        // Burning down to zero clears the push.
        let mut ticks = 8 * FUEL_TICKS_PER_ITEM;
        while ticks > 0 {
            tick(&mut world, id);
            ticks -= 1;
        }
        assert_eq!(fuel(&world, id), 0);
        assert_eq!(push(&world, id), Vec3::ZERO);
        assert!(!has_fuel(&world, id));
    }

    /// The push drags the motion with 0.8 and adds itself; the push aligns with the motion.
    #[test]
    fn push_drags_the_motion() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, Vec3::new(4.5, 64.0, 0.5));
        set_push(&mut world, id, Vec3::new(0.1, 0.0, 0.0));
        // This is the furnace's own part (the shared 0.96 is applied after it): 0.3 × 0.8 + 0.1.
        let slowed = apply_natural_slowdown(&mut world, id, Vec3::new(0.3, -0.0, 0.0));
        assert!((slowed.x - (0.3 * 0.8 + 0.1)).abs() < 1e-12, "{slowed:?}");
        // A moving cart aligns the push with its motion: a perpendicular push projects to
        // nothing.
        set_push(&mut world, id, Vec3::new(0.0, 0.0, 0.2));
        let _ = apply_natural_slowdown(&mut world, id, Vec3::new(0.4, -0.0, 0.0));
        assert_eq!(push(&world, id), Vec3::ZERO);
        // Without a push the motion decays by 0.98.
        set_push(&mut world, id, Vec3::ZERO);
        let slowed = apply_natural_slowdown(&mut world, id, Vec3::new(0.5, -0.0, 0.0));
        assert!((slowed.x - 0.5 * 0.98).abs() < 1e-12, "{slowed:?}");
    }

    /// A fuelled furnace cart moves on a rail; the speed cap is half the shared one.
    #[test]
    fn fuelled_cart_moves() {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
        let rail = plank_data::blocks::block("minecraft:rail")
            .and_then(|block| block.state_with(&[("shape", "east_west")]))
            .expect("rail");
        for x in 0..10 {
            world.put(plank_types::BlockPos::new(x, 63, 0), stone);
            world.put(plank_types::BlockPos::new(x, 64, 0), rail);
        }
        let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
        assert!(add_fuel(&mut world, id, Vec3::new(0.5, 64.0, 0.5), coal()));
        // No player west of it: the push is zero, so give it one along the rail.
        set_push(&mut world, id, Vec3::new(0.05, 0.0, 0.0));
        let start = world.context_ref().entities.get(id).unwrap().base.pos;
        world.step(10);
        let now = world.context_ref().entities.get(id).unwrap().base.pos;
        assert!(now.x > start.x, "{start:?} -> {now:?}");
        assert_eq!(fuel(&world, id), FUEL_TICKS_PER_ITEM - 10);
        assert!((max_speed_factor(false) - 0.5).abs() < f64::EPSILON);
        assert!((max_speed_factor(true) - 0.75).abs() < f64::EPSILON);
    }

    /// `MinecartFurnace.tick` synchs `DATA_ID_FUEL` = fuel left: the client's smoke and lit
    /// furnace.
    #[test]
    fn the_fuel_flag_is_synched_each_tick() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, Vec3::new(4.5, 64.0, 0.5));
        assert!(add_fuel(&mut world, id, Vec3::new(2.5, 64.0, 0.5), coal()));
        let flag = |world: &MemoryWorld| {
            let base = &world.context_ref().entities.get(id).unwrap().base;
            let slot = crate::entity::data::index(base.type_id, "DATA_ID_FUEL").unwrap();
            base.data.get(slot).cloned()
        };
        assert_eq!(flag(&world), None);
        tick(&mut world, id);
        assert_eq!(
            flag(&world),
            Some(crate::entity::data::DataValue::Boolean(true))
        );
        set_fuel(&mut world, id, 1);
        tick(&mut world, id);
        assert_eq!(flag(&world), None);
    }
}
