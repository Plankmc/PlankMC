//! Inserting items into a container block and taking them out (`HopperBlockEntity.addItem`
//! rules, M9 design D29, M9b design D25 and D29): the slots exposed on the face,
//! `canPlaceItemThroughFace`, merging, shulker boxes refusing shulker boxes, the receiving
//! hopper's cooldown; and the extraction side hoppers pull through. Droppers, crafters and
//! hoppers ([`crate::block_entity::hopper`]) use it.
//!
//! # Which blocks are containers
//!
//! [`receiver_at`] (and [`source_at`], the same lookup for extraction) is
//! `HopperBlockEntity.getContainerAt` for blocks: chests of every kind (a double chest
//! combined regardless of a block above it, as `ChestBlock.getContainer` with its blocked test
//! off), barrels, shulker boxes, dispensers, droppers, hoppers, crafters, furnaces, smokers,
//! blast furnaces and brewing stands, each only with its block entity, and the composter
//! (always: its block makes a container for its level, [`super::faces`]), and jukeboxes with
//! their block entity (one slot, see below), chiseled bookshelves (six slots, one
//! book each) and decorated pots (one slot). Ender chests hold no container.
//! Lecterns and shelves count as no container; container
//! entities (a chest or hopper minecart, M11d MH) are found when the position holds no block
//! container (`getContainerAt` searches the entities), but a chest boat is not modelled yet
//! (a known difference).
//!
//! # The insertion
//!
//! `addItem` tries the slots the face exposes, in order ([`super::faces::slots_for_face`];
//! every slot for a container without faces): a slot the container accepts the item in
//! (`canPlaceItem` with `canPlaceItemThroughFace`, [`super::faces::can_place_through_face`])
//! takes the whole stack when empty (`setItem`, limited to the stack's maximum), or merges
//! into the same item with the same components while that slot's stack is below the item's
//! maximum stack size (Paper's merge rule: vanilla also tries a stack at its maximum, which
//! takes nothing); a slot that took anything then counts one `setChanged`, its only one:
//! Paper's "Optimize Hoppers" change suppresses the block entity's own `setChanged` inside
//! that `setItem` (vanilla counts two for an empty slot). The crafter accepts an item in a
//! slot that is not disabled and not full, and, for a slot that holds something, only when no
//! later enabled slot is empty or holds a smaller stack of the same item
//! (`CrafterBlockEntity.canPlaceItem`).
//!
//! **The receiving hopper** (`tryMoveInItem`, D29). A hopper that was empty before an
//! insertion that moved anything gets the transfer cooldown (8, Spigot
//! `ticks-per.hopper-transfer`), one less when the sender is a hopper and the receiver
//! already ticked in this game tick relative to it (its last tick's game time is not before
//! the sender's), unless its cooldown is above 8 (a custom cooldown). Droppers and crafters
//! are no hopper: their insertion gives 8, and the receiver's own tick later in the same game
//! tick makes it 7 (spike S1). [`Sender`] tells the two apart.
//!
//! A furnace whose empty input slot is filled applies the slot-0 rule
//! (`block_entity::furnace`): the cooking total is recomputed for the new input and the timer
//! reset, its `setChanged` suppressed like the rest of that `setItem` (spike S1: a hopper's
//! ore arrives with the total already set). A merge into the input is no `setItem` and keeps
//! the timer.
//!
//! The composter takes one compostable item through its top below level 7: Paper splits the
//! stack to the container's maximum of one and hands the rest back; the item's `setChanged`
//! adds a layer with the item's chance ([`composter::add_layer`]), level event 1500 (data 1
//! when the level rose) and, at level 7, the 20-tick tick to level 8.
//!
//! A jukebox (`ContainerSingleItem`, one slot of one item) takes one `jukebox_playable` item
//! while it holds no disc ([`jukebox::can_place_item`]): Paper splits the stack to the
//! container's maximum of one and hands the rest back; the `setItem` is
//! [`jukebox::set_the_item_quietly`] (`has_record`, the song starts with its level event and
//! neighbour updates, its own `setChanged` suppressed), then the insertion's one `setChanged`.
//! A hopper below may pull the disc back out when the hopper has an empty slot
//! (`canTakeItem`, [`can_take`]); the pull empties the jukebox the same quiet way (a playing
//! song stops) before the container's `setChanged`.
//!
//! The containers' slots live in the block-entity store (D15): an insertion is a
//! [`block_entity::with_live`] (a double chest takes both halves and commits the first, then
//! the second), so the change is written through and the comparators hear each `setChanged`.
//!
//! # Hoppers' side of it (D25, D29)
//!
//! A hopper's push first asks [`is_full`] (`isFullContainer`: every slot the face exposes holds
//! a stack at its maximum; a face that exposes no slot is full) and, after a move, marks the
//! destination changed once more ([`set_changed`]: Paper's push calls `setChanged` on top of
//! the insertion's own, so comparators hear two updates per push).
//!
//! The extraction side: [`exposed_slots`] (`getSlots` for the face), [`slot`] (`getItem`),
//! [`can_take`] (`canTakeItem`, true for every block container, with
//! `canTakeItemThroughFace`), then, as Paper's `hopperPull` does, [`take`] after a move (the
//! slot shrinks with its own `setChanged` suppressed, then one `setChanged` of the whole
//! container, both halves of a double chest) or [`mark_changed`] after an item that did not
//! fit (the container holding the slot, a double chest's half, counts a `setChanged`: the
//! comparators hear a failed pull). A furnace exposes its input to no extraction face, so
//! its slot-0 rule never runs on a take.
//!
//! The composter is no block entity: its container is made from its level on each access
//! (`ComposterBlock.getContainer`). Below level 7 it is one empty slot that takes a
//! compostable item through the top; at level 7 it has no slot; at level 8 it is one bone
//! meal that only the bottom gives up. Taking the bone meal empties the composter (its
//! container's `setChanged`, level 0 with flags 3); marking it changed after a failed pull
//! rewrites the same state (Paper's version of that `setChanged` when the bone meal is still
//! there), which changes nothing.

use plank_items::{ItemSlot, ItemStack};
use plank_types::BlockPos;

use crate::block_entity::{self, LiveState, furnace, jukebox};
use crate::blocks::composter;
use crate::blocks::reactor::{Reactor, reactor};
use crate::container::block_entity::{ContainerContents, DoubleStorage};
use crate::container::{ChestCombine, ContainerKind, faces, resolve_chest};
use crate::interaction::place::block_of_item;
use crate::menu::Storage;
use crate::menu::slot::CONTAINER_MAX_STACK;
use crate::world::events::WorldEvent;
use crate::world::{BlockWorld, Direction};

/// The composter's insertion (W1's names, kept for callers): [`composter::add_layer`] and its
/// level event.
pub use crate::blocks::composter::{FILL_EVENT as COMPOSTER_FILL_EVENT, add_layer};

/// Who hands an item to a container (`tryMoveInItem`'s `from`): a receiving hopper's cooldown
/// depends on it (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    /// A dropper, a crafter, or anything else that is not a hopper.
    Other,
    /// A hopper whose last tick ran at this game time (its `tickedGameTime`).
    Hopper {
        /// The sender's `tickedGameTime`.
        ticked_game_time: i64,
    },
}

/// The rules of a single receiving container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverKind {
    /// Chests, barrels, dispensers, droppers, hoppers: every slot, no rule.
    Plain,
    /// A shulker box (`WorldlyContainer`): every slot on every face, no shulker box inside.
    ShulkerBox,
    /// A crafter: disabled slots and the balancing rule.
    Crafter,
    /// A furnace, smoker or blast furnace (`WorldlyContainer`, M9b D25): its faces, its slot
    /// rules and the slot-0 rule.
    Furnace,
    /// A brewing stand (`WorldlyContainer`): its faces and slot rules.
    BrewingStand,
    /// The composter (`WorldlyContainerHolder`): the container its level makes, no block
    /// entity.
    Composter,
    /// A jukebox (`ContainerSingleItem`): its disc, one playable item.
    Jukebox,
    /// A chiseled bookshelf: six slots, one `#bookshelf_books` item each.
    Bookshelf,
    /// A decorated pot (`ContainerSingleItem`): one slot, any item.
    DecoratedPot,
}

