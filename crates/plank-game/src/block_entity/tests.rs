//! The live block-entity store over [`MemoryWorld`].

use std::sync::Mutex;

use plank_items::{ItemId, ItemSlot, ItemStack};
use plank_nbt::Tag;
use plank_types::BlockPos;
use plank_world::BlockEntity;

use super::*;
use crate::blocks::BlockBehaviour;
use crate::container::block_entity::{DoubleStorage, ITEMS};
use crate::menu::Storage;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;

fn state(name: &str, props: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(props)
        .unwrap()
}

fn kind_id(name: &str) -> u32 {
    plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|r| r.id_of(name))
        .unwrap()
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn items(entries: &[(i8, &str, i32)]) -> Tag {
    Tag::List(
        entries
            .iter()
            .map(|&(slot, id, count)| {
                Tag::Compound(
                    Compound::new()
                        .with("Slot", Tag::Byte(slot))
                        .with("id", id)
                        .with("count", count),
                )
            })
            .collect(),
    )
}

/// Writes `state` and its block entity (with `Items` when given) without side effects.
fn place(world: &mut MemoryWorld, pos: BlockPos, state: u16, kind: &str, contents: Option<Tag>) {
    world.put(pos, state);
    let mut entity = BlockEntity::new_at(kind_id(kind), pos.x, pos.y, pos.z).unwrap();
    if let Some(contents) = contents {
        entity.nbt.insert(ITEMS, contents);
    }
    world.put_block_entity(pos, entity);
}

fn chest(world: &mut MemoryWorld, pos: BlockPos, contents: &[(i8, &str, i32)]) {
    place(
        world,
        pos,
        state("minecraft:chest", &[]),
        "minecraft:chest",
        Some(items(contents)),
    );
}

fn contents(world: &MemoryWorld, pos: BlockPos) -> ContainerContents {
    world
        .context_ref()
        .block_entities
        .get(pos)
        .and_then(Live::contents)
        .cloned()
        .unwrap()
}

#[test]
fn ensure_decodes_once_and_reopens_without_decode() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(3, 64, 3);
    chest(&mut world, pos, &[(0, "minecraft:dirt", 5)]);
    let first = ensure(&mut world, pos).unwrap();
    assert_eq!(ensure(&mut world, pos), Some(first));
    assert_eq!(world.context_ref().block_entities.len(), 1);
    assert_eq!(
        contents(&world, pos).get(0).stack(),
        Some(&stack("minecraft:dirt", 5))
    );
    // A change kept live and committed is still the same entry afterwards.
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::contents_mut)
        .unwrap()
        .set(1, ItemSlot::from_stack(stack("minecraft:stone", 2)));
    commit(&mut world, pos);
    assert_eq!(ensure(&mut world, pos), Some(first));
    assert_eq!(
        world.context_ref().block_entities.generation(pos),
        Some(first)
    );
}

#[test]
fn ensure_needs_the_expected_block_entity() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    // A chest block with a barrel's block entity, a stone block with a chest's.
    place(
        &mut world,
        pos,
        state("minecraft:chest", &[]),
        "minecraft:barrel",
        None,
    );
    assert_eq!(ensure(&mut world, pos), None);
    place(
        &mut world,
        pos,
        state("minecraft:stone", &[]),
        "minecraft:chest",
        None,
    );
    assert_eq!(ensure(&mut world, pos), None);
    // A furnace has a block entity the store does not keep (M9b).
    place(
        &mut world,
        pos,
        state("minecraft:furnace", &[]),
        "minecraft:furnace",
        None,
    );
    assert_eq!(ensure(&mut world, pos), None);
    // Ender chests keep their opener counter.
    place(
        &mut world,
        pos,
        state("minecraft:ender_chest", &[]),
        "minecraft:ender_chest",
        None,
    );
    assert!(ensure(&mut world, pos).is_some());
    assert!(matches!(
        world.context_ref().block_entities.get(pos).unwrap().state,
        LiveState::EnderChest(_)
    ));
    // A live entry whose block was replaced by a raw state write is stale.
    world.put(pos, state("minecraft:stone", &[]));
    assert_eq!(ensure(&mut world, pos), None);
    assert!(world.context_ref().block_entities.is_empty());
}

