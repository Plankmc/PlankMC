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
    // A sign has a block entity the store does not keep.
    place(
        &mut world,
        pos,
        state("minecraft:oak_sign", &[]),
        "minecraft:sign",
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

// =============================================================================================
// M9b: the ticking kinds (design D23)
// =============================================================================================

/// Writes `state` and its block entity with `keys` (no side effects), then marks the chunk
/// saved.
fn place_keys(world: &mut MemoryWorld, pos: BlockPos, state: u16, kind: &str, keys: &Compound) {
    world.put(pos, state);
    let mut entity = BlockEntity::new_at(kind_id(kind), pos.x, pos.y, pos.z).unwrap();
    for (key, value) in keys.iter() {
        entity.nbt.insert(key, value.clone());
    }
    world.put_block_entity(pos, entity);
    world.mark_saved(pos.chunk());
}

/// The live state at `pos`, decoded if needed.
fn live_state(world: &mut MemoryWorld, pos: BlockPos) -> LiveState {
    ensure(world, pos).unwrap();
    world
        .context_ref()
        .block_entities
        .get(pos)
        .unwrap()
        .state
        .clone()
}

/// Counts a `setChanged` on the entry at `pos` and commits it (a full write-through).
fn force_write(world: &mut MemoryWorld, pos: BlockPos) {
    world.context().block_entities.set_changed(pos);
    commit(world, pos);
}

fn nbt(world: &MemoryWorld, pos: BlockPos) -> Compound {
    world.block_entity(pos).unwrap().nbt.clone()
}

fn unsaved(world: &MemoryWorld, pos: BlockPos) -> bool {
    world.chunk(pos.chunk()).unwrap().is_unsaved()
}

#[test]
fn furnace_live_round_trip_int_keys() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 0);
    // M7's Short timers still load (vanilla's `getIntOr` reads any numeric tag).
    let keys = Compound::new()
        .with(
            ITEMS,
            items(&[(0, "minecraft:iron_ore", 1), (2, "minecraft:iron_ingot", 1)]),
        )
        .with("cooking_time_spent", Tag::Short(5))
        .with("cooking_total_time", 200)
        .with("lit_time_remaining", 1595)
        .with("lit_total_time", 1600)
        .with("speed_multiplier", Tag::Float(2.0))
        .with(
            "RecipesUsed",
            Compound::new().with("minecraft:iron_ingot_from_smelting_iron_ore", 2),
        )
        .with("Paper.CookSpeedMultiplier", Tag::Double(1.5));
    for name in ["furnace", "smoker", "blast_furnace"] {
        let block = format!("minecraft:{name}");
        place_keys(&mut world, pos, state(&block, &[]), &block, &keys);
        let LiveState::Furnace(container, furnace) = live_state(&mut world, pos) else {
            panic!("{name}: not a furnace");
        };
        assert_eq!(
            furnace,
            furnace::FurnaceLive {
                cooking_timer: 5,
                cooking_total_time: 200,
                lit_time_remaining: 1595,
                lit_total_time: 1600,
                speed_multiplier: 2.0,
                recipes_used: vec![("minecraft:iron_ingot_from_smelting_iron_ore".into(), 2)],
                cook_speed_multiplier: 1.5,
            },
            "{name}"
        );
        assert_eq!(
            container.contents.get(0).stack(),
            Some(&stack("minecraft:iron_ore", 1))
        );
        assert_eq!(furnace.data_slots(), [1595, 1600, 5, 200]);
        // Written back with Paper's types: Int timers, Float speed, Double multiplier.
        force_write(&mut world, pos);
        let saved = nbt(&world, pos);
        assert_eq!(saved.get("cooking_time_spent"), Some(&Tag::Int(5)));
        assert_eq!(saved.get("cooking_total_time"), Some(&Tag::Int(200)));
        assert_eq!(saved.get("lit_time_remaining"), Some(&Tag::Int(1595)));
        assert_eq!(saved.get("lit_total_time"), Some(&Tag::Int(1600)));
        assert_eq!(saved.get("speed_multiplier"), Some(&Tag::Float(2.0)));
        assert_eq!(
            saved.get("Paper.CookSpeedMultiplier"),
            Some(&Tag::Double(1.5))
        );
        assert_eq!(
            saved
                .compound("RecipesUsed")
                .and_then(|used| used.get("minecraft:iron_ingot_from_smelting_iron_ore")),
            Some(&Tag::Int(2))
        );
        assert_eq!(saved.list(ITEMS).map(<[_]>::len), Some(2));
        assert_eq!(furnace::FurnaceLive::decode(&saved), furnace);
    }
    // Missing keys: zeros, both multipliers 1, nothing used; written back complete.
    let decoded = furnace::FurnaceLive::decode(&Compound::new());
    assert_eq!(decoded, furnace::FurnaceLive::default());
    let mut written = Compound::new();
    decoded.encode(&mut written);
    assert_eq!(
        written.get("RecipesUsed"),
        Some(&Tag::Compound(Compound::new()))
    );
    assert_eq!(
        written.get("Paper.CookSpeedMultiplier"),
        Some(&Tag::Double(1.0))
    );
}