/// The container at a position, as `HopperBlockEntity.getContainerAt` finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receiver {
    /// One block entity's slots.
    Single {
        /// The block entity.
        pos: BlockPos,
        /// Its rules.
        kind: ReceiverKind,
    },
    /// A double chest (`CompoundContainer`): the `right` half's slots first.
    Double {
        /// The `right` half.
        first: BlockPos,
        /// The `left` half.
        second: BlockPos,
    },
    /// A container entity (M11d MH: a chest or hopper minecart, a chest boat): its id. Its
    /// slots live in the vehicle record, it has no faces and its `setChanged` is empty.
    Entity {
        /// The stored entity id.
        id: i32,
    },
}

impl Receiver {
    /// Whether the container is a crafter (crafters insert their results one by one into
    /// another crafter).
    pub const fn is_crafter(self) -> bool {
        matches!(
            self,
            Self::Single {
                kind: ReceiverKind::Crafter,
                ..
            }
        )
    }
}

/// The container block at `pos` (see the module documentation), with its live entries
/// decoded; `None` when `pos` holds none.
pub fn receiver_at(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<Receiver> {
    let state = world.state(pos);
    let single = |kind| Receiver::Single { pos, kind };
    let receiver = match ContainerKind::of_state(state) {
        Some(ContainerKind::EnderChest) => return None,
        Some(kind) if kind.is_chest() => match resolve_chest(world.as_dyn(), pos, state, true) {
            ChestCombine::None => return None,
            ChestCombine::Single(single) => Receiver::Single {
                pos: single,
                kind: ReceiverKind::Plain,
            },
            ChestCombine::Double { first, second } => Receiver::Double { first, second },
        },
        Some(ContainerKind::ShulkerBox) => single(ReceiverKind::ShulkerBox),
        Some(ContainerKind::Furnace | ContainerKind::Smoker | ContainerKind::BlastFurnace) => {
            single(ReceiverKind::Furnace)
        }
        Some(ContainerKind::BrewingStand) => single(ReceiverKind::BrewingStand),
        Some(_) => single(ReceiverKind::Plain),
        None => match reactor(state) {
            Reactor::Crafter => single(ReceiverKind::Crafter),
            Reactor::Jukebox => single(ReceiverKind::Jukebox),
            // The block's own container: no block entity to decode.
            Reactor::Composter => return Some(single(ReceiverKind::Composter)),
            Reactor::Analog(crate::blocks::reactor::AnalogKind::ChiseledBookshelf)
                if crate::blocks::bookshelf::has_bookshelf(world.as_dyn(), pos) =>
            {
                return Some(single(ReceiverKind::Bookshelf));
            }
            Reactor::Analog(crate::blocks::reactor::AnalogKind::DecoratedPot)
                if crate::blocks::decorated_pot::has_pot(world.as_dyn(), pos) =>
            {
                // Reading the pot's item unpacks a pending loot table first.
                crate::loot::container::unpack_block_entity(world, pos, None);
                return Some(single(ReceiverKind::DecoratedPot));
            }
            // No block container: a container entity at the position (M11d MH).
            _ => return container_entity_at(world, pos),
        },
    };
    let decoded = match receiver {
        Receiver::Single { pos, .. } => block_entity::ensure(world, pos).is_some(),
        Receiver::Double { first, second } => {
            block_entity::ensure(world, first).is_some()
                && block_entity::ensure(world, second).is_some()
        }
        // The cart has its container decoded from the record (a pending loot table is unpacked
        // first, with no player).
        Receiver::Entity { id } => {
            crate::loot::container::unpack_vehicle(world, id, None);
            crate::entity::vehicle::minecart_container::container_size(world.as_dyn(), id).is_some()
        }
    };
    decoded.then_some(receiver)
}

/// The container block at `pos` a hopper pulls from (`getSourceContainer`): the same lookup
/// as [`receiver_at`] (vanilla's `getContainerAt` serves both); extraction obeys
/// [`faces::slots_for_face`] and [`faces::can_take_through_face`].
pub fn source_at(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<Receiver> {
    receiver_at(world, pos)
}

/// The first container entity whose box touches the block at `pos` (`getContainerAt`'s
/// `getEntitiesOfClass(Container.class, new AABB(pos))`): a chest or hopper minecart, a chest
/// boat.
fn container_entity_at(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<Receiver> {
    let area = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let ids = world.context_ref().entities.entities_in(&area, |entity| {
        entity.base.is_alive() && matches!(entity.kind, crate::entity::EntityKind::Vehicle(_))
    });
    ids.into_iter()
        .find(|&id| {
            crate::entity::vehicle::minecart_container::container_size(world.as_dyn(), id).is_some()
        })
        .map(|id| Receiver::Entity { id })
}

/// Inserts `stack` into the container at `pos` through its `face`; returns what did not fit
/// (the whole stack when `pos` holds no container: [`receiver_at`] tells the two apart).
pub fn insert(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    face: Direction,
    stack: ItemStack,
) -> ItemStack {
    match receiver_at(world, pos) {
        Some(receiver) => insert_into(world, receiver, face, stack),
        None => stack,
    }
}

/// `HopperBlockEntity.addItem(from, container, stack, face)` into `receiver` from a sender that
/// is not a hopper (droppers, crafters); returns what did not fit. The live entries are
/// committed (write-through and comparator updates).
pub fn insert_into(
    world: &mut dyn BlockWorld,
    receiver: Receiver,
    face: Direction,
    stack: ItemStack,
) -> ItemStack {
    insert_from(world, Sender::Other, receiver, face, stack)
}

/// The receivers whose slots are not live-store contents (the composter's level
/// container, the jukebox, the bookshelf and the pot's saved keys): their insertion,
/// through any face. `None` for the live-store containers.
fn insert_special(
    world: &mut dyn BlockWorld,
    receiver: Receiver,
    face: Direction,
    stack: &ItemStack,
) -> Option<ItemStack> {
    match receiver {
        Receiver::Single {
            pos,
            kind: ReceiverKind::Composter,
        } => Some(compost(world, pos, face, stack.clone())),
        Receiver::Single {
            pos,
            kind: ReceiverKind::Jukebox,
        } => Some(insert_disc(world, pos, stack.clone())),
        Receiver::Single {
            pos,
            kind: ReceiverKind::Bookshelf,
        } => Some(crate::blocks::bookshelf::insert_book(
            world,
            pos,
            stack.clone(),
        )),
        Receiver::Single {
            pos,
            kind: ReceiverKind::DecoratedPot,
        } => Some(crate::blocks::decorated_pot::insert_item(
            world,
            pos,
            stack.clone(),
        )),
        _ => None,
    }
}

/// [`insert_into`] with the sender named: a receiving hopper that was empty gets its cooldown
/// from it (see the module documentation).
pub fn insert_from(
    world: &mut dyn BlockWorld,
    sender: Sender,
    receiver: Receiver,
    face: Direction,
    stack: ItemStack,
) -> ItemStack {
    let mut stack = stack;
    if let Some(rest) = insert_special(world, receiver, face, &stack) {
        return rest;
    }
    match receiver {
        Receiver::Single { pos, .. } => {
            let state = world.state(pos);
            let order = faces::slots_for_face(state, face);
            block_entity::with_live(world, pos, |_, live| {
                let kind = live.kind;
                match &mut live.state {
                    LiveState::Crafter(container, crafter) => {
                        let disabled = &crafter.disabled_slots;
                        let mut slots = Slots::One(&mut container.contents);
                        add_item(&mut slots, &mut stack, |slots, slot, _| {
                            crafter_accepts(slots, disabled, slot)
                        });
                    }
                    LiveState::Container(container) | LiveState::Brewing(container, _) => {
                        let mut slots = Slots::One(&mut container.contents);
                        add_item_through(&mut slots, &mut stack, order, |slots, slot, item| {
                            faces::can_place_through_face(state, slot, item, face, slots.current())
                        });
                    }
                    LiveState::Hopper(container, keys) => {
                        let was_empty = container.contents.is_empty();
                        let before = stack.count();
                        let mut slots = Slots::One(&mut container.contents);
                        add_item(&mut slots, &mut stack, |_, _, _| true);
                        if was_empty && stack.count() < before {
                            keys.receive(sender);
                        }
                    }
                    LiveState::Furnace(container, keys) => {
                        let input_was_empty =
                            container.contents.get(furnace::INPUT_SLOT).is_empty();
                        let mut slots = Slots::One(&mut container.contents);
                        add_item_through(&mut slots, &mut stack, order, |slots, slot, item| {
                            faces::can_place_through_face(state, slot, item, face, slots.current())
                        });
                        // The slot-0 rule of the `setItem` into the empty input, its
                        // `setChanged` suppressed (see the module documentation).
                        if input_was_empty
                            && let Some(input) = container.contents.get(furnace::INPUT_SLOT).stack()
                        {
                            keys.input_changed(furnace::recipe_type(kind), input);
                        }
                    }
                    LiveState::EnderChest(_)
                    | LiveState::MovingPiston(_)
                    | LiveState::Campfire(_)
                    | LiveState::Jukebox(_)
                    | LiveState::Lectern(_)
                    | LiveState::Bell(_)
                    | LiveState::Beehive(_)
                    | LiveState::CreakingHeart(_)
                    | LiveState::Sculk(_)
                    | LiveState::Brushable(_) => {}
                }
            });
        }
        Receiver::Double { first, second } => {
            if block_entity::ensure(world, first).is_none()
                || block_entity::ensure(world, second).is_none()
            {
                return stack;
            }
            let store = &mut world.context().block_entities;
            let (Some(mut a), Some(mut b)) = (store.take(first), store.take(second)) else {
                return stack;
            };
            if let (Some(first_half), Some(second_half)) = (a.contents_mut(), b.contents_mut()) {
                let mut slots = Slots::Two(DoubleStorage {
                    first: first_half,
                    second: second_half,
                });
                add_item(&mut slots, &mut stack, |_, _, _| true);
            }
            let store = &mut world.context().block_entities;
            store.put(first, a);
            store.put(second, b);
            block_entity::commit(world, first);
            block_entity::commit(world, second);
        }
        // A container entity: its saved slots are written back whole.
        Receiver::Entity { id } => {
            if let Some((_, mut contents)) =
                crate::entity::vehicle::minecart_container::contents(world.as_dyn(), id)
            {
                {
                    let mut slots = Slots::One(&mut contents);
                    add_item(&mut slots, &mut stack, |_, _, _| true);
                }
                crate::entity::vehicle::minecart_container::store_contents(world, id, &contents);
            }
        }
    }
    stack
}

/// `Block.byItem(item) instanceof ShulkerBoxBlock`.
pub fn is_shulker_box_item(stack: &ItemStack) -> bool {
    block_of_item(stack).and_then(ContainerKind::of_state) == Some(ContainerKind::ShulkerBox)
}

/// `addItem` into the composter at `pos` through `face` (see the module documentation):
/// returns what did not go in.
fn compost(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    face: Direction,
    stack: ItemStack,
) -> ItemStack {
    let state = world.state(pos);
    let exposed = faces::slots_for_face(state, face).unwrap_or(&[]);
    if stack.is_empty()
        || exposed.is_empty()
        || !faces::can_place_through_face(state, 0, &stack, face, &[])
    {
        return stack;
    }
    // Paper's `tryMoveInItem`: a stack over the container's maximum (1) is split, the rest
    // handed back; the `setItem` of the one item composts it at once (`InputContainer`).
    let mut rest = stack;
    let item = rest.split(1);
    let new_state = composter::add_layer(world, pos, state, &item);
    world.context().events.push(WorldEvent::LevelEvent {
        event: composter::FILL_EVENT,
        pos,
        data: i32::from(new_state != state),
        global: false,
        except: None,
    });
    rest
}

/// `addItem` into the jukebox at `pos` (see the module documentation): returns what did not
/// go in.
fn insert_disc(world: &mut dyn BlockWorld, pos: BlockPos, stack: ItemStack) -> ItemStack {
    if stack.is_empty() || !jukebox::can_place_item(world, pos, &stack) {
        return stack;
    }
    let mut rest = stack;
    let disc = rest.split(1);
    jukebox::set_the_item_quietly(world, pos, disc);
    mark(world, pos);
    rest
}

/// `isFullContainer(container, face)`: every slot `face` exposes ([`exposed_slots`]) holds a
/// stack at its maximum size (a locked slot counts as full); a face that exposes no slot is
/// full.
pub fn is_full(world: &dyn BlockWorld, receiver: Receiver, face: Direction) -> bool {
    // A bookshelf's container maximum is one book a slot.
    if matches!(
        receiver,
        Receiver::Single {
            kind: ReceiverKind::Bookshelf,
            ..
        }
    ) {
        return exposed_slots(world, receiver, face)
            .into_iter()
            .all(|index| !slot(world, receiver, index).is_empty());
    }
    exposed_slots(world, receiver, face)
        .into_iter()
        .all(|index| match slot(world, receiver, index) {
            ItemSlot::Empty => false,
            ItemSlot::Stack(stack) => stack.count() >= stack.max_stack_size(),
            ItemSlot::Locked(_) => true,
        })
}

/// `Container.setChanged` on `receiver`, committed: Paper's hopper push marks its destination
/// changed once more after the insertion's own (D29). A double chest marks its first half,
/// then its second. The composter's container composted its item in its `setItem` and is
/// empty again, so its `setChanged` does nothing.
pub fn set_changed(world: &mut dyn BlockWorld, receiver: Receiver) {
    match receiver {
        Receiver::Single {
            kind: ReceiverKind::Composter,
            ..
        }
        // `AbstractMinecartContainer.setChanged` is empty.
        | Receiver::Entity { .. } => {}
        Receiver::Single {
            pos,
            kind: ReceiverKind::Bookshelf,
        } => crate::blocks::bookshelf::set_changed(world, pos),
        Receiver::Single {
            pos,
            kind: ReceiverKind::DecoratedPot,
        } => crate::blocks::decorated_pot::set_changed(world, pos),
        Receiver::Single { pos, .. } => mark(world, pos),
        Receiver::Double { first, second } => {
            mark(world, first);
            mark(world, second);
        }
    }
}

/// One counted `setChanged` of the container block entity at `pos`, committed (a jukebox,
/// which has no slot contents, counts it in the store).
fn mark(world: &mut dyn BlockWorld, pos: BlockPos) {
    block_entity::with_live(world, pos, |world, live| {
        if let Some(contents) = live.contents_mut() {
            contents.set_changed();
        } else if matches!(live.state, LiveState::Jukebox(_)) {
            world.context().block_entities.set_changed(pos);
        }
    });
}

/// `getSlots(container, face)`: the slots `face` exposes, in order (a container without
/// faces: every slot).
pub fn exposed_slots(world: &dyn BlockWorld, receiver: Receiver, face: Direction) -> Vec<usize> {
    let state = match receiver {
        Receiver::Single { pos, .. } => world.state(pos),
        Receiver::Double { first, .. } => world.state(first),
        // No faces: every slot.
        Receiver::Entity { .. } => return (0..size(world, receiver)).collect(),
    };
    faces::slots_for_face(state, face)
        .map_or_else(|| (0..size(world, receiver)).collect(), <[usize]>::to_vec)
}

/// The number of slots of `receiver` (`getContainerSize`).
fn size(world: &dyn BlockWorld, receiver: Receiver) -> usize {
    let size_at = |pos| {
        world
            .context_ref()
            .block_entities
            .get(pos)
            .and_then(block_entity::Live::contents)
            .map_or(0, ContainerContents::size)
    };
    match receiver {
        Receiver::Single {
            pos,
            kind: ReceiverKind::Composter,
        } => usize::from(composter::level(world.state(pos)) != composter::READY_LEVEL),
        Receiver::Single {
            kind: ReceiverKind::Jukebox | ReceiverKind::DecoratedPot,
            ..
        } => 1,
        Receiver::Single {
            kind: ReceiverKind::Bookshelf,
            ..
        } => crate::blocks::bookshelf::SLOTS,
        Receiver::Single { pos, .. } => size_at(pos),
        Receiver::Double { first, second } => size_at(first) + size_at(second),
        Receiver::Entity { id } => {
            crate::entity::vehicle::minecart_container::container_size(world, id).unwrap_or(0)
        }
    }
}

/// `getItem(index)` of `receiver` (a copy; empty outside the container).
#[allow(
    clippy::iter_nth,
    reason = "the Storage trait's get shadows the slice get in this module"
)]
pub fn slot(world: &dyn BlockWorld, receiver: Receiver, index: usize) -> ItemSlot {
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::Composter,
    } = receiver
    {
        return composter::container_slot(world.state(pos), index);
    }
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::Jukebox,
    } = receiver
    {
        return match world.context_ref().block_entities.get(pos) {
            Some(block_entity::Live {
                state: LiveState::Jukebox(live),
                ..
            }) if index == 0 => live.item.clone(),
            _ => ItemSlot::Empty,
        };
    }
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::Bookshelf,
    } = receiver
    {
        return match crate::blocks::bookshelf::slots(world, pos) {
            Some(all) => all.iter().nth(index).map_or(ItemSlot::Empty, Clone::clone),
            None => ItemSlot::Empty,
        };
    }
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::DecoratedPot,
    } = receiver
    {
        return if index == 0 {
            crate::blocks::decorated_pot::item(world, pos)
        } else {
            ItemSlot::Empty
        };
    }
    if let Receiver::Entity { id } = receiver {
        return crate::entity::vehicle::minecart_container::contents(world, id)
            .map_or(ItemSlot::Empty, |(_, contents)| contents.get(index).clone());
    }
    half(world, receiver, index)
        .and_then(|(pos, index)| {
            let contents = world.context_ref().block_entities.get(pos)?.contents()?;
            Some(contents.get(index).clone())
        })
        .unwrap_or_default()
}