#[test]
fn raw_write_invalidates() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    chest(&mut world, pos, &[]);
    let first = ensure(&mut world, pos).unwrap();
    // `/setblock` NBT merges and placement components go through `block_entity_mut`.
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert(ITEMS, items(&[(4, "minecraft:dirt", 1)]));
    assert!(world.context_ref().block_entities.get(pos).is_none());
    let second = ensure(&mut world, pos).unwrap();
    assert_ne!(second, first);
    assert!(!contents(&world, pos).get(4).is_empty());
    // The old entry stays detached (an open menu keeps showing it) until released.
    let store = &mut world.context().block_entities;
    let (at, old) = store.take_detached(first).unwrap();
    assert_eq!((at, old.generation), (pos, first));
    assert!(old.contents().unwrap().get(4).is_empty());
    store.put_detached(at, old);
    store.clear_detached();
    assert!(store.take_detached(first).is_none());
    // Replacing the block removes the block entity, and the entry with it.
    assert!(world.set_block_default(pos, state("minecraft:stone", &[]), UpdateFlags::ALL));
    assert!(world.context_ref().block_entities.get(pos).is_none());
    // `put_block_entity` too.
    chest(&mut world, pos, &[]);
    ensure(&mut world, pos).unwrap();
    world.put_block_entity(
        pos,
        BlockEntity::new_at(kind_id("minecraft:chest"), pos.x, pos.y, pos.z).unwrap(),
    );
    assert!(world.context_ref().block_entities.is_empty());
}

#[test]
fn items_written_through_on_commit() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let locked = Tag::Compound(
        Compound::new()
            .with("Slot", Tag::Byte(3))
            .with("id", "minecraft:stone")
            .with("count", 1)
            .with(
                "components",
                Compound::new().with("minecraft:damage", "not a number"),
            ),
    );
    let Tag::List(mut list) = items(&[(0, "minecraft:dirt", 5)]) else {
        unreachable!()
    };
    list.push(locked.clone());
    place(
        &mut world,
        pos,
        state("minecraft:chest", &[]),
        "minecraft:chest",
        Some(Tag::List(list)),
    );
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert("CustomName", "Loot");
    ensure(&mut world, pos).unwrap();
    assert_eq!(
        world.context().block_entities.take_warnings(),
        [StoreWarning::LockedStacks { pos, count: 1 }]
    );
    // Lending without a counted change writes nothing.
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::contents_mut)
        .unwrap()
        .set_changed();
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::contents_mut)
        .unwrap()
        .take_changes();
    commit(&mut world, pos);
    assert_eq!(
        world
            .block_entity(pos)
            .unwrap()
            .nbt
            .list(ITEMS)
            .unwrap()
            .len(),
        2
    );
    // A counted change is written at once; the locked entry and the other keys stay.
    with_live(&mut world, pos, |_, live| {
        let contents = live.contents_mut().unwrap();
        contents.set(0, ItemSlot::Empty);
        contents.set(1, ItemSlot::from_stack(stack("minecraft:diamond", 2)));
        contents.set_changed();
    })
    .unwrap();
    let nbt = &world.block_entity(pos).unwrap().nbt;
    let list = nbt.list(ITEMS).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[1], locked);
    assert_eq!(nbt.string("CustomName"), Some("Loot"));
    let (decoded, _) = ContainerContents::decode(nbt, 27);
    assert_eq!(decoded.get(1).stack(), Some(&stack("minecraft:diamond", 2)));
    // The commit kept the entry and reset its count.
    assert_eq!(contents(&world, pos).changes(), 0);
    assert!(world.context_ref().block_entities.get(pos).is_some());
}

#[test]
fn empty_shulker_box_omits_items_and_chests_keep_the_list() {
    let mut world = MemoryWorld::new();
    let shulker = BlockPos::new(0, 64, 0);
    let barrel = BlockPos::new(2, 64, 0);
    place(
        &mut world,
        shulker,
        state("minecraft:shulker_box", &[]),
        "minecraft:shulker_box",
        Some(items(&[(0, "minecraft:dirt", 1)])),
    );
    place(
        &mut world,
        barrel,
        state("minecraft:barrel", &[]),
        "minecraft:barrel",
        Some(items(&[(0, "minecraft:dirt", 1)])),
    );
    for pos in [shulker, barrel] {
        with_live(&mut world, pos, |_, live| {
            live.contents_mut().unwrap().set(0, ItemSlot::Empty);
        })
        .unwrap();
    }
    assert!(!world.block_entity(shulker).unwrap().nbt.contains_key(ITEMS));
    assert_eq!(
        world.block_entity(barrel).unwrap().nbt.list(ITEMS),
        Some(&[][..])
    );
}