#[test]
fn brewing_live_round_trip() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 0);
    let block = state("minecraft:brewing_stand", &[]);
    let keys = Compound::new()
        .with(
            ITEMS,
            items(&[(0, "minecraft:potion", 1), (3, "minecraft:nether_wart", 1)]),
        )
        .with("BrewTime", 396)
        .with("Fuel", Tag::Byte(19))
        .with("total_brew_time", 400)
        .with("total_fuel", 20)
        .with("speed_multiplier", Tag::Float(1.0));
    place_keys(&mut world, pos, block, "minecraft:brewing_stand", &keys);
    let LiveState::Brewing(container, brewing) = live_state(&mut world, pos) else {
        panic!("not a brewing stand");
    };
    assert_eq!(
        (
            brewing.brew_time,
            brewing.fuel,
            brewing.total_brew_time,
            brewing.total_fuel
        ),
        (396, 19, 400, 20)
    );
    // A running brew remembers its reagent.
    assert_eq!(
        brewing.ingredient,
        Some(ItemId::from_name("minecraft:nether_wart").unwrap())
    );
    assert_eq!(container.contents.size(), 5);
    assert_eq!(brewing.data_slots(), [396, 19, 400, 20]);
    force_write(&mut world, pos);
    let saved = nbt(&world, pos);
    for (key, value) in [
        ("BrewTime", 396),
        ("Fuel", 19),
        ("total_brew_time", 400),
        ("total_fuel", 20),
    ] {
        assert_eq!(saved.get(key), Some(&Tag::Int(value)), "{key}");
    }
    assert_eq!(saved.get("speed_multiplier"), Some(&Tag::Float(1.0)));
    // Missing totals load as 400 and 20; no brew, no reagent.
    let bare = brewing::BrewingLive::decode(&Compound::new());
    assert_eq!((bare.total_brew_time, bare.total_fuel), (400, 20));
    assert_eq!(bare.ingredient, None);
    // A fresh stand shows zeros.
    assert_eq!(brewing::BrewingLive::default().data_slots(), [0; 4]);
}

#[test]
fn campfire_live_round_trip() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 0);
    let keys = Compound::new()
        .with(
            ITEMS,
            items(&[(0, "minecraft:beef", 1), (2, "minecraft:mutton", 1)]),
        )
        .with("CookingTimes", Tag::IntArray(vec![600, 12, 3]))
        .with(
            "CookingTotalTimes",
            Tag::IntArray(vec![600, 600, 600, 600, 99]),
        )
        .with("Paper.StopCooking", Tag::ByteArray(vec![0, 1, 0, 0]));
    for name in ["campfire", "soul_campfire"] {
        let block = format!("minecraft:{name}");
        place_keys(
            &mut world,
            pos,
            state(&block, &[]),
            "minecraft:campfire",
            &keys,
        );
        let LiveState::Campfire(campfire) = live_state(&mut world, pos) else {
            panic!("{name}: not a campfire");
        };
        assert_eq!(campfire.items.len(), 4);
        assert_eq!(
            campfire.items[2].stack(),
            Some(&stack("minecraft:mutton", 1))
        );
        // Short arrays fill the first slots, long ones keep four.
        assert_eq!(campfire.cooking_progress, [600, 12, 3, 0]);
        assert_eq!(campfire.cooking_total, [600; 4]);
        assert_eq!(campfire.stop_cooking, [false, true, false, false]);
        force_write(&mut world, pos);
        let saved = nbt(&world, pos);
        assert_eq!(saved.int_array("CookingTimes"), Some(&[600, 12, 3, 0][..]));
        assert_eq!(saved.int_array("CookingTotalTimes"), Some(&[600; 4][..]));
        assert_eq!(
            saved.byte_array("Paper.StopCooking"),
            Some(&[0, 1, 0, 0][..])
        );
        assert_eq!(saved.list(ITEMS).map(<[_]>::len), Some(2));
        // A campfire is no container.
        assert!(
            world
                .context_ref()
                .block_entities
                .get(pos)
                .unwrap()
                .contents()
                .is_none()
        );
    }
    // Paper's key is always written, the items even when empty.
    let mut written = Compound::new();
    campfire::CampfireLive::decode(&Compound::new())
        .encode(&mut written)
        .unwrap();
    assert_eq!(written.byte_array("Paper.StopCooking"), Some(&[0; 4][..]));
    assert_eq!(written.list(ITEMS), Some(&[][..]));
}