/// The block entity holding slot `index` of `receiver` and the slot's index there (a double
/// chest's half); `None` for the composter and outside the container.
fn half(world: &dyn BlockWorld, receiver: Receiver, index: usize) -> Option<(BlockPos, usize)> {
    match receiver {
        Receiver::Single {
            kind: ReceiverKind::Composter,
            ..
        }
        | Receiver::Entity { .. } => None,
        Receiver::Single { pos, .. } => Some((pos, index)),
        Receiver::Double { first, second } => {
            let split = size(
                world,
                Receiver::Single {
                    pos: first,
                    kind: ReceiverKind::Plain,
                },
            );
            Some(if index < split {
                (first, index)
            } else {
                (second, index - split)
            })
        }
    }
}

/// `canTakeItemFromContainer` into the container `into` (the pulling hopper): `canTakeItem`
/// (true for every block container but the jukebox, which gives its disc only to a container
/// with an empty slot) and, for a container with faces, `canTakeItemThroughFace`.
pub fn can_take(
    world: &dyn BlockWorld,
    receiver: Receiver,
    into: Receiver,
    index: usize,
    stack: &ItemStack,
    face: Direction,
) -> bool {
    if let Receiver::Single {
        kind: ReceiverKind::Jukebox,
        ..
    } = receiver
        && !(0..size(world, into)).any(|slot_index| slot(world, into, slot_index).is_empty())
    {
        return false;
    }
    // `ChiseledBookShelfBlockEntity.canTakeItem`: the receiving container must have
    // an empty slot or room for the same stack.
    if matches!(
        receiver,
        Receiver::Single {
            kind: ReceiverKind::Bookshelf,
            ..
        }
    ) && !crate::blocks::bookshelf::can_take_book(
        size(world, into),
        |i| slot(world, into, i),
        stack,
    ) {
        return false;
    }
    let state = match receiver {
        Receiver::Single { pos, .. } => world.state(pos),
        Receiver::Double { first, .. } => world.state(first),
        // A container entity is no `WorldlyContainer`: every slot is exposed on every face.
        Receiver::Entity { .. } => return true,
    };
    faces::can_take_through_face(state, index, stack, face)
}

