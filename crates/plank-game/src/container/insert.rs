//! Inserting items into a container block (`HopperBlockEntity.addItem` rules, M9 design D29):
//! the slots exposed on the face, `canPlaceItemThroughFace`, merging, shulker boxes refusing
//! shulker boxes. Droppers and crafters use it now, hoppers in M9b.
//!
//! # Which blocks are containers
//!
//! [`receiver_at`] is `HopperBlockEntity.getContainerAt` for the M9 containers: chests of
//! every kind (a double chest combined regardless of a block above it, as
//! `ChestBlock.getContainer` with its blocked test off), barrels, shulker boxes, dispensers,
//! droppers, hoppers and crafters, each only with its block entity. Ender chests hold no
//! container. Every other block, including those vanilla treats as containers (furnaces,
//! smokers, blast furnaces, brewing stands, composters, chiseled bookshelves, ...), counts as
//! no container until M9b, and so do container entities (minecarts with chests or hoppers,
//! chest boats: M10). Both are known differences.
//!
//! # The insertion
//!
//! `addItem` tries the slots in order (a shulker box exposes all of its slots on every face and
//! refuses items whose block is a shulker box): a slot the container accepts the item in
//! (`canPlaceItem`) takes the whole stack when empty (`setItem`, limited to the stack's
//! maximum), or merges into the same item with the same components up to the item's maximum
//! stack size; a slot that took anything then counts one `setChanged`, its only one: Paper's
//! "Optimize Hoppers" change suppresses the block entity's own `setChanged` inside that
//! `setItem` (vanilla counts two for an empty slot). The crafter accepts an item in a slot
//! that is not disabled and not full, and, for a slot that holds something, only when no later
//! enabled slot is empty or holds a smaller stack of the same item
//! (`CrafterBlockEntity.canPlaceItem`).
//!
//! The containers' slots live in the block-entity store (D15): an insertion is a
//! [`block_entity::with_live`] (a double chest takes both halves and commits the first, then
//! the second), so the change is written through and the comparators hear each `setChanged`.
//! A receiving hopper's transfer cooldown is left alone (M9b).

use plank_items::{ItemSlot, ItemStack};
use plank_types::BlockPos;

use crate::block_entity::{self, LiveState};
use crate::blocks::reactor::{Reactor, reactor};
use crate::container::block_entity::{ContainerContents, DoubleStorage};
use crate::container::{ChestCombine, ContainerKind, resolve_chest};
use crate::interaction::place::block_of_item;
use crate::menu::Storage;
use crate::menu::slot::CONTAINER_MAX_STACK;
use crate::world::{BlockWorld, Direction};

/// The rules of a single receiving container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverKind {
    /// Chests, barrels, dispensers, droppers, hoppers: every slot, no rule.
    Plain,
    /// A shulker box (`WorldlyContainer`): every slot on every face, no shulker box inside.
    ShulkerBox,
    /// A crafter: disabled slots and the balancing rule.
    Crafter,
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

/// The M9 container at `pos` (see the module documentation), with its live entries decoded;
/// `None` when `pos` holds none.
pub fn receiver_at(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<Receiver> {
    let state = world.state(pos);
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
        Some(ContainerKind::ShulkerBox) => Receiver::Single {
            pos,
            kind: ReceiverKind::ShulkerBox,
        },
        Some(_) => Receiver::Single {
            pos,
            kind: ReceiverKind::Plain,
        },
        None if reactor(state) == Reactor::Crafter => Receiver::Single {
            pos,
            kind: ReceiverKind::Crafter,
        },
        None => return None,
    };
    let decoded = match receiver {
        Receiver::Single { pos, .. } => block_entity::ensure(world, pos).is_some(),
        Receiver::Double { first, second } => {
            block_entity::ensure(world, first).is_some()
                && block_entity::ensure(world, second).is_some()
        }
    };
    decoded.then_some(receiver)
}

/// Inserts `stack` into the container at `pos` through its `face`; returns what did not fit
/// (the whole stack when `pos` holds no M9 container: [`receiver_at`] tells the two apart).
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

/// `HopperBlockEntity.addItem(from, container, stack, face)` into `receiver`; returns what did
/// not fit. The live entries are committed (write-through and comparator updates).
pub fn insert_into(
    world: &mut dyn BlockWorld,
    receiver: Receiver,
    face: Direction,
    stack: ItemStack,
) -> ItemStack {
    // Every M9 container exposes all of its slots on every face.
    let _ = face;
    let mut stack = stack;
    match receiver {
        Receiver::Single { pos, kind } => {
            block_entity::with_live(world, pos, |_, live| match &mut live.state {
                LiveState::Crafter(container, crafter) => {
                    let disabled = &crafter.disabled_slots;
                    let mut slots = Slots::One(&mut container.contents);
                    add_item(&mut slots, &mut stack, |slots, slot, _| {
                        crafter_accepts(slots, disabled, slot)
                    });
                }
                LiveState::Container(container) => {
                    let mut slots = Slots::One(&mut container.contents);
                    let shulker = kind == ReceiverKind::ShulkerBox;
                    add_item(&mut slots, &mut stack, |_, _, item| {
                        !shulker || !is_shulker_box_item(item)
                    });
                }
                LiveState::EnderChest(_) | LiveState::MovingPiston(_) => {}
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
    }
    stack
}

/// `Block.byItem(item) instanceof ShulkerBoxBlock`.
pub fn is_shulker_box_item(stack: &ItemStack) -> bool {
    block_of_item(stack).and_then(ContainerKind::of_state) == Some(ContainerKind::ShulkerBox)
}

/// The slots an insertion writes: one container's, or a double chest's.
enum Slots<'a> {
    One(&'a mut ContainerContents),
    Two(DoubleStorage<'a>),
}

impl Slots<'_> {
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
    for index in 0..slots.size() {
        if stack.is_empty() {
            break;
        }
        if accepts(slots, index, stack) {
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

/// `canMergeItems`: the slot's stack is not over its maximum and is the same item with the
/// same components.
fn can_merge(current: &ItemStack, stack: &ItemStack) -> bool {
    current.count() <= current.max_stack_size() && current.is_same_item_same_components(stack)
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
    fn non_m9_containers_are_not_receivers() {
        let mut world = MemoryWorld::new();
        for (name, entity) in [
            ("furnace", Some("furnace")),
            ("brewing_stand", Some("brewing_stand")),
            ("composter", None),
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
        // A chest without its block entity is no container.
        world.take_block_entity(P);
        world.put(P, sw("chest", &[]));
        assert_eq!(receiver_at(&mut world, P), None);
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
}