#[test]
fn hopper_live_round_trip() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 0);
    let block = state("minecraft:hopper", &[]);
    let keys = Compound::new()
        .with(ITEMS, items(&[(4, "minecraft:dirt", 3)]))
        .with("TransferCooldown", 7);
    place_keys(&mut world, pos, block, "minecraft:hopper", &keys);
    let LiveState::Hopper(container, hopper) = live_state(&mut world, pos) else {
        panic!("not a hopper");
    };
    assert_eq!(hopper.cooldown, 7);
    assert_eq!(
        container.contents.get(4).stack(),
        Some(&stack("minecraft:dirt", 3))
    );
    // A hopper's `setItem` counts no `setChanged`.
    let mut slots = container.contents.clone();
    slots.set(0, ItemSlot::from_stack(stack("minecraft:stone", 1)));
    assert_eq!(slots.changes(), 0);
    force_write(&mut world, pos);
    assert_eq!(nbt(&world, pos).get("TransferCooldown"), Some(&Tag::Int(7)));
    // A compound without the key: -1, like a fresh hopper.
    assert_eq!(hopper::HopperLive::decode(&Compound::new()).cooldown, -1);
    assert_eq!(hopper::HopperLive::default().cooldown, -1);
    // Comparators read its live slots.
    assert_eq!(container_fill(&mut world, pos), 1);
}

#[test]
fn placement_defaults_match_paper() {
    use crate::blocks::families::block_entity::default_fields;
    let empty = || Tag::List(Vec::new());
    let components = || Tag::Compound(Compound::new());
    // Spike S2 (keys and types at placement, without `id`, `x`, `y`, `z`).
    let furnace = Compound::new()
        .with("Items", empty())
        .with("Paper.CookSpeedMultiplier", Tag::Double(1.0))
        .with("RecipesUsed", Compound::new())
        .with("components", components())
        .with("cooking_time_spent", 0)
        .with("cooking_total_time", 0)
        .with("lit_time_remaining", 0)
        .with("lit_total_time", 0)
        .with("speed_multiplier", Tag::Float(1.0));
    for name in ["furnace", "smoker", "blast_furnace"] {
        let fields = default_fields(kind_id(&format!("minecraft:{name}")));
        assert_eq!(fields, furnace, "{name}");
    }
    // Spike S4.
    let brewing = Compound::new()
        .with("BrewTime", 0)
        .with("Fuel", 0)
        .with("Items", empty())
        .with("components", components())
        .with("speed_multiplier", Tag::Float(1.0))
        .with("total_brew_time", 0)
        .with("total_fuel", 0);
    assert_eq!(default_fields(kind_id("minecraft:brewing_stand")), brewing);
    // Spike S3.
    let campfire = Compound::new()
        .with("CookingTimes", Tag::IntArray(vec![0; 4]))
        .with("CookingTotalTimes", Tag::IntArray(vec![0; 4]))
        .with("Items", empty())
        .with("Paper.StopCooking", Tag::ByteArray(vec![0; 4]))
        .with("components", components());
    assert_eq!(default_fields(kind_id("minecraft:campfire")), campfire);
    // Spike S1.
    let hopper = Compound::new()
        .with("Items", empty())
        .with("TransferCooldown", -1)
        .with("components", components());
    assert_eq!(default_fields(kind_id("minecraft:hopper")), hopper);
    // The M12 world lab (a debug world's shelves): `Items` even when empty and the alignment.
    let shelf = Compound::new()
        .with("Items", empty())
        .with("align_items_to_bottom", Tag::Byte(0))
        .with("components", components());
    assert_eq!(default_fields(kind_id("minecraft:shelf")), shelf);
    // Potent sulfur saves its countdown even when none runs, in 26.3 and 26.4.
    let sulfur = Compound::new()
        .with("components", components())
        .with("countdown", -1);
    assert_eq!(default_fields(kind_id("minecraft:potent_sulfur")), sulfur);
    // The same through placement; a fresh entry decodes to the fresh keys.
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(1, 64, 1);
    assert!(world.set_block_default(pos, state("minecraft:smoker", &[]), UpdateFlags::ALL));
    let mut saved = nbt(&world, pos);
    for key in ["id", "x", "y", "z"] {
        assert!(saved.remove(key).is_some(), "{key}");
    }
    assert_eq!(saved, furnace);
    let LiveState::Furnace(_, keys) = live_state(&mut world, pos) else {
        panic!("not a furnace");
    };
    assert_eq!(keys, furnace::FurnaceLive::default());
}