/// Paper's write after a pull moved `count` items out of slot `index` (`hopperPull`): the slot
/// keeps the rest with its own `setChanged` suppressed, then the whole container counts one
/// `setChanged` (a double chest: its first half, then its second), committed. The composter's
/// bone meal leaves it empty (level 0, flags 3).
pub fn take(world: &mut dyn BlockWorld, receiver: Receiver, index: usize, count: i32) {
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::Composter,
    } = receiver
    {
        let state = world.state(pos);
        composter::empty(world, state, pos);
        return;
    }
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::Jukebox,
    } = receiver
    {
        // `setItem` of what is left (nothing, for a disc of one) under Paper's suppression.
        let rest = match slot(world, receiver, index) {
            ItemSlot::Stack(current) => current.copy_with_count(current.count() - count),
            _ => ItemStack::EMPTY,
        };
        jukebox::set_the_item_quietly(world, pos, rest);
        set_changed(world, receiver);
        return;
    }
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::Bookshelf,
    } = receiver
    {
        crate::blocks::bookshelf::take_book(world, pos, index, count);
        return;
    }
    if let Receiver::Single {
        pos,
        kind: ReceiverKind::DecoratedPot,
    } = receiver
    {
        crate::blocks::decorated_pot::take_item(world, pos, count);
        return;
    }
    // A container entity: the slot shrinks in place and the cart's `setChanged` is empty.
    if let Receiver::Entity { id } = receiver {
        if let Some((_, mut contents)) =
            crate::entity::vehicle::minecart_container::contents(world.as_dyn(), id)
            && let ItemSlot::Stack(current) = contents.get(index).clone()
        {
            let rest = current.copy_with_count(current.count() - count);
            set_quietly(&mut contents, index, ItemSlot::from_stack(rest));
            crate::entity::vehicle::minecart_container::store_contents(world, id, &contents);
        }
        return;
    }
    let Some((holder, local)) = half(world, receiver, index) else {
        return;
    };
    if let Some(contents) = world
        .context()
        .block_entities
        .get_mut(holder)
        .and_then(block_entity::Live::contents_mut)
        && let ItemSlot::Stack(current) = contents.get(local).clone()
    {
        let rest = current.copy_with_count(current.count() - count);
        set_quietly(contents, local, ItemSlot::from_stack(rest));
    }
    set_changed(world, receiver);
}

/// Paper's `setChanged` after a pull whose item from slot `index` did not fit (`hopperPull`):
/// the container holding the slot (a double chest's half) counts one, committed, so the
/// comparators hear it. Nothing for the composter (see the module documentation).
pub fn mark_changed(world: &mut dyn BlockWorld, receiver: Receiver, index: usize) {
    match receiver {
        Receiver::Single {
            pos,
            kind: ReceiverKind::Bookshelf,
        } => crate::blocks::bookshelf::set_changed(world, pos),
        Receiver::Single {
            pos,
            kind: ReceiverKind::DecoratedPot,
        } => crate::blocks::decorated_pot::set_changed(world, pos),
        _ => {
            if let Some((holder, _)) = half(world, receiver, index) {
                mark(world, holder);
            }
        }
    }
}

