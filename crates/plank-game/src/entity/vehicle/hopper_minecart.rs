//! Hopper minecart (M11d MH): it pulls items from the container above (or from item entities
//! in its suction box) and from loose item entities beside its body into its own five slots
//! every tick while enabled, and it scatters its contents when destroyed.
//!
//! The suction box is vanilla's `Hopper.SUCK_AABB` (`Block.column(16, 11, 32)`) moved to the
//! cart: x/z half a block around it, y from 0.6875 above its feet to two blocks up. A block
//! container directly above it is drained one item per pull; otherwise item entities in the
//! box are absorbed. After that (an empty container above included) item entities in the
//! cart's own box widened by 0.25 sideways are taken too (`MinecartHopper.suckInItems`).
//! A powered activator rail disables it (`activateMinecart` inverts the state), saved as
//! `Enabled`.

use plank_items::{ItemSlot, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::container::block_entity::ContainerContents;
use crate::container::insert::{self, receiver_at, slot as slot_at, take};
use crate::entity::{EntityKind, RemovalReason, remove_entity};
use crate::menu::Storage;
use crate::world::{BlockWorld, Direction};

/// The suction box's bottom above the cart's feet (`11/16`).
pub const SUCK_BOTTOM: f64 = 0.6875;
/// The suction box's top above the cart's feet.
pub const SUCK_TOP: f64 = 2.0;

/// The cart's hopper data.
fn data(world: &dyn BlockWorld, id: i32) -> Option<&crate::entity::vehicle::MinecartData> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.minecart(),
        _ => None,
    }
}

fn data_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<&mut crate::entity::vehicle::MinecartData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => match &mut vehicle.data {
            crate::entity::vehicle::VehicleData::Minecart(data) => Some(data),
            crate::entity::vehicle::VehicleData::Boat(_) => None,
        },
        _ => None,
    }
}

/// `isEnabled`.
pub fn enabled(world: &dyn BlockWorld, id: i32) -> bool {
    data(world, id).is_some_and(|data| data.enabled)
}

/// `setEnabled`.
pub fn set_enabled(world: &mut dyn BlockWorld, id: i32, enabled: bool) {
    if let Some(data) = data_mut(world, id) {
        data.enabled = enabled;
    }
}

/// `MinecartHopper.activateMinecart`: a powered activator disables the hopper.
pub fn activate(world: &mut dyn BlockWorld, id: i32, powered: bool) {
    set_enabled(world, id, !powered);
}

/// `MinecartHopper.tick` after the cart tick: pull one item while enabled.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    if enabled(world, id) {
        let _ = suck_in_items(world, id);
    }
}

/// The box item entities are pulled from: `getSuckAabb()` moved to the cart.
pub fn suck_box(world: &dyn BlockWorld, id: i32) -> Option<[f64; 6]> {
    let pos = world.context_ref().entities.get(id)?.base.pos;
    Some([
        pos.x - 0.5,
        pos.y + SUCK_BOTTOM,
        pos.z - 0.5,
        pos.x + 0.5,
        pos.y + SUCK_TOP,
        pos.z + 0.5,
    ])
}

/// The cart's own box widened sideways: `getBoundingBox().inflate(0.25, 0.0, 0.25)`.
pub fn body_box(world: &dyn BlockWorld, id: i32) -> Option<[f64; 6]> {
    let b = world.context_ref().entities.get(id)?.base.bounding_box();
    Some([
        b[0] - 0.25,
        b[1],
        b[2] - 0.25,
        b[3] + 0.25,
        b[4],
        b[5] + 0.25,
    ])
}

/// The living item entities whose box meets `area`.
fn item_entities(world: &dyn BlockWorld, area: &[f64; 6]) -> Vec<i32> {
    world.context_ref().entities.entities_in(area, |e| {
        matches!(e.kind, EntityKind::Item(_)) && e.base.is_alive()
    })
}

/// `HopperBlockEntity.suckInItems(level, hopper)`: one item from the container above, or,
/// without one, from the item entities in the suction box.
fn suck_from_above_or_box(world: &mut dyn BlockWorld, id: i32) -> bool {
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |e| e.base.pos);
    let above = BlockPos::new(
        crate::entity::vehicle::rail::floor(pos.x),
        crate::entity::vehicle::rail::floor(pos.y + 1.5),
        crate::entity::vehicle::rail::floor(pos.z),
    );
    if let Some(receiver) = receiver_at(world, above) {
        let state = match receiver {
            insert::Receiver::Single { pos, .. } => Some(world.state(pos)),
            insert::Receiver::Double { first, .. } => Some(world.state(first)),
            // A container entity has no faces: every slot is exposed.
            insert::Receiver::Entity { .. } => None,
        };
        for index in insert::exposed_slots(world.as_dyn(), receiver, Direction::Down) {
            let Some(stack) = slot_at(world.as_dyn(), receiver, index).stack().cloned() else {
                continue;
            };
            if state.is_some_and(|state| {
                !crate::container::faces::can_take_through_face(
                    state,
                    index,
                    &stack,
                    Direction::Down,
                )
            }) {
                continue;
            }
            let one = stack.copy_with_count(1);
            if add_to_cart(world, id, one).is_empty() {
                take(world, receiver, index, 1);
                return true;
            }
        }
        // An empty (or full) container above does not stop the cart's own search below.
        return false;
    }
    let Some(box_) = suck_box(world, id) else {
        return false;
    };
    for item in item_entities(world.as_dyn(), &box_) {
        if add_item_entity(world, id, item) {
            return true;
        }
    }
    false
}