/// The dirty rule (D23, spike S2): a ticker that only changed its keys writes them through
/// quietly; the chunk keeps its saved state and the live entry its generation.
#[test]
fn quiet_write_keeps_chunk_saved() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(3, 64, 3);
    place_keys(
        &mut world,
        pos,
        state("minecraft:furnace", &[]),
        "minecraft:furnace",
        &Compound::new(),
    );
    let generation = ensure(&mut world, pos).unwrap();
    with_live_ticking(&mut world, pos, |_, live| {
        if let LiveState::Furnace(_, keys) = &mut live.state {
            keys.cooking_timer = 5;
            keys.lit_time_remaining = 1599;
        }
    })
    .unwrap();
    let saved = nbt(&world, pos);
    assert_eq!(saved.get("cooking_time_spent"), Some(&Tag::Int(5)));
    assert_eq!(saved.get("lit_time_remaining"), Some(&Tag::Int(1599)));
    assert!(!unsaved(&world, pos));
    assert_eq!(
        world.context_ref().block_entities.generation(pos),
        Some(generation)
    );
    // A tick that changes nothing writes nothing.
    with_live_ticking(&mut world, pos, |_, _| {}).unwrap();
    assert!(!unsaved(&world, pos));
    // A hopper's cooldown ticks quietly too.
    let hopper = BlockPos::new(5, 64, 3);
    place_keys(
        &mut world,
        hopper,
        state("minecraft:hopper", &[]),
        "minecraft:hopper",
        &Compound::new().with("TransferCooldown", 8),
    );
    with_live_ticking(&mut world, hopper, |world, live| {
        if let LiveState::Hopper(_, keys) = &mut live.state {
            keys.cooldown -= 1;
            keys.ticked_game_time = world.game_time();
        }
    })
    .unwrap();
    assert_eq!(
        nbt(&world, hopper).get("TransferCooldown"),
        Some(&Tag::Int(7))
    );
    assert!(!unsaved(&world, hopper));
    // A tick that counted a `setChanged` makes the chunk unsaved.
    with_live_ticking(&mut world, pos, |_, live| {
        if let LiveState::Furnace(container, keys) = &mut live.state {
            keys.cooking_timer = 0;
            container.contents.set_changed();
        }
    })
    .unwrap();
    assert!(unsaved(&world, pos));
    assert_eq!(
        nbt(&world, pos).get("cooking_time_spent"),
        Some(&Tag::Int(0))
    );
    assert_eq!(
        world.context_ref().block_entities.generation(pos),
        Some(generation)
    );
    // Nothing is live where no block entity is.
    assert!(with_live_ticking(&mut world, BlockPos::new(9, 64, 9), |_, _| ()).is_none());
}