#[test]
fn unload_drops_live_entries() {
    let mut world = MemoryWorld::new();
    let a = BlockPos::new(1, 64, 1);
    let b = BlockPos::new(2, 64, 1);
    let other = BlockPos::new(40, 64, 1);
    for pos in [a, b, other] {
        chest(&mut world, pos, &[]);
        ensure(&mut world, pos).unwrap();
    }
    assert_eq!(world.context_ref().block_entities.len(), 3);
    world.context().block_entities.unload_chunk(a.chunk());
    let store = &world.context_ref().block_entities;
    assert_eq!(store.len(), 1);
    assert!(store.get(a).is_none() && store.get(b).is_none());
    assert!(store.get(other).is_some());
}

#[test]
fn container_fill_reads_the_store() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    // Seventeen 64-stacks in a chest: floor(17/27 × 14) + 1 = 9.
    let full: Vec<(i8, &str, i32)> = (0..17).map(|i| (i, "minecraft:dirt", 64)).collect();
    chest(&mut world, pos, &full);
    assert_eq!(container_fill(&mut world, pos), 9);
    // A change through the store is read at once (no flush).
    with_live(&mut world, pos, |_, live| {
        for i in 0..17 {
            live.contents_mut().unwrap().set(i, ItemSlot::Empty);
        }
    })
    .unwrap();
    assert_eq!(container_fill(&mut world, pos), 0);
    // A hopper with one stone; a non-container.
    let hopper = BlockPos::new(3, 64, 0);
    place(
        &mut world,
        hopper,
        state("minecraft:hopper", &[]),
        "minecraft:hopper",
        Some(items(&[(0, "minecraft:stone", 1)])),
    );
    assert_eq!(container_fill(&mut world, hopper), 1);
    world.put(BlockPos::new(5, 64, 0), state("minecraft:stone", &[]));
    assert_eq!(container_fill(&mut world, BlockPos::new(5, 64, 0)), 0);
    // A crafter counts its filled slots.
    let crafter = BlockPos::new(7, 64, 0);
    place(
        &mut world,
        crafter,
        state("minecraft:crafter", &[]),
        "minecraft:crafter",
        Some(items(&[
            (0, "minecraft:stone", 1),
            (4, "minecraft:dirt", 3),
        ])),
    );
    assert_eq!(container_fill(&mut world, crafter), 2);
}

#[test]
fn container_fill_combines_double_chests_and_blocked_chests_read_zero() {
    let mut world = MemoryWorld::new();
    // Facing north, the right half's partner is to the west.
    let right = BlockPos::new(1, 64, 0);
    let left = BlockPos::new(0, 64, 0);
    let half: Vec<(i8, &str, i32)> = (0..27).map(|i| (i, "minecraft:dirt", 64)).collect();
    place(
        &mut world,
        right,
        state("minecraft:chest", &[("facing", "north"), ("type", "right")]),
        "minecraft:chest",
        Some(items(&half)),
    );
    place(
        &mut world,
        left,
        state("minecraft:chest", &[("facing", "north"), ("type", "left")]),
        "minecraft:chest",
        Some(items(&[])),
    );
    // One full half of 54 slots: floor(0.5 × 14) + 1 = 8, read from either half.
    assert_eq!(container_fill(&mut world, right), 8);
    assert_eq!(container_fill(&mut world, left), 8);
    // `ChestBlock.getContainer(..., false)`: a conductor above either half reads 0.
    world.put(
        BlockPos::new(left.x, left.y + 1, left.z),
        state("minecraft:stone", &[]),
    );
    assert_eq!(container_fill(&mut world, right), 0);
    assert_eq!(container_fill(&mut world, left), 0);
}

/// Records the neighbour updates every block hears.
#[derive(Debug, Default)]
struct Heard(Mutex<Vec<(BlockPos, u32)>>);