/// `MinecartHopper.suckInItems`: the hopper pull, then item entities in the cart's widened box
/// (beside its wheels, below the suction box too).
pub fn suck_in_items(world: &mut dyn BlockWorld, id: i32) -> bool {
    if suck_from_above_or_box(world, id) {
        return true;
    }
    let Some(body) = body_box(world.as_dyn(), id) else {
        return false;
    };
    for item in item_entities(world.as_dyn(), &body) {
        if add_item_entity(world, id, item) {
            return true;
        }
    }
    false
}

/// `HopperBlockEntity.addItem(hopper, itemEntity)`: insert the entity's stack; a fully
/// inserted one is emptied and discarded, and only that counts as taken (`true`): a partly
/// inserted stack keeps its rest and the caller goes on scanning.
fn add_item_entity(world: &mut dyn BlockWorld, cart: i32, item: i32) -> bool {
    let Some(stack) = world
        .context_ref()
        .entities
        .get(item)
        .and_then(|e| match &e.kind {
            EntityKind::Item(item) => Some(item.stack().clone()),
            _ => None,
        })
    else {
        return false;
    };
    if stack.is_empty() {
        return false;
    }
    let left = add_to_cart(world, cart, stack);
    let taken = left.is_empty();
    if taken {
        remove_entity(world, item, RemovalReason::Discarded);
    } else if let Some(entity) = world.context().entities.get_mut(item)
        && let EntityKind::Item(item) = &mut entity.kind
    {
        item.set_stack(left);
    }
    taken
}

/// `addItem(container, stack)` into the cart's container: merge into matching slots, then
/// the empty ones. Returns what did not fit.
pub fn add_to_cart(world: &mut dyn BlockWorld, id: i32, mut stack: ItemStack) -> ItemStack {
    crate::loot::container::unpack_vehicle(world, id, None);
    let Some((size, mut contents)) = cart_contents(world, id) else {
        return stack;
    };
    // Merge into existing stacks.
    for index in 0..size {
        if stack.is_empty() {
            break;
        }
        if let ItemSlot::Stack(existing) = contents.get(index).clone()
            && existing.is_same_item_same_components(&stack)
        {
            let room = existing.max_stack_size() - existing.count();
            let moved = room.min(stack.count());
            if moved > 0 {
                let mut grown = existing;
                grown.grow(moved);
                contents.set(index, ItemSlot::Stack(grown));
                stack.shrink(moved);
            }
        }
    }
    // Then empty slots.
    for index in 0..size {
        if stack.is_empty() {
            break;
        }
        if contents.get(index).is_empty() {
            let moved = stack.count().min(stack.max_stack_size());
            let part = stack.split(moved);
            contents.set(index, ItemSlot::Stack(part));
        }
    }
    write_cart_contents(world, id, &contents);
    stack
}

/// The cart's container decoded into slots, with its size.
fn cart_contents(world: &dyn BlockWorld, id: i32) -> Option<(usize, ContainerContents)> {
    super::minecart_container::contents(world, id)
}

/// Writes the slots back into the cart's saved container.
fn write_cart_contents(world: &mut dyn BlockWorld, id: i32, contents: &ContainerContents) {
    super::minecart_container::store_contents(world, id, contents);
}

/// `AbstractMinecartContainer.dropContents`: every saved slot scattered at the cart's
/// position (a pending loot table is rolled first, with no player).
pub fn drop_contents(world: &mut dyn BlockWorld, id: i32) {
    if !world.context_ref().rules.entity_drops {
        return;
    }
    crate::loot::container::unpack_vehicle(world, id, None);
    let Some((_, contents)) = cart_contents(world, id) else {
        return;
    };
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |e| e.base.pos);
    let block_pos = BlockPos::new(
        crate::entity::vehicle::rail::floor(pos.x),
        crate::entity::vehicle::rail::floor(pos.y),
        crate::entity::vehicle::rail::floor(pos.z),
    );
    let stacks: Vec<ItemStack> = contents
        .slots()
        .iter()
        .filter_map(|slot| slot.stack().cloned())
        .collect();
    for stack in stacks {
        let mut events = Vec::new();
        crate::loot::drops::scatter(&mut world.context().random, &mut events, block_pos, stack);
        for event in events {
            world.context().events.push(event);
        }
    }
}

#[cfg(test)]
mod tests;