/// Brewing stands and campfires call the real `setChanged` while they work: the chunk becomes
/// unsaved and the comparators hear each call at the commit.
#[test]
fn set_changed_marks_unsaved_and_replays() {
    let heard: &'static Heard = Box::leak(Box::default());
    let mut world = MemoryWorld::with_behaviour(heard);
    let campfire = BlockPos::new(4, 64, 4);
    let east = BlockPos::new(5, 64, 4);
    place_keys(
        &mut world,
        campfire,
        state("minecraft:campfire", &[]),
        "minecraft:campfire",
        &Compound::new(),
    );
    world.put(east, comparator("west"));
    world.mark_saved(campfire.chunk());
    with_live_ticking(&mut world, campfire, |world, live| {
        if let LiveState::Campfire(keys) = &mut live.state {
            keys.cooking_progress[0] += 1;
        }
        // The entry is lent out: the store counts the call for its position.
        world.context().block_entities.set_changed(campfire);
    })
    .unwrap();
    let campfire_block = block_id(world.state(campfire));
    assert_eq!(heard.take(), vec![(east, campfire_block)]);
    assert!(unsaved(&world, campfire));
    assert_eq!(
        nbt(&world, campfire).int_array("CookingTimes"),
        Some(&[1, 0, 0, 0][..])
    );
    // Counted once, replayed once.
    commit(&mut world, campfire);
    assert!(heard.take().is_empty());
    // A brewing stand counts on its slots.
    let stand = BlockPos::new(4, 64, 8);
    let stand_east = BlockPos::new(5, 64, 8);
    place_keys(
        &mut world,
        stand,
        state("minecraft:brewing_stand", &[]),
        "minecraft:brewing_stand",
        &Compound::new(),
    );
    world.put(stand_east, comparator("west"));
    world.mark_saved(stand.chunk());
    with_live_ticking(&mut world, stand, |_, live| {
        if let LiveState::Brewing(container, keys) = &mut live.state {
            keys.brew_time = 399;
            container.contents.set_changed();
            container.contents.set_changed();
        }
    })
    .unwrap();
    let stand_block = block_id(world.state(stand));
    assert_eq!(heard.take(), vec![(stand_east, stand_block); 2]);
    assert!(unsaved(&world, stand));
    assert_eq!(nbt(&world, stand).get("BrewTime"), Some(&Tag::Int(399)));
    // A pending count is forgotten with its entry.
    world.context().block_entities.set_changed(campfire);
    world.block_entity_mut(campfire).unwrap();
    ensure(&mut world, campfire).unwrap();
    commit(&mut world, campfire);
    assert!(heard.take().is_empty());
}

/// The furnace's keys at `pos`.
fn furnace_keys(world: &MemoryWorld, pos: BlockPos) -> furnace::FurnaceLive {
    match &world.context_ref().block_entities.get(pos).unwrap().state {
        LiveState::Furnace(_, keys) => keys.clone(),
        _ => panic!("not a furnace"),
    }
}

/// Sets the furnace's timer (and a total the rule must replace).
fn set_timer(world: &mut MemoryWorld, pos: BlockPos, timer: i32) {
    if let Some(LiveState::Furnace(_, keys)) = world
        .context()
        .block_entities
        .get_mut(pos)
        .map(|live| &mut live.state)
    {
        keys.cooking_timer = timer;
        keys.cooking_total_time = 1;
    }
}