/// The slots an insertion writes: one container's, or a double chest's.
enum Slots<'a> {
    One(&'a mut ContainerContents),
    Two(DoubleStorage<'a>),
}

impl Slots<'_> {
    /// The slots as they are now (a double chest's first half only: no face rule reads it).
    fn current(&self) -> &[ItemSlot] {
        match self {
            Self::One(contents) => contents.slots(),
            Self::Two(double) => double.first.slots(),
        }
    }

    fn size(&self) -> usize {
        match self {
            Self::One(contents) => contents.size(),
            Self::Two(double) => double.size(),
        }
    }

    fn get(&self, index: usize) -> &ItemSlot {
        match self {
            Self::One(contents) => contents.get(index),
            Self::Two(double) => double.get(index),
        }
    }

    /// A slot written without a `setChanged`: a stack grown in place, or an empty slot's
    /// `setItem` under Paper's suppression.
    fn set_quietly(&mut self, index: usize, slot: ItemSlot) {
        match self {
            Self::One(contents) => set_quietly(contents, index, slot),
            Self::Two(double) => {
                let split = double.first.size();
                if index < split {
                    set_quietly(double.first, index, slot);
                } else {
                    set_quietly(double.second, index - split, slot);
                }
            }
        }
    }

    /// `Container.setChanged` (a double chest marks both halves).
    fn set_changed(&mut self) {
        match self {
            Self::One(contents) => contents.set_changed(),
            Self::Two(double) => double.set_changed(),
        }
    }
}

/// Writes a slot of `contents` without counting a `setChanged` (a stack modified in place).
pub(crate) fn set_quietly(contents: &mut ContainerContents, index: usize, slot: ItemSlot) {
    let pending = contents.take_changes();
    contents.set(index, slot);
    contents.take_changes();
    for _ in 0..pending {
        contents.set_changed();
    }
}