impl Heard {
    fn take(&self) -> Vec<(BlockPos, u32)> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl BlockBehaviour for Heard {
    fn neighbor_changed(
        &self,
        _: &mut dyn BlockWorld,
        _: u16,
        pos: BlockPos,
        source_block: u32,
        _: bool,
    ) {
        self.0.lock().unwrap().push((pos, source_block));
    }
}

fn comparator(facing: &str) -> u16 {
    state("minecraft:comparator", &[("facing", facing)])
}

#[test]
fn set_changed_count_replays_output_signal() {
    let heard: &'static Heard = Box::leak(Box::default());
    let mut world = MemoryWorld::with_behaviour(heard);
    let pos = BlockPos::new(4, 64, 4);
    chest(&mut world, pos, &[]);
    let east = BlockPos::new(5, 64, 4);
    world.put(east, comparator("west"));
    ensure(&mut world, pos).unwrap();
    // One `setItem` and two `setChanged`: three comparator updates, from the chest.
    with_live(&mut world, pos, |_, live| {
        let contents = live.contents_mut().unwrap();
        contents.set(0, ItemSlot::from_stack(stack("minecraft:dirt", 1)));
        contents.set_changed();
        contents.set_changed();
    })
    .unwrap();
    let chest_block = block_id(world.state(pos));
    assert_eq!(heard.take(), vec![(east, chest_block); 3]);
    // Nothing counted, nothing replayed.
    commit(&mut world, pos);
    assert!(heard.take().is_empty());
}

#[test]
fn double_chest_commit_first_then_second() {
    let heard: &'static Heard = Box::leak(Box::default());
    let mut world = MemoryWorld::with_behaviour(heard);
    // Facing north: the right half (first, slots 0–26) at x = 5, the left one at x = 4.
    let first = BlockPos::new(5, 64, 4);
    let second = BlockPos::new(4, 64, 4);
    place(
        &mut world,
        first,
        state("minecraft:chest", &[("facing", "north"), ("type", "right")]),
        "minecraft:chest",
        None,
    );
    place(
        &mut world,
        second,
        state("minecraft:chest", &[("facing", "north"), ("type", "left")]),
        "minecraft:chest",
        None,
    );
    let east = BlockPos::new(6, 64, 4);
    let west = BlockPos::new(3, 64, 4);
    world.put(east, comparator("west"));
    world.put(west, comparator("east"));
    ensure(&mut world, first).unwrap();
    ensure(&mut world, second).unwrap();
    // The menu engine writes slot 30 (the second half) and marks the compound changed: the
    // second half counts its `setItem` and both count the `setChanged`.
    let store = &mut world.context().block_entities;
    let mut a = store.take(first).unwrap();
    let mut b = store.take(second).unwrap();
    {
        let mut double = DoubleStorage {
            first: a.contents_mut().unwrap(),
            second: b.contents_mut().unwrap(),
        };
        double.set(30, ItemSlot::from_stack(stack("minecraft:dirt", 1)));
        double.set_changed();
    }
    let store = &mut world.context().block_entities;
    store.put(first, a);
    store.put(second, b);
    // `CompoundContainer` order: the first half commits, then the second.
    commit(&mut world, first);
    commit(&mut world, second);
    let first_block = block_id(world.state(first));
    assert_eq!(
        heard.take(),
        [
            (east, first_block),
            (west, first_block),
            (west, first_block)
        ]
    );
    let (saved, _) = ContainerContents::decode(&world.block_entity(second).unwrap().nbt, 27);
    assert_eq!(saved.get(3).stack(), Some(&stack("minecraft:dirt", 1)));
}

#[test]
fn air_replays_no_output_signal() {
    let heard: &'static Heard = Box::leak(Box::default());
    let mut world = MemoryWorld::with_behaviour(heard);
    let pos = BlockPos::new(4, 64, 4);
    chest(&mut world, pos, &[]);
    world.put(BlockPos::new(5, 64, 4), comparator("west"));
    ensure(&mut world, pos).unwrap();
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::contents_mut)
        .unwrap()
        .set_changed();
    // The block went away behind the store's back: the NBT is still written, no update.
    world.put(pos, 0);
    commit(&mut world, pos);
    assert!(heard.take().is_empty());
    assert_eq!(
        world.block_entity(pos).unwrap().nbt.list(ITEMS),
        Some(&[][..])
    );
}