/// Lends the furnace at `pos` kind-aware to `write` (a menu's writes) and returns the
/// `setChanged` count, then commits.
fn lend(world: &mut MemoryWorld, pos: BlockPos, write: impl FnOnce(&mut LiveStorage<'_>)) -> u32 {
    with_live(world, pos, |_, live| {
        let mut storage = live.storage().unwrap();
        write(&mut storage);
        live.contents().unwrap().changes()
    })
    .unwrap()
}

/// D23's kind-aware lending: every writer of a furnace's slots applies the slot-0 rule.
#[test]
#[allow(clippy::too_many_lines, reason = "one scenario per writer")]
fn furnace_slot0_rule_for_every_writer() {
    use crate::container::insert;
    use crate::recipe::model::RecipeType;
    use crate::world::Direction;

    let heard: &'static Heard = Box::leak(Box::default());
    let mut world = MemoryWorld::with_behaviour(heard);
    let pos = BlockPos::new(4, 64, 4);
    let east = BlockPos::new(5, 64, 4);
    place_keys(
        &mut world,
        pos,
        state("minecraft:furnace", &[]),
        "minecraft:furnace",
        &Compound::new(),
    );
    world.put(east, comparator("west"));
    ensure(&mut world, pos).unwrap();
    let slot = |name: &str, count: i32| ItemSlot::from_stack(stack(name, count));
    let timer_and_total = |world: &MemoryWorld| {
        let keys = furnace_keys(world, pos);
        (keys.cooking_timer, keys.cooking_total_time)
    };

    // 1. The menu's writer: the kind-aware storage. A new input: the total for its recipe
    // (200), timer 0, one `setChanged`.
    set_timer(&mut world, pos, 50);
    assert_eq!(
        lend(&mut world, pos, |s| s.set(0, slot("minecraft:iron_ore", 2))),
        1
    );
    assert_eq!(timer_and_total(&world), (0, 200));
    assert_eq!(heard.take().len(), 1);
    // The same item again (another count): nothing.
    set_timer(&mut world, pos, 50);
    assert_eq!(
        lend(&mut world, pos, |s| s.set(0, slot("minecraft:iron_ore", 1))),
        0
    );
    assert_eq!(timer_and_total(&world), (50, 1));
    // The fuel slot's `setItem` counts nothing; a removal counts one.
    assert_eq!(
        lend(&mut world, pos, |s| s.set(1, slot("minecraft:coal", 3))),
        0
    );
    assert_eq!(
        lend(&mut world, pos, |s| s
            .remove_item(1, slot("minecraft:coal", 2))),
        1
    );
    assert_eq!(timer_and_total(&world), (50, 1));
    // Another item, or the input taken away: the rule (no recipe: 200).
    assert_eq!(
        lend(&mut world, pos, |s| s.set(0, slot("minecraft:raw_iron", 1))),
        1
    );
    assert_eq!(timer_and_total(&world), (0, 200));
    set_timer(&mut world, pos, 50);
    assert_eq!(lend(&mut world, pos, |s| s.set(0, ItemSlot::Empty)), 1);
    assert_eq!(timer_and_total(&world), (0, 200));
    heard.take();

    // The total uses the current speed, then Paper's multiplier, rounded up each time.
    let mut keys = furnace::FurnaceLive {
        speed_multiplier: 2.0,
        ..furnace::FurnaceLive::default()
    };
    let beef = stack("minecraft:beef", 1);
    assert_eq!(keys.total_cook_time(RecipeType::Smoking, &beef), 100);
    let stone = stack("minecraft:stone", 1);
    assert_eq!(keys.total_cook_time(RecipeType::Smoking, &stone), 200);
    keys.speed_multiplier = 3.0;
    keys.cook_speed_multiplier = 2.0;
    let ore = stack("minecraft:iron_ore", 1);
    assert_eq!(keys.total_cook_time(RecipeType::Smelting, &ore), 34);
    assert_eq!(
        furnace::recipe_type(kind_id("minecraft:blast_furnace")),
        RecipeType::Blasting
    );

    // 2. Hoppers, droppers and crafters: the insertion into the empty input applies the rule;
    // only the insertion's own `setChanged` is heard (Paper suppresses the rule's).
    set_timer(&mut world, pos, 50);
    let left = insert::insert(
        &mut world,
        pos,
        Direction::Up,
        stack("minecraft:iron_ore", 1),
    );
    assert!(left.is_empty());
    assert_eq!(timer_and_total(&world), (0, 200));
    assert_eq!(heard.take().len(), 1);
    assert_eq!(
        nbt(&world, pos).get("cooking_total_time"),
        Some(&Tag::Int(200))
    );
    // A merge into the input is no `setItem`: the timer runs on.
    set_timer(&mut world, pos, 30);
    let left = insert::insert(
        &mut world,
        pos,
        Direction::Up,
        stack("minecraft:iron_ore", 1),
    );
    assert!(left.is_empty());
    assert_eq!(timer_and_total(&world), (30, 1));
    assert_eq!(
        contents(&world, pos).get(0).stack(),
        Some(&stack("minecraft:iron_ore", 2))
    );
    // The side feeds the fuel slot and leaves the timer alone.
    let left = insert::insert(&mut world, pos, Direction::East, stack("minecraft:coal", 1));
    assert!(left.is_empty());
    assert_eq!(timer_and_total(&world), (30, 1));
    // Two coal were left by the menu's writes above.
    assert_eq!(
        contents(&world, pos).get(1).stack(),
        Some(&stack("minecraft:coal", 3))
    );
}