/// `addItem` over every slot in order (`tryMoveInItem` per slot) until `stack` is empty;
/// `accepts` is `canPlaceItem` and `canPlaceItemThroughFace`.
fn add_item(
    slots: &mut Slots<'_>,
    stack: &mut ItemStack,
    accepts: impl Fn(&Slots<'_>, usize, &ItemStack) -> bool,
) {
    add_item_through(slots, stack, None, accepts);
}

/// `addItem` over the slots of `order` (a face's, [`faces::slots_for_face`]), or every slot
/// in order when `None`.
fn add_item_through(
    slots: &mut Slots<'_>,
    stack: &mut ItemStack,
    order: Option<&[usize]>,
    accepts: impl Fn(&Slots<'_>, usize, &ItemStack) -> bool,
) {
    let every: Vec<usize>;
    let order = if let Some(order) = order {
        order
    } else {
        every = (0..slots.size()).collect();
        &every
    };
    for &index in order {
        if stack.is_empty() {
            break;
        }
        if index < slots.size() && accepts(slots, index, stack) {
            try_move_in(slots, index, stack);
        }
    }
}

/// `tryMoveInItem` into an accepting slot.
fn try_move_in(slots: &mut Slots<'_>, index: usize, stack: &mut ItemStack) {
    let moved = match slots.get(index) {
        ItemSlot::Empty => {
            let mut placed = std::mem::take(stack);
            // `setItem` limits the stack to the slot's maximum.
            let limit = placed.max_stack_size().min(CONTAINER_MAX_STACK);
            if placed.count() > limit {
                placed.set_count(limit);
            }
            // Paper ("Optimize Hoppers") suppresses the block entity's `setChanged` inside
            // this `setItem`: only the `setChanged` below counts.
            slots.set_quietly(index, ItemSlot::from_stack(placed));
            true
        }
        ItemSlot::Stack(current) if can_merge(current, stack) => {
            let space = stack.max_stack_size() - current.count();
            let count = stack.count().min(space);
            if count > 0 {
                let mut grown = current.clone();
                grown.grow(count);
                stack.shrink(count);
                slots.set_quietly(index, ItemSlot::Stack(grown));
            }
            count > 0
        }
        _ => false,
    };
    if moved {
        slots.set_changed();
    }
}

/// `canMergeItems` with Paper's merge rule: the slot's stack is below its maximum and is the
/// same item with the same components.
fn can_merge(current: &ItemStack, stack: &ItemStack) -> bool {
    current.count() < current.max_stack_size() && current.is_same_item_same_components(stack)
}

/// `CrafterBlockEntity.canPlaceItem`; see the module documentation.
fn crafter_accepts(slots: &Slots<'_>, disabled: &[i32], index: usize) -> bool {
    let is_disabled = |i: usize| i32::try_from(i).is_ok_and(|i| disabled.contains(&i));
    if is_disabled(index) {
        return false;
    }
    let current = match slots.get(index) {
        ItemSlot::Empty => return true,
        ItemSlot::Stack(stack) => stack,
        ItemSlot::Locked(_) => return false,
    };
    if current.count() >= current.max_stack_size() {
        return false;
    }
    // `smallerStackExist`: a later enabled slot that is empty or holds fewer of the same item.
    let smaller = (index + 1..slots.size()).any(|i| {
        !is_disabled(i)
            && match slots.get(i) {
                ItemSlot::Empty => true,
                ItemSlot::Stack(other) => {
                    other.count() < current.count() && other.is_same_item_same_components(current)
                }
                ItemSlot::Locked(_) => false,
            }
    });
    !smaller
}

/// Helpers shared by the tests of the containers, dispensers and crafters (R8).
#[cfg(test)]
pub(crate) mod testing {
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_nbt::Tag;
    use plank_types::BlockPos;
    use plank_world::BlockEntity;

    use crate::block_entity;
    use crate::menu::Storage;
    use crate::world::BlockWorld;
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;

    /// A state of `minecraft:<name>` with the given properties (the others default).
    pub fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    /// `count` of `minecraft:<name>`.
    pub fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
            count,
        )
    }

    /// The `minecraft:block_entity_type` id of `minecraft:<name>`.
    pub fn kind(name: &str) -> u32 {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of(&format!("minecraft:{name}")))
            .unwrap()
    }

    /// An `Items` list with `(slot, stack)` entries.
    pub fn items(entries: &[(i8, ItemStack)]) -> Tag {
        Tag::List(
            entries
                .iter()
                .map(|(slot, stack)| {
                    let mut entry = stack.to_nbt().unwrap();
                    entry.insert("Slot", Tag::Byte(*slot));
                    Tag::Compound(entry)
                })
                .collect(),
        )
    }

    /// Puts `state` at `pos` with a block entity of type `minecraft:<entity>` holding
    /// `contents` (no side effect).
    pub fn container(
        world: &mut MemoryWorld,
        pos: BlockPos,
        state: u16,
        entity: &str,
        contents: &[(i8, ItemStack)],
    ) {
        world.put(pos, state);
        let mut be = BlockEntity::new_at(kind(entity), pos.x, pos.y, pos.z).unwrap();
        be.nbt.insert("Items", items(contents));
        world.put_block_entity(pos, be);
    }

    /// The slots of the container at `pos`, from the live store (decoded if needed).
    pub fn slots(world: &mut MemoryWorld, pos: BlockPos) -> Vec<ItemSlot> {
        block_entity::ensure(world, pos).unwrap();
        let contents = world
            .context_ref()
            .block_entities
            .get(pos)
            .unwrap()
            .contents()
            .unwrap();
        (0..contents.size())
            .map(|i| contents.get(i).clone())
            .collect()
    }

    /// `(slot, item, count)` of each non-empty slot of the container at `pos`.
    pub fn summary(world: &mut MemoryWorld, pos: BlockPos) -> Vec<(usize, String, i32)> {
        slots(world, pos)
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                let stack = slot.stack()?;
                let name = stack.item().name().trim_start_matches("minecraft:");
                Some((i, name.to_owned(), stack.count()))
            })
            .collect()
    }

    /// The level events in the outbox: `(event, pos, data)`.
    pub fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos, i32)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::LevelEvent {
                    event, pos, data, ..
                } => Some((event, pos, data)),
                _ => None,
            })
            .collect()
    }

    /// An item spawned in the outbox.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Spawned {
        pub pos: [f64; 3],
        pub item: String,
        pub count: i32,
        pub motion: Option<[f64; 3]>,
        pub pickup_delay: i32,
    }

    /// The items spawned in the outbox, in order.
    pub fn spawned(world: &MemoryWorld) -> Vec<Spawned> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::SpawnItem {
                    pos,
                    stack,
                    motion,
                    pickup_delay,
                    ..
                } => Some(Spawned {
                    pos: *pos,
                    item: stack
                        .item()
                        .name()
                        .trim_start_matches("minecraft:")
                        .to_owned(),
                    count: stack.count(),
                    motion: *motion,
                    pickup_delay: *pickup_delay,
                }),
                _ => None,
            })
            .collect()
    }

    /// Empties the outbox.
    pub fn clear_events(world: &mut MemoryWorld) {
        world.context().events.drain();
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::redstone::crafter::CrafterLive;
    use crate::world::memory::MemoryWorld;

    const P: BlockPos = BlockPos::new(0, 64, 0);

    /// The uncommitted `setChanged` count of the live entry (0 once committed).
    fn pending_changes(world: &MemoryWorld, pos: BlockPos) -> u32 {
        world
            .context_ref()
            .block_entities
            .get(pos)
            .and_then(|live| live.contents())
            .map_or(0, ContainerContents::changes)
    }

    #[test]
    fn merges_and_fills_slots_in_order() {
        let mut world = MemoryWorld::new();
        container(
            &mut world,
            P,
            sw("barrel", &[]),
            "barrel",
            &[(1, stack("dirt", 60)), (2, stack("dirt", 64))],
        );
        // Slot 0 is empty and comes first: `addItem` walks the slots in order.
        let left = insert(&mut world, P, Direction::Up, stack("dirt", 10));
        assert!(left.is_empty());
        assert_eq!(
            summary(&mut world, P),
            vec![
                (0, "dirt".into(), 10),
                (1, "dirt".into(), 60),
                (2, "dirt".into(), 64)
            ]
        );
        let left = insert(&mut world, P, Direction::Up, stack("dirt", 60));
        assert!(left.is_empty());
        assert_eq!(
            summary(&mut world, P)[..3],
            [
                (0, "dirt".into(), 64),
                (1, "dirt".into(), 64),
                (2, "dirt".into(), 64)
            ]
        );
        assert_eq!(summary(&mut world, P)[3], (3, "dirt".into(), 2));
        // The change was committed and written through.
        assert_eq!(pending_changes(&world, P), 0);
        let nbt = &world.block_entity(P).unwrap().nbt;
        assert_eq!(nbt.list("Items").unwrap().len(), 4);
    }

    #[test]
    fn full_container_returns_the_stack() {
        let mut world = MemoryWorld::new();
        let full: Vec<(i8, ItemStack)> = (0..9).map(|i| (i, stack("stone", 64))).collect();
        container(&mut world, P, sw("dropper", &[]), "dropper", &full);
        let left = insert(&mut world, P, Direction::North, stack("stone", 1));
        assert_eq!(left, stack("stone", 1));
        let left = insert(&mut world, P, Direction::North, stack("dirt", 3));
        assert_eq!(left, stack("dirt", 3));
    }

    #[test]
    fn shulker_refuses_shulker() {
        let mut world = MemoryWorld::new();
        container(&mut world, P, sw("shulker_box", &[]), "shulker_box", &[]);
        let left = insert(&mut world, P, Direction::Up, stack("red_shulker_box", 1));
        assert_eq!(left, stack("red_shulker_box", 1));
        let left = insert(&mut world, P, Direction::Down, stack("shulker_box", 1));
        assert_eq!(left.count(), 1);
        assert!(summary(&mut world, P).is_empty());
        // Anything else goes in, a chest included, through any face.
        assert!(insert(&mut world, P, Direction::East, stack("chest", 1)).is_empty());
        assert_eq!(summary(&mut world, P), vec![(0, "chest".into(), 1)]);
        // A chest takes shulker boxes.
        let chest = BlockPos::new(4, 64, 0);
        container(&mut world, chest, sw("chest", &[]), "chest", &[]);
        assert!(
            insert(
                &mut world,
                chest,
                Direction::Up,
                stack("red_shulker_box", 1)
            )
            .is_empty()
        );
    }

    #[test]
    fn double_chest_fills_the_right_half_first() {
        let mut world = MemoryWorld::new();
        // Facing north, a right half's partner is to the west.
        let right = BlockPos::new(1, 64, 0);
        let left = BlockPos::new(0, 64, 0);
        let full: Vec<(i8, ItemStack)> = (0..27).map(|i| (i, stack("stone", 64))).collect();
        container(
            &mut world,
            right,
            sw("chest", &[("facing", "north"), ("type", "right")]),
            "chest",
            &full,
        );
        container(
            &mut world,
            left,
            sw("chest", &[("facing", "north"), ("type", "left")]),
            "chest",
            &[],
        );
        // A block above does not matter (`ignoreBlocked`).
        world.put(BlockPos::new(1, 65, 0), sw("stone", &[]));
        assert_eq!(
            receiver_at(&mut world, left),
            Some(Receiver::Double {
                first: right,
                second: left
            })
        );
        assert!(insert(&mut world, left, Direction::Up, stack("dirt", 5)).is_empty());
        assert_eq!(summary(&mut world, left), vec![(0, "dirt".into(), 5)]);
        // Both halves were committed.
        assert_eq!(pending_changes(&world, left), 0);
        assert_eq!(pending_changes(&world, right), 0);
    }

    #[test]
    fn non_containers_are_not_receivers() {
        let mut world = MemoryWorld::new();
        for (name, entity) in [
            ("lectern", Some("lectern")),
            ("ender_chest", Some("ender_chest")),
            ("stone", None),
        ] {
            let state = sw(name, &[]);
            world.put(P, state);
            world.take_block_entity(P);
            if let Some(entity) = entity {
                container(&mut world, P, state, entity, &[]);
            }
            assert_eq!(receiver_at(&mut world, P), None, "{name}");
            let left = insert(&mut world, P, Direction::Up, stack("dirt", 1));
            assert_eq!(left, stack("dirt", 1), "{name}");
        }
        // A chest without its block entity is no container; nor is a furnace.
        world.take_block_entity(P);
        world.put(P, sw("chest", &[]));
        assert_eq!(receiver_at(&mut world, P), None);
        world.put(P, sw("furnace", &[]));
        assert_eq!(receiver_at(&mut world, P), None);
    }

    /// The live furnace keys at `pos`.
    fn furnace_keys(
        world: &MemoryWorld,
        pos: BlockPos,
    ) -> crate::block_entity::furnace::FurnaceLive {
        match &world.context_ref().block_entities.get(pos).unwrap().state {
            LiveState::Furnace(_, keys) => keys.clone(),
            _ => panic!("not a furnace"),
        }
    }

    /// M9b D25: furnaces, smokers, blast furnaces and brewing stands are receivers, the
    /// composter too (without a block entity), and their sources are the same lookup.
    #[test]
    fn m9b_containers_are_receivers_and_sources() {
        let mut world = MemoryWorld::new();
        for (name, kind) in [
            ("furnace", ReceiverKind::Furnace),
            ("smoker", ReceiverKind::Furnace),
            ("blast_furnace", ReceiverKind::Furnace),
            ("brewing_stand", ReceiverKind::BrewingStand),
        ] {
            world.take_block_entity(P);
            container(&mut world, P, sw(name, &[]), name, &[]);
            let expected = Some(Receiver::Single { pos: P, kind });
            assert_eq!(receiver_at(&mut world, P), expected, "{name}");
            assert_eq!(source_at(&mut world, P), expected, "{name}");
        }
        world.take_block_entity(P);
        world.put(P, sw("composter", &[("level", "7")]));
        assert_eq!(
            receiver_at(&mut world, P),
            Some(Receiver::Single {
                pos: P,
                kind: ReceiverKind::Composter
            })
        );
    }

    /// M9b D25: a dropper inserts into a furnace by the face it reaches (above: the input;
    /// beside: the fuel; below: the fuel through the bottom's 2, 1), into a brewing stand by
    /// its slot rules, and into a composter through its top only.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one scenario per container and face")]
    fn dropper_inserts_into_furnace_by_face() {
        use crate::redstone::dispenser;

        let fire = |world: &mut MemoryWorld, dropper: BlockPos| {
            let state = world.state(dropper);
            dispenser::tick(world, state, dropper);
        };
        let furnace = BlockPos::new(0, 64, 0);
        let above = BlockPos::new(0, 65, 0);
        let west = BlockPos::new(-1, 64, 0);
        let below = BlockPos::new(0, 63, 0);
        let mut world = MemoryWorld::new();
        container(&mut world, furnace, sw("furnace", &[]), "furnace", &[]);
        // From above (facing down): the input, with the slot-0 rule's total.
        container(
            &mut world,
            above,
            sw("dropper", &[("facing", "down")]),
            "dropper",
            &[(0, stack("iron_ore", 2))],
        );
        fire(&mut world, above);
        assert_eq!(
            summary(&mut world, furnace),
            vec![(0, "iron_ore".into(), 1)]
        );
        assert_eq!(furnace_keys(&world, furnace).cooking_total_time, 200);
        assert!(level_events(&world).is_empty());
        // From the side (facing east): the fuel slot takes coal and refuses cobblestone,
        // which stays in the dropper (a container was there: no drop).
        container(
            &mut world,
            west,
            sw("dropper", &[("facing", "east")]),
            "dropper",
            &[(0, stack("cobblestone", 1))],
        );
        clear_events(&mut world);
        fire(&mut world, west);
        assert!(spawned(&world).is_empty());
        assert_eq!(
            summary(&mut world, west),
            vec![(0, "cobblestone".into(), 1)]
        );
        container(
            &mut world,
            west,
            sw("dropper", &[("facing", "east")]),
            "dropper",
            &[(0, stack("coal", 1))],
        );
        fire(&mut world, west);
        assert_eq!(
            summary(&mut world, furnace),
            vec![(0, "iron_ore".into(), 1), (1, "coal".into(), 1)]
        );
        // From below (facing up): the result refuses, the fuel slot takes more coal.
        container(
            &mut world,
            below,
            sw("dropper", &[("facing", "up")]),
            "dropper",
            &[(0, stack("coal", 1))],
        );
        fire(&mut world, below);
        assert_eq!(summary(&mut world, furnace)[1], (1, "coal".into(), 2));
        assert!(summary(&mut world, below).is_empty());
        // Written through.
        let saved = world.block_entity(furnace).unwrap().nbt.clone();
        assert_eq!(saved.list("Items").map(<[_]>::len), Some(2));
        assert_eq!(saved.int("cooking_total_time"), Some(200));

        // A brewing stand from the side: blaze powder into the fuel slot, a potion into the
        // first bottle slot, a second potion into the next one.
        let stand = BlockPos::new(8, 64, 0);
        let side = BlockPos::new(7, 64, 0);
        container(
            &mut world,
            stand,
            sw("brewing_stand", &[]),
            "brewing_stand",
            &[],
        );
        for item in ["blaze_powder", "potion", "potion", "nether_wart"] {
            container(
                &mut world,
                side,
                sw("dropper", &[("facing", "east")]),
                "dropper",
                &[(0, stack(item, 1))],
            );
            fire(&mut world, side);
        }
        assert_eq!(
            summary(&mut world, stand),
            vec![
                (0, "potion".into(), 1),
                (1, "potion".into(), 1),
                (4, "blaze_powder".into(), 1)
            ]
        );
        // The reagent goes in only through the top.
        assert_eq!(
            summary(&mut world, side),
            vec![(0, "nether_wart".into(), 1)]
        );

        // A composter through its top: one item composted (level event 1500), the rest of a
        // larger stack handed back; through a side, nothing.
        let composter = BlockPos::new(16, 64, 0);
        world.put(composter, sw("composter", &[("level", "0")]));
        clear_events(&mut world);
        let left = insert(
            &mut world,
            composter,
            Direction::North,
            stack("wheat_seeds", 1),
        );
        assert_eq!(left, stack("wheat_seeds", 1));
        assert!(level_events(&world).is_empty());
        let mut raised = false;
        for _ in 0..40 {
            let left = insert(
                &mut world,
                composter,
                Direction::Up,
                stack("wheat_seeds", 3),
            );
            assert_eq!(left, stack("wheat_seeds", 2));
            raised |= world.state(composter) != sw("composter", &[("level", "0")]);
            if raised {
                break;
            }
        }
        assert!(raised, "a 30 % chance never added a layer in 40 tries");
        let events = level_events(&world);
        assert!(
            events
                .iter()
                .all(|&(event, pos, _)| event == 1500 && pos == composter)
        );
        assert_eq!(events.last().map(|e| e.2), Some(1));
        assert!(events[..events.len() - 1].iter().all(|e| e.2 == 0));
        // Level 7 (and 8) take nothing.
        world.put(composter, sw("composter", &[("level", "7")]));
        let left = insert(
            &mut world,
            composter,
            Direction::Up,
            stack("wheat_seeds", 1),
        );
        assert_eq!(left, stack("wheat_seeds", 1));
        // An item that raises the level to 7 schedules the tick to 8.
        world.put(composter, sw("composter", &[("level", "6")]));
        let pie = stack("pumpkin_pie", 1);
        assert!(insert(&mut world, composter, Direction::Up, pie).is_empty());
        assert_eq!(world.state(composter), sw("composter", &[("level", "7")]));
        let block = crate::world::block_id(world.state(composter));
        assert!(crate::world::ticks::has_scheduled_tick(
            &world,
            crate::world::ticks::TickKind::Block,
            composter,
            block
        ));
    }

    #[test]
    fn hopper_set_does_not_count_but_tries_do() {
        let mut world = MemoryWorld::new();
        container(&mut world, P, sw("hopper", &[]), "hopper", &[]);
        block_entity::ensure(&mut world, P).unwrap();
        // The insertion without the commit, to see the count.
        let mut item = stack("dirt", 1);
        let mut live = world.context().block_entities.take(P).unwrap();
        let mut slots = Slots::One(live.contents_mut().unwrap());
        add_item(&mut slots, &mut item, |_, _, _| true);
        // `HopperBlockEntity.setItem` skips `setChanged`; `tryMoveInItem` adds one.
        assert_eq!(live.contents().unwrap().changes(), 1);
        world.context().block_entities.put(P, live);
    }

    /// Paper's "Optimize Hoppers": inside `tryMoveInItem` the `setItem` of an empty slot does
    /// not count, so an insertion counts one `setChanged` whether the slot was empty or not
    /// (vanilla: two for an empty chest slot).
    #[test]
    fn an_insertion_counts_one_set_changed_empty_slot_or_not() {
        for (block, entity) in [
            ("chest", "chest"),
            ("barrel", "barrel"),
            ("dropper", "dropper"),
            ("shulker_box", "shulker_box"),
            ("hopper", "hopper"),
            ("crafter", "crafter"),
        ] {
            let mut world = MemoryWorld::new();
            container(&mut world, P, sw(block, &[]), entity, &[]);
            block_entity::ensure(&mut world, P).unwrap();
            let mut live = world.context().block_entities.take(P).unwrap();
            let contents = live.contents_mut().unwrap();
            // Into the empty slot 0.
            let mut item = stack("dirt", 1);
            add_item(&mut Slots::One(contents), &mut item, |_, _, _| true);
            assert!(item.is_empty());
            assert_eq!(contents.take_changes(), 1, "{block}: empty slot");
            // Merged into slot 0.
            let mut item = stack("dirt", 1);
            add_item(&mut Slots::One(contents), &mut item, |_, _, _| true);
            assert_eq!(contents.take_changes(), 1, "{block}: merged");
            assert_eq!(
                contents.get(0).stack().map(ItemStack::count),
                Some(2),
                "{block}"
            );
            world.context().block_entities.put(P, live);
        }
    }

    /// A double chest's empty slot: each half counts the compound's one `setChanged`.
    #[test]
    fn a_double_chest_insertion_counts_one_set_changed_per_half() {
        let mut first = ContainerContents::empty(27);
        let mut second = ContainerContents::empty(27);
        let mut item = stack("dirt", 1);
        {
            let mut slots = Slots::Two(DoubleStorage {
                first: &mut first,
                second: &mut second,
            });
            add_item(&mut slots, &mut item, |_, _, _| true);
        }
        assert!(item.is_empty());
        assert!(!first.get(0).is_empty());
        assert_eq!((first.changes(), second.changes()), (1, 1));
    }

    #[test]
    fn crafter_balances_and_skips_disabled_slots() {
        let mut world = MemoryWorld::new();
        container(
            &mut world,
            P,
            sw("crafter", &[]),
            "crafter",
            &[(0, stack("oak_planks", 1))],
        );
        block_entity::ensure(&mut world, P).unwrap();
        if let Some(LiveState::Crafter(_, crafter)) = world
            .context()
            .block_entities
            .get_mut(P)
            .map(|live| &mut live.state)
        {
            *crafter = CrafterLive {
                disabled_slots: vec![1, 4],
                ..CrafterLive::default()
            };
        }
        // Slot 0 holds planks and later enabled slots are empty: the items fill those first.
        for _ in 0..6 {
            assert!(insert(&mut world, P, Direction::Up, stack("oak_planks", 1)).is_empty());
        }
        let filled: Vec<usize> = summary(&mut world, P).iter().map(|s| s.0).collect();
        assert_eq!(filled, vec![0, 2, 3, 5, 6, 7, 8]);
        // Every enabled slot holds one: slot 0 takes the next, then slot 2, then slot 3.
        for _ in 0..3 {
            assert!(insert(&mut world, P, Direction::Up, stack("oak_planks", 1)).is_empty());
        }
        let counts: Vec<i32> = summary(&mut world, P).iter().map(|s| s.2).collect();
        assert_eq!(counts, vec![2, 2, 2, 1, 1, 1, 1]);
        assert!(receiver_at(&mut world, P).unwrap().is_crafter());
    }

    /// M11d MH: a container minecart is found at its block position when no block container
    /// is there, and takes and gives items through the shared rules.
    #[test]
    fn container_entities_take_and_give_items() {
        use crate::entity::vehicle::minecart;
        use crate::entity::vehicle::record::MinecartKind;

        let mut world = MemoryWorld::new();
        let cart = minecart::spawn(
            &mut world,
            MinecartKind::Hopper,
            plank_types::Vec3::new(0.5, 64.0, 0.5),
            plank_types::Vec3::ZERO,
        )
        .expect("a hopper cart");
        assert_eq!(
            receiver_at(&mut world, P),
            Some(Receiver::Entity { id: cart })
        );
        let rest = insert(&mut world, P, Direction::Down, stack("stone", 3));
        assert!(rest.is_empty());
        assert_eq!(
            slot(&world, Receiver::Entity { id: cart }, 0)
                .stack()
                .map(ItemStack::count),
            Some(3)
        );
        assert!(can_take(
            &world,
            Receiver::Entity { id: cart },
            Receiver::Entity { id: cart },
            0,
            &stack("stone", 3),
            Direction::Down
        ));
        take(&mut world, Receiver::Entity { id: cart }, 0, 2);
        assert_eq!(
            slot(&world, Receiver::Entity { id: cart }, 0)
                .stack()
                .map(ItemStack::count),
            Some(1)
        );
        // The contents live in the cart record, not in the block store.
        assert!(world.context_ref().block_entities.get(P).is_none());
    }

    /// Chiseled bookshelves are hopper containers: one book per empty slot (Paper's
    /// container-max split), only `#bookshelf_books`, out through any face; a take
    /// syncs the occupied state and the last interacted slot.
    #[test]
    fn bookshelf_hopper_inserts_one_book_per_slot_and_gives_back() {
        let mut world = MemoryWorld::new();
        container(
            &mut world,
            P,
            sw("chiseled_bookshelf", &[]),
            "chiseled_bookshelf",
            &[],
        );
        let receiver = receiver_at(&mut world, P).expect("a bookshelf receiver");
        assert_eq!(source_at(&mut world, P), Some(receiver));
        // Three books: Paper splits the stack to the container maximum of one per
        // slot, so slots 0, 1 and 2 each take one and nothing comes back.
        let rest = insert(&mut world, P, Direction::Down, stack("book", 3));
        assert!(rest.is_empty());
        let nbt = &world.block_entity(P).unwrap().nbt;
        let slots = crate::container::block_entity::ContainerContents::decode(nbt, 6).0;
        assert_eq!(slots.get(0).stack().cloned(), Some(stack("book", 1)));
        assert_eq!(slots.get(1).stack().cloned(), Some(stack("book", 1)));
        assert_eq!(slots.get(2).stack().cloned(), Some(stack("book", 1)));
        // A non-book is refused everywhere.
        assert_eq!(
            insert(&mut world, P, Direction::Up, stack("dirt", 2)),
            stack("dirt", 2)
        );
        // The occupied state and last slot follow the insert.
        let state = world.state(P);
        assert!(crate::blocks::families::state::get_bool(
            state,
            "slot_0_occupied"
        ));
        assert!(crate::blocks::families::state::get_bool(
            state,
            "slot_2_occupied"
        ));
        assert_eq!(
            world
                .block_entity(P)
                .unwrap()
                .nbt
                .int("last_interacted_slot"),
            Some(2)
        );
        // A hopper below takes the book back out.
        assert!(can_take(
            &world,
            receiver,
            receiver,
            0,
            &stack("book", 1),
            Direction::Down
        ));
        take(&mut world, receiver, 0, 1);
        let nbt = &world.block_entity(P).unwrap().nbt;
        let slots = crate::container::block_entity::ContainerContents::decode(nbt, 6).0;
        assert!(slots.get(0).is_empty());
        assert!(!crate::blocks::families::state::get_bool(
            world.state(P),
            "slot_0_occupied"
        ));
        assert_eq!(
            world
                .block_entity(P)
                .unwrap()
                .nbt
                .int("last_interacted_slot"),
            Some(0)
        );
    }

    /// Decorated pots are hopper containers with one slot and no item rule: a stack
    /// goes in whole, matching items merge, others come back; a take shrinks it.
    #[test]
    fn decorated_pot_hopper_inserts_merges_and_gives_back() {
        let mut world = MemoryWorld::new();
        container(
            &mut world,
            P,
            sw("decorated_pot", &[]),
            "decorated_pot",
            &[],
        );
        world.block_entity_mut(P).unwrap().nbt.remove("Items");
        let receiver = receiver_at(&mut world, P).expect("a pot receiver");
        assert!(insert(&mut world, P, Direction::Down, stack("stone", 5)).is_empty());
        let item = world.block_entity(P).unwrap().nbt.compound("item").unwrap();
        assert_eq!(
            ItemSlot::from_nbt(item).stack().cloned(),
            Some(stack("stone", 5))
        );
        assert!(insert(&mut world, P, Direction::Up, stack("stone", 4)).is_empty());
        assert_eq!(
            insert(&mut world, P, Direction::Up, stack("dirt", 2)),
            stack("dirt", 2)
        );
        assert!(can_take(
            &world,
            receiver,
            receiver,
            0,
            &stack("stone", 9),
            Direction::Down
        ));
        take(&mut world, receiver, 0, 4);
        let item = world.block_entity(P).unwrap().nbt.compound("item").unwrap();
        assert_eq!(
            ItemSlot::from_nbt(item).stack().cloned(),
            Some(stack("stone", 5))
        );
    }
}
