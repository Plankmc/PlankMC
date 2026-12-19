//! Brewing stands (M9b design D23, D28; structs and codecs package BE, the tick package BR):
//! the live state (`BrewTime`, `Fuel`, `total_brew_time`, `total_fuel`, `speed_multiplier`),
//! the menu's data slots and the ticker of GR §1.12 ([`ticker`]).
//!
//! # Keys and types (spike S4)
//!
//! `BrewTime`, `Fuel`, `total_brew_time` and `total_fuel` are Int, `speed_multiplier` a Float.
//! A fresh stand writes 0 for every count (its fields start at 0); a compound without the two
//! totals loads them as 400 and 20 (`loadAdditional`'s defaults). The reagent a running brew
//! started with is not saved: loading a stand with a brew time takes the item in slot 3. The
//! bottles the ticker last wrote to the block state are not saved either: the first tick after
//! a decode writes them again.
//!
//! The slots (`Items`) belong to the store's container part; a brewing stand's `setItem` is
//! the base container's (one `setChanged`), so it is lent as plain contents. The slot rules
//! hoppers obey are in `container::faces`, the menu's in `menu::brewing`.
//!
//! # The tick (D28, spike S4)
//!
//! [`tick`] is `serverTick` with Paper's changes, in vanilla's order:
//!
//! 1. **Refuel**: with no fuel left and a `brewing_fuel` item in slot 4, its uses and speed
//!    (the `brewing_fuel` providers evaluated with the stand's block state, D37: blaze powder
//!    gives 20 uses at speed 1) become the fuel, the total fuel and the speed; one item is used
//!    up, its crafting remainder replacing an emptied stack or else dropped at the block.
//!    Paper uses no item up when it gives no uses. One `setChanged`.
//! 2. **Brewable**: the reagent (slot 3) is in the `brewing_reagent` property set and some
//!    bottle (slots 0–2) has a brewing recipe with it.
//! 3. **While brewing** (brew time above 0): the time drops by 1; at 0, if still brewable, the
//!    brew: every bottle with a recipe becomes its output, the reagent shrinks (its remainder
//!    replaces an emptied stack or is dropped) and level event 1035 plays. Otherwise a stand
//!    that is no longer brewable, or whose reagent is another item than the one the brew
//!    started with, stops (time 0). One `setChanged` either way. The brew itself does not
//!    check the reagent: one swapped in during the last tick is used.
//! 4. **Else**, brewable with fuel left: the brew starts: fuel −1, time ⌈400 / speed⌉ (speed 1
//!    when not positive), the total brew time the same, the reagent remembered. One
//!    `setChanged`.
//! 5. **Bottles**: when the occupancy of slots 0–2 differs from the last tick's,
//!    `has_bottle_0..2` are written with flags 2 (vanilla's `lastPotionCount`).
//!
//! The ticker ([`ticker`]) runs the tick on the live entry (item drops and level event 1035
//! go out during it, as vanilla spawns and plays them), commits its `setChanged` calls (the
//! chunk becomes unsaved on every brewing tick, D23's amendment, and comparators hear each
//! call), then writes the bottles: vanilla's `setChanged` calls come before its `setBlock`.
//! A tick that only learnt the bottles writes through quietly.

use plank_items::{ItemId, ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::{LiveState, numeric_float, numeric_int};
use crate::blocks::families::state::with_bool;
use crate::container::block_entity::ContainerContents;
use crate::container::insert::set_quietly;
use crate::loot::drops::scatter;
use crate::loot::random::RandomSource;
use crate::menu::Storage;
use crate::recipe::brewing::{assemble, find, is_reagent};
use crate::recipe::matching::crafting_remainder;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;

/// Number of slots: 0–2 bottles, 3 reagent, 4 fuel.
pub const SLOTS: usize = 5;
/// The number of bottle slots (0, 1, 2).
pub const BOTTLE_SLOTS: usize = 3;
/// The reagent slot.
pub const REAGENT_SLOT: usize = 3;
/// The fuel slot.
pub const FUEL_SLOT: usize = 4;
/// The brew time at speed 1 (`BREWING_TIME_SECONDS` × 20).
pub const BREW_TICKS: f32 = 400.0;
/// The level event of a finished brew.
pub const LEVEL_EVENT_BREWED: i32 = 1035;
/// The block state properties of the three bottles.
pub const HAS_BOTTLE: [&str; BOTTLE_SLOTS] = ["has_bottle_0", "has_bottle_1", "has_bottle_2"];

/// `BrewTime`.
pub const BREW_TIME: &str = "BrewTime";
/// `Fuel`.
pub const FUEL: &str = "Fuel";
/// `total_brew_time`.
pub const TOTAL_BREW_TIME: &str = "total_brew_time";
/// `total_fuel`.
pub const TOTAL_FUEL: &str = "total_fuel";
/// `speed_multiplier`.
pub const SPEED_MULTIPLIER: &str = "speed_multiplier";
/// `total_brew_time` of a compound that lacks it.
pub const LOADED_TOTAL_BREW_TIME: i32 = 400;
/// `total_fuel` of a compound that lacks it.
pub const LOADED_TOTAL_FUEL: i32 = 20;

/// A brewing stand's own live keys (the store's [`super::LiveState::Brewing`] keeps them
/// beside the five slots).
#[derive(Debug, Clone, PartialEq)]
pub struct BrewingLive {
    /// `BrewTime`: ticks left of the running brew (0 when none).
    pub brew_time: i32,
    /// `Fuel`: uses left.
    pub fuel: i32,
    /// `total_brew_time`.
    pub total_brew_time: i32,
    /// `total_fuel`.
    pub total_fuel: i32,
    /// `speed_multiplier` (the last fuel's).
    pub speed_multiplier: f32,
    /// The reagent the running brew started with (`ingredient`, not saved).
    pub ingredient: Option<ItemId>,
    /// The bottle slots' occupancy the ticker last wrote to the block (`lastPotionCount`, not
    /// saved; `None` until the first tick, which always writes it).
    pub last_bottles: Option<[bool; BOTTLE_SLOTS]>,
}

impl Default for BrewingLive {
    /// A fresh brewing stand: every count 0, speed 1.
    fn default() -> Self {
        Self {
            brew_time: 0,
            fuel: 0,
            total_brew_time: 0,
            total_fuel: 0,
            speed_multiplier: 1.0,
            ingredient: None,
            last_bottles: None,
        }
    }
}

impl BrewingLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional`): numeric
    /// tags of any type are read like vanilla's `getIntOr`; a missing total is 400 (brew) or
    /// 20 (fuel). The running brew's reagent is set by the store from slot 3.
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            brew_time: numeric_int(nbt, BREW_TIME).unwrap_or(0),
            fuel: numeric_int(nbt, FUEL).unwrap_or(0),
            total_brew_time: numeric_int(nbt, TOTAL_BREW_TIME).unwrap_or(LOADED_TOTAL_BREW_TIME),
            total_fuel: numeric_int(nbt, TOTAL_FUEL).unwrap_or(LOADED_TOTAL_FUEL),
            speed_multiplier: numeric_float(nbt, SPEED_MULTIPLIER).unwrap_or(1.0),
            ingredient: None,
            last_bottles: None,
        }
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional`, without `Items`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(BREW_TIME, Tag::Int(self.brew_time));
        nbt.insert(TOTAL_BREW_TIME, Tag::Int(self.total_brew_time));
        nbt.insert(FUEL, Tag::Int(self.fuel));
        nbt.insert(TOTAL_FUEL, Tag::Int(self.total_fuel));
        nbt.insert(SPEED_MULTIPLIER, Tag::Float(self.speed_multiplier));
    }

    /// The menu's data slots (`dataAccess`): 0 brew time, 1 fuel, 2 total brew time, 3 total
    /// fuel (spike S4).
    pub const fn data_slots(&self) -> [i32; 4] {
        [
            self.brew_time,
            self.fuel,
            self.total_brew_time,
            self.total_fuel,
        ]
    }
}

/// What one [`tick`] did besides changing the slots and the keys.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TickOutcome {
    /// The `setChanged` calls (refuel, then the brew's), each one comparator update.
    pub set_changed: u32,
    /// Remainders dropped at the block (`Containers.dropItemStack`), in order: the fuel's,
    /// then the reagent's.
    pub drops: Vec<ItemStack>,
    /// A brew finished: level event 1035, after the drops.
    pub brewed: bool,
    /// The bottles to write as `has_bottle_0..2` (their occupancy changed since the last
    /// tick).
    pub bottles: Option<[bool; BOTTLE_SLOTS]>,
}

/// `(int) Math.ceil(float)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) double saturates like Rust's cast"
)]
fn ceil_f32(value: f32) -> i32 {
    f64::from(value).ceil() as i32
}

/// The brew time of a fuel of `speed` (`(int) Math.ceil(400F / speed)`, speed 1 when not
/// positive).
pub fn brew_time_for(speed: f32) -> i32 {
    let speed = if speed > 0.0 { speed } else { 1.0 };
    ceil_f32(BREW_TICKS / speed)
}

/// One item of `stack` (slot `index`) used up: its crafting remainder replaces an emptied
/// stack, or is dropped when some is left. Written without a `setChanged`.
fn use_one(
    contents: &mut ContainerContents,
    index: usize,
    stack: &ItemStack,
    drops: &mut Vec<ItemStack>,
) {
    let mut left = stack.clone();
    left.shrink(1);
    let new = match crafting_remainder(stack.item()) {
        Some(remainder) if left.is_empty() => remainder,
        Some(remainder) => {
            drops.push(remainder);
            left
        }
        None => left,
    };
    set_quietly(contents, index, ItemSlot::from_stack(new));
}

/// `isBrewable`: the reagent is a brewing reagent and some bottle has a recipe with it.
/// Locked slots take part in nothing.
pub fn is_brewable(contents: &ContainerContents) -> bool {
    let Some(reagent) = contents.get(REAGENT_SLOT).stack() else {
        return false;
    };
    is_reagent(reagent)
        && (0..BOTTLE_SLOTS).any(|i| {
            contents
                .get(i)
                .stack()
                .is_some_and(|bottle| find(bottle, reagent).is_some())
        })
}

/// `doBrew`: every bottle with a recipe becomes its output, then the reagent is used up.
fn brew(contents: &mut ContainerContents, drops: &mut Vec<ItemStack>) {
    let Some(reagent) = contents.get(REAGENT_SLOT).stack().cloned() else {
        return;
    };
    for i in 0..BOTTLE_SLOTS {
        if let Some(recipe) = contents
            .get(i)
            .stack()
            .and_then(|bottle| find(bottle, &reagent))
        {
            set_quietly(contents, i, ItemSlot::from_stack(assemble(recipe)));
        }
    }
    use_one(contents, REAGENT_SLOT, &reagent, drops);
}

/// The occupancy of the bottle slots (`getPotionBits`; a locked slot is occupied).
fn bottles(contents: &ContainerContents) -> [bool; BOTTLE_SLOTS] {
    std::array::from_fn(|i| !contents.get(i).is_empty())
}

/// One brewing stand tick (`serverTick` with Paper's changes; see the module documentation)
/// over the slots and keys of a stand whose block is `state`; `random` is the level random its
/// fuel providers read. Slots are written without counting a `setChanged`: the outcome counts
/// vanilla's calls.
pub fn tick(
    contents: &mut ContainerContents,
    keys: &mut BrewingLive,
    state: u16,
    random: &mut dyn RandomSource,
) -> TickOutcome {
    let mut outcome = TickOutcome::default();
    if keys.fuel <= 0
        && let Some(fuel) = contents.get(FUEL_SLOT).stack().cloned()
        && let Some((uses, speed)) = crate::providers::brewing_fuel(&fuel, state, random)
    {
        keys.fuel = uses;
        keys.total_fuel = uses;
        keys.speed_multiplier = speed;
        // Paper's fuel event: an item worth no uses is not used up.
        if uses > 0 {
            use_one(contents, FUEL_SLOT, &fuel, &mut outcome.drops);
        }
        outcome.set_changed += 1;
    }
    let brewable = is_brewable(contents);
    let reagent = contents.get(REAGENT_SLOT).stack().map(ItemStack::item);
    if keys.brew_time > 0 {
        keys.brew_time -= 1;
        if keys.brew_time == 0 && brewable {
            brew(contents, &mut outcome.drops);
            outcome.brewed = true;
        } else if !brewable || reagent != keys.ingredient {
            keys.brew_time = 0;
        }
        outcome.set_changed += 1;
    } else if brewable && keys.fuel > 0 {
        keys.fuel -= 1;
        keys.brew_time = brew_time_for(keys.speed_multiplier);
        keys.total_brew_time = keys.brew_time;
        keys.ingredient = reagent;
        outcome.set_changed += 1;
    }
    let now = bottles(contents);
    if keys.last_bottles != Some(now) {
        keys.last_bottles = Some(now);
        outcome.bottles = Some(now);
    }
    outcome
}

/// The ticker of brewing stands (see the module documentation): the tick on the live entry
/// with its drops and level event, the commit of its `setChanged` calls (or a quiet
/// write-through), then `has_bottle_0..2` with flags 2 when the bottles changed.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    let outcome = super::with_live_ticking(world, pos, |world, live| {
        let LiveState::Brewing(container, keys) = &mut live.state else {
            return None;
        };
        let context = world.context();
        let outcome = tick(&mut container.contents, keys, state, &mut context.random);
        for _ in 0..outcome.set_changed {
            container.contents.set_changed();
        }
        let mut events = Vec::new();
        for stack in outcome.drops.iter().cloned() {
            scatter(&mut context.random, &mut events, pos, stack);
        }
        for event in events {
            context.events.push(event);
        }
        if outcome.brewed {
            context.events.push(WorldEvent::LevelEvent {
                event: LEVEL_EVENT_BREWED,
                pos,
                data: 0,
                global: false,
                except: None,
            });
        }
        Some(outcome)
    })
    .flatten();
    let Some(bottles) = outcome.and_then(|outcome| outcome.bottles) else {
        return;
    };
    let written = HAS_BOTTLE
        .iter()
        .zip(bottles)
        .fold(state, |state, (name, has)| with_bool(state, name, has));
    if written != world.state(pos) {
        world.set_block_default(pos, written, UpdateFlags::CLIENTS);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::components::potion::PotionContents;
    use plank_items::components::records::{BrewingFuel, ResolvableFloat, ResolvableInt};
    use plank_items::registry::Ref;
    use plank_items::{ComponentType, ComponentValue};

    use super::*;
    use crate::block_entity::{ensure, with_live};
    use crate::blocks::families::state::get_bool;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;
    use crate::world::updater::UpdateListener;
    use crate::world::{UPDATE_SHAPE_ORDER, relative};

    /// S4's stand.
    const BS: BlockPos = BlockPos::new(2, -60, 0);

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).expect(name),
            count,
        )
    }

    /// One `minecraft:{item}` whose base potion is `minecraft:{potion}`.
    fn potion(item: &str, potion: &str) -> ItemStack {
        let mut stack = stack(item, 1);
        stack.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(PotionContents {
                potion: Some(Ref::from_name(&format!("minecraft:{potion}")).expect(potion)),
                ..PotionContents::default()
            })),
        );
        stack
    }

    fn water() -> ItemStack {
        potion("potion", "water")
    }

    /// A brewing fuel item worth `uses` at `speed` (a `brewing_fuel` component on a stick).
    fn fuel_item(uses: i32, speed: f32, count: i32) -> ItemStack {
        let mut fuel = stack("stick", count);
        fuel.set(
            ComponentType::BREWING_FUEL,
            ComponentValue::BrewingFuel(Arc::new(BrewingFuel {
                uses: ResolvableInt::Constant(uses),
                speed_multiplier: ResolvableFloat::Constant(speed),
            })),
        );
        fuel
    }

    /// A brewing stand placed with flags 3 (its fresh block entity), the chunk saved.
    fn place(world: &mut MemoryWorld, pos: BlockPos) {
        let state = plank_data::blocks::default_state("minecraft:brewing_stand").unwrap();
        world.set_block_default(pos, state, UpdateFlags::ALL);
        ensure(world, pos).unwrap();
        world.mark_saved(pos.chunk());
    }

    /// `setItem` between ticks (a command's `item replace`): one `setChanged`, committed.
    fn put(world: &mut MemoryWorld, pos: BlockPos, index: usize, stack: ItemStack) {
        with_live(world, pos, |_, live| {
            live.storage()
                .unwrap()
                .set(index, ItemSlot::from_stack(stack));
        })
        .unwrap();
    }

    /// S4's filling: three water bottles, `reagent`, then blaze powder.
    fn fill(world: &mut MemoryWorld, pos: BlockPos, reagent: &str) {
        for i in 0..BOTTLE_SLOTS {
            put(world, pos, i, water());
        }
        put(world, pos, REAGENT_SLOT, stack(reagent, 1));
        put(world, pos, FUEL_SLOT, stack("blaze_powder", 1));
    }

    fn entry(world: &MemoryWorld, pos: BlockPos) -> (&ContainerContents, &BrewingLive) {
        match world
            .context_ref()
            .block_entities
            .get(pos)
            .map(|l| &l.state)
        {
            Some(LiveState::Brewing(container, keys)) => (&container.contents, keys),
            other => panic!("not a brewing stand: {other:?}"),
        }
    }

    fn keys(world: &MemoryWorld, pos: BlockPos) -> BrewingLive {
        entry(world, pos).1.clone()
    }

    fn keys_mut(world: &mut MemoryWorld, pos: BlockPos) -> &mut BrewingLive {
        match world
            .context()
            .block_entities
            .get_mut(pos)
            .map(|l| &mut l.state)
        {
            Some(LiveState::Brewing(_, keys)) => keys,
            _ => panic!("not a brewing stand"),
        }
    }

    fn data(world: &MemoryWorld, pos: BlockPos) -> [i32; 4] {
        entry(world, pos).1.data_slots()
    }

    fn item(world: &MemoryWorld, pos: BlockPos, index: usize) -> ItemStack {
        entry(world, pos)
            .0
            .get(index)
            .stack()
            .cloned()
            .unwrap_or_default()
    }

    fn has_bottles(world: &MemoryWorld, pos: BlockPos) -> [bool; BOTTLE_SLOTS] {
        let state = world.state(pos);
        HAS_BOTTLE.map(|name| get_bool(state, name))
    }

    fn unsaved(world: &MemoryWorld, pos: BlockPos) -> bool {
        world.chunk(pos.chunk()).unwrap().is_unsaved()
    }

    fn saved_int(world: &MemoryWorld, pos: BlockPos, key: &str) -> Option<Tag> {
        world.block_entity(pos).unwrap().nbt.get(key).cloned()
    }

    /// What the events since the last call were: level events as `(id, pos, data)`, item
    /// spawns as their stack, in order.
    #[derive(Debug, PartialEq)]
    enum Seen {
        Level(i32, BlockPos, i32),
        Item(ItemStack),
    }

    fn seen(world: &mut MemoryWorld) -> Vec<Seen> {
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent {
                    event,
                    pos,
                    data,
                    global: false,
                    except: None,
                } => Some(Seen::Level(event, pos, data)),
                WorldEvent::SpawnItem { stack, .. } => Some(Seen::Item(stack)),
                _ => None,
            })
            .collect()
    }

    /// S4's scene step by step: three water bottles, nether wart and blaze powder put in
    /// between ticks; fuel 20 and the brew start at t = 1 (`has_bottle_*` written then), one
    /// tick less per step, the brew at t = 401 with level event 1035, then nothing; the chunk
    /// is unsaved after every brewing tick and the NBT current (Int keys).
    #[test]
    fn brewing_timeline_matches_s4() {
        let mut world = MemoryWorld::new();
        place(&mut world, BS);
        assert_eq!(data(&world, BS), [0; 4]);
        fill(&mut world, BS, "nether_wart");
        // Filling sends no block change and no data.
        assert_eq!(has_bottles(&world, BS), [false; 3]);
        assert_eq!(data(&world, BS), [0; 4]);
        world.mark_saved(BS.chunk());
        seen(&mut world);
        let changed = world.changed().len();

        // t = 1: the bottles reach the block; the powder is used: fuel 20, then the brew
        // starts (fuel 19, time 400).
        world.step(1);
        assert_eq!(has_bottles(&world, BS), [true; 3]);
        assert_eq!(&world.changed()[changed..], &[BS]);
        assert!(item(&world, BS, FUEL_SLOT).is_empty());
        assert_eq!(data(&world, BS), [400, 19, 400, 20]);
        assert_eq!(
            keys(&world, BS).ingredient,
            ItemId::from_name("minecraft:nether_wart")
        );
        assert!(unsaved(&world, BS));
        assert!(seen(&mut world).is_empty());

        // t = 2 … 400: one tick less per step; every step a `setChanged`.
        for t in 2..=400 {
            world.mark_saved(BS.chunk());
            world.step(1);
            assert_eq!(data(&world, BS), [401 - t, 19, 400, 20], "t = {t}");
            assert!(unsaved(&world, BS), "t = {t}");
            if t == 5 {
                assert_eq!(saved_int(&world, BS, BREW_TIME), Some(Tag::Int(396)));
                assert_eq!(saved_int(&world, BS, FUEL), Some(Tag::Int(19)));
                assert_eq!(saved_int(&world, BS, TOTAL_BREW_TIME), Some(Tag::Int(400)));
                assert_eq!(saved_int(&world, BS, TOTAL_FUEL), Some(Tag::Int(20)));
                assert_eq!(
                    saved_int(&world, BS, SPEED_MULTIPLIER),
                    Some(Tag::Float(1.0))
                );
            }
        }
        assert_eq!(&world.changed()[changed..], &[BS]);
        assert!(seen(&mut world).is_empty());

        // t = 401: the brew: level event 1035, three awkward potions, the wart used up; fuel
        // and totals kept; no block change.
        world.mark_saved(BS.chunk());
        world.step(1);
        assert_eq!(seen(&mut world), [Seen::Level(1035, BS, 0)]);
        for i in 0..BOTTLE_SLOTS {
            assert_eq!(item(&world, BS, i), potion("potion", "awkward"), "slot {i}");
        }
        assert!(item(&world, BS, REAGENT_SLOT).is_empty());
        assert_eq!(data(&world, BS), [0, 19, 400, 20]);
        assert_eq!(has_bottles(&world, BS), [true; 3]);
        assert_eq!(&world.changed()[changed..], &[BS]);
        assert!(unsaved(&world, BS));
        assert_eq!(saved_int(&world, BS, BREW_TIME), Some(Tag::Int(0)));
        let saved = world.block_entity(BS).unwrap().nbt.clone();
        assert_eq!(saved.list("Items").map(<[Tag]>::len), Some(3));

        // Nothing after: no write, no event.
        world.mark_saved(BS.chunk());
        let before = keys(&world, BS);
        world.step(10);
        assert!(!unsaved(&world, BS));
        assert_eq!(keys(&world, BS), before);
        assert_eq!(world.block_entity(BS).unwrap().nbt, saved);
        assert!(seen(&mut world).is_empty());
    }

    /// D28: blaze powder gives 20 uses at speed 1 (the providers), each brew takes one use and
    /// 400 ticks; with no fuel left the next item refuels at once, even mid-brew; a faster
    /// fuel shortens the brew to ⌈400 / speed⌉ (speed 1 when not positive); Paper uses up no
    /// item worth no uses.
    #[test]
    fn brew_400_fuel_20() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let state = plank_data::blocks::default_state("minecraft:brewing_stand").unwrap();
        let mut random = LegacyRandom::new(1);
        let mut contents = ContainerContents::empty(SLOTS);
        let mut keys = BrewingLive::default();
        let set = |contents: &mut ContainerContents, index: usize, stack: ItemStack| {
            set_quietly(contents, index, ItemSlot::from_stack(stack));
        };
        let refill = |contents: &mut ContainerContents| {
            for i in 0..BOTTLE_SLOTS {
                set_quietly(contents, i, ItemSlot::from_stack(water()));
            }
            set_quietly(
                contents,
                REAGENT_SLOT,
                ItemSlot::from_stack(stack("nether_wart", 1)),
            );
        };
        refill(&mut contents);
        set(&mut contents, FUEL_SLOT, stack("blaze_powder", 1));
        // The first tick: refuel (one `setChanged`) and start (another).
        let outcome = tick(&mut contents, &mut keys, state, &mut random);
        assert_eq!(outcome.set_changed, 2);
        assert_eq!(keys.data_slots(), [400, 19, 400, 20]);
        assert!((keys.speed_multiplier - 1.0).abs() < f32::EPSILON);
        assert!(contents.get(FUEL_SLOT).is_empty());
        // Twenty brews of 400 ticks on one powder (brew n ends in tick 401 n, counting the
        // start ticks); the twentieth starts with the last use.
        let mut brews = 0;
        let mut ticks = 1;
        while brews < 20 {
            let outcome = tick(&mut contents, &mut keys, state, &mut random);
            ticks += 1;
            assert_eq!(outcome.set_changed, 1, "tick {ticks}");
            if outcome.brewed {
                brews += 1;
                assert_eq!(ticks, 401 * brews, "brew {brews}");
                assert_eq!(keys.fuel, 20 - brews);
                refill(&mut contents);
                if brews < 20 {
                    // The next tick starts the next brew.
                    let start = tick(&mut contents, &mut keys, state, &mut random);
                    ticks += 1;
                    assert_eq!(start.set_changed, 1);
                    assert_eq!(keys.data_slots(), [400, 19 - brews, 400, 20]);
                }
            }
        }
        // No fuel and no item: brewable, but nothing starts.
        let outcome = tick(&mut contents, &mut keys, state, &mut random);
        assert_eq!(outcome.set_changed, 0);
        assert_eq!(keys.data_slots(), [0, 0, 400, 20]);
        // A new powder refuels and starts in one tick.
        set(&mut contents, FUEL_SLOT, stack("blaze_powder", 1));
        let outcome = tick(&mut contents, &mut keys, state, &mut random);
        assert_eq!(outcome.set_changed, 2);
        assert_eq!(keys.data_slots(), [400, 19, 400, 20]);
        assert!(contents.get(FUEL_SLOT).is_empty());
        // With fuel 0 while brewing, an item is used at once and the brew goes on.
        keys.fuel = 0;
        set(&mut contents, FUEL_SLOT, stack("blaze_powder", 1));
        let outcome = tick(&mut contents, &mut keys, state, &mut random);
        assert_eq!(outcome.set_changed, 2);
        assert_eq!(keys.data_slots(), [399, 20, 400, 20]);

        // Speeds: ⌈400 / speed⌉, 1 when not positive.
        assert_eq!(brew_time_for(1.0), 400);
        assert_eq!(brew_time_for(2.0), 200);
        assert_eq!(brew_time_for(3.0), 134);
        assert_eq!(brew_time_for(0.5), 800);
        assert_eq!(brew_time_for(0.0), 400);
        assert_eq!(brew_time_for(-2.0), 400);
        assert_eq!(brew_time_for(f32::NAN), 400);
        let mut fast = ContainerContents::empty(SLOTS);
        let mut fast_keys = BrewingLive::default();
        refill(&mut fast);
        set(&mut fast, FUEL_SLOT, fuel_item(3, 2.0, 1));
        tick(&mut fast, &mut fast_keys, state, &mut random);
        assert_eq!(fast_keys.data_slots(), [200, 2, 200, 3]);
        assert!((fast_keys.speed_multiplier - 2.0).abs() < f32::EPSILON);

        // Paper: an item worth no uses stays; the stand calls `setChanged` every tick it
        // tries, and never starts.
        let mut dud = ContainerContents::empty(SLOTS);
        let mut dud_keys = BrewingLive::default();
        refill(&mut dud);
        set(&mut dud, FUEL_SLOT, fuel_item(0, 1.0, 2));
        for _ in 0..3 {
            let outcome = tick(&mut dud, &mut dud_keys, state, &mut random);
            assert_eq!(outcome.set_changed, 1);
            assert_eq!(dud_keys.data_slots(), [0, 0, 0, 0]);
            assert_eq!(dud.get(FUEL_SLOT).stack(), Some(&fuel_item(0, 1.0, 2)));
        }
        // No fuel item and no fuel: brewable, but nothing happens.
        let mut cold = ContainerContents::empty(SLOTS);
        let mut cold_keys = BrewingLive::default();
        refill(&mut cold);
        let outcome = tick(&mut cold, &mut cold_keys, state, &mut random);
        assert_eq!(outcome.set_changed, 0);
        assert_eq!(cold_keys.data_slots(), [0; 4]);
    }

    /// D28: a running brew stops (time 0, one `setChanged`) when its reagent becomes another
    /// item or it is no longer brewable; the next tick starts a new brew with a new use. The
    /// brew itself does not look at the reagent: one swapped in for the last tick is used.
    #[test]
    fn reagent_change_stops() {
        let mut world = MemoryWorld::new();
        place(&mut world, BS);
        fill(&mut world, BS, "nether_wart");
        world.step(10);
        assert_eq!(data(&world, BS), [391, 19, 400, 20]);
        // Redstone (water → mundane): still brewable, another item: the brew stops.
        put(&mut world, BS, REAGENT_SLOT, stack("redstone", 1));
        world.mark_saved(BS.chunk());
        world.step(1);
        assert_eq!(data(&world, BS), [0, 19, 400, 20]);
        assert!(unsaved(&world, BS));
        // The next tick starts again: a new use, the new reagent remembered.
        world.step(1);
        assert_eq!(data(&world, BS), [400, 18, 400, 20]);
        assert_eq!(
            keys(&world, BS).ingredient,
            ItemId::from_name("minecraft:redstone")
        );
        // More of the same item is no change.
        put(&mut world, BS, REAGENT_SLOT, stack("redstone", 5));
        world.step(1);
        assert_eq!(data(&world, BS)[0], 399);
        // The reagent taken away: not brewable, stopped; nothing starts.
        put(&mut world, BS, REAGENT_SLOT, ItemStack::EMPTY);
        world.step(2);
        assert_eq!(data(&world, BS), [0, 18, 400, 20]);
        // The bottles taken away: stopped too.
        put(&mut world, BS, REAGENT_SLOT, stack("nether_wart", 1));
        world.step(1);
        assert_eq!(data(&world, BS), [400, 17, 400, 20]);
        for i in 0..BOTTLE_SLOTS {
            put(&mut world, BS, i, ItemStack::EMPTY);
        }
        world.step(1);
        assert_eq!(data(&world, BS), [0, 17, 400, 20]);
        // A bottle without a recipe for the reagent does not make it brewable.
        put(&mut world, BS, 0, potion("potion", "awkward"));
        world.step(1);
        assert_eq!(data(&world, BS), [0, 17, 400, 20]);

        // The last tick: a reagent swapped in with one tick left is brewed.
        put(&mut world, BS, 0, water());
        world.step(1);
        assert_eq!(data(&world, BS), [400, 16, 400, 20]);
        keys_mut(&mut world, BS).brew_time = 2;
        world.step(1);
        assert_eq!(data(&world, BS)[0], 1);
        put(&mut world, BS, REAGENT_SLOT, stack("redstone", 1));
        seen(&mut world);
        world.step(1);
        assert_eq!(seen(&mut world), [Seen::Level(1035, BS, 0)]);
        assert_eq!(item(&world, BS, 0), potion("potion", "mundane"));
        assert!(item(&world, BS, REAGENT_SLOT).is_empty());
        // With two ticks left the swap stops it instead.
        put(&mut world, BS, 0, water());
        put(&mut world, BS, REAGENT_SLOT, stack("nether_wart", 1));
        world.step(1);
        keys_mut(&mut world, BS).brew_time = 3;
        world.step(1);
        put(&mut world, BS, REAGENT_SLOT, stack("redstone", 1));
        world.step(1);
        assert_eq!(data(&world, BS), [0, 15, 400, 20]);
        assert_eq!(item(&world, BS, 0), water());
        assert!(seen(&mut world).is_empty());
    }

    /// D28: `has_bottle_0..2` follow the bottle slots with flags 2 in the first tick after
    /// they changed: the block goes to clients, the neighbours get shape updates only (W E N S
    /// D U), after the tick's `setChanged` comparator updates. The stand remembers what it
    /// wrote (not the block's state): a state set from outside stays until the bottles change
    /// or the entry is decoded again.
    #[test]
    fn has_bottle_flags_2() {
        let mut world = MemoryWorld::new();
        place(&mut world, BS);
        let east = BlockPos::new(3, -60, 0);
        world.put(
            BlockPos::new(3, -61, 0),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        world.put(
            east,
            plank_data::blocks::block("minecraft:comparator")
                .unwrap()
                .state_with(&[("facing", "west")])
                .unwrap(),
        );
        // The first tick writes nothing new for an empty stand (its state already says so).
        world.step(1);
        let changed = world.changed().len();
        put(&mut world, BS, 0, water());
        world
            .context()
            .updater
            .set_listener(UpdateListener::Collect(Vec::new()));
        // A bottle alone: not brewable, no `setChanged`; the bottle's write with flags 2.
        ticker(&mut world, BS);
        assert_eq!(has_bottles(&world, BS), [true, false, false]);
        let shapes: Vec<BlockPos> = UPDATE_SHAPE_ORDER
            .iter()
            .map(|&direction| relative(BS, direction))
            .collect();
        assert_eq!(world.context().updater.take_trace(), shapes);
        assert_eq!(&world.changed()[changed..], &[BS]);
        // Nothing changed: nothing written.
        ticker(&mut world, BS);
        assert!(world.context().updater.take_trace().is_empty());
        assert_eq!(&world.changed()[changed..], &[BS]);
        // The brew starts with a second bottle: the refuel's and the start's comparator
        // updates, then the bottle's shape updates.
        put(&mut world, BS, 1, water());
        put(&mut world, BS, REAGENT_SLOT, stack("nether_wart", 1));
        put(&mut world, BS, FUEL_SLOT, stack("blaze_powder", 1));
        world.context().updater.take_trace();
        ticker(&mut world, BS);
        assert_eq!(has_bottles(&world, BS), [true, true, false]);
        let expected: Vec<BlockPos> = [east, east].into_iter().chain(shapes.clone()).collect();
        assert_eq!(world.context().updater.take_trace(), expected);
        // A state set from outside is not corrected while the bottles stay as they were.
        let state = world.state(BS);
        world.put(BS, with_bool(state, "has_bottle_2", true));
        ticker(&mut world, BS);
        assert_eq!(has_bottles(&world, BS), [true, true, true]);
        // Decoded again, the stand writes its bottles in its first tick.
        world.context().block_entities.invalidate(BS);
        ticker(&mut world, BS);
        assert_eq!(has_bottles(&world, BS), [true, true, false]);
        assert_eq!(keys(&world, BS).data_slots()[0], 398);
        // Taking a bottle out clears its property.
        put(&mut world, BS, 0, ItemStack::EMPTY);
        ticker(&mut world, BS);
        assert_eq!(has_bottles(&world, BS), [false, true, false]);
    }

    /// D28: a finished brew turns every bottle with a recipe into its output (the others
    /// stay), uses the reagent up and plays level event 1035 at the stand (data 0, for
    /// everyone around), after the reagent's remainder: dragon's breath leaves a glass bottle
    /// in an emptied slot, or drops it at the block when some is left.
    #[test]
    fn level_event_1035() {
        let mut world = MemoryWorld::new();
        place(&mut world, BS);
        put(&mut world, BS, 0, water());
        put(&mut world, BS, 1, potion("potion", "awkward"));
        put(&mut world, BS, REAGENT_SLOT, stack("nether_wart", 1));
        put(&mut world, BS, FUEL_SLOT, stack("blaze_powder", 1));
        world.step(1);
        keys_mut(&mut world, BS).brew_time = 1;
        seen(&mut world);
        world.step(1);
        assert_eq!(seen(&mut world), [Seen::Level(1035, BS, 0)]);
        assert_eq!(item(&world, BS, 0), potion("potion", "awkward"));
        assert_eq!(item(&world, BS, 1), potion("potion", "awkward"));
        assert!(item(&world, BS, 2).is_empty());
        assert!(item(&world, BS, REAGENT_SLOT).is_empty());

        // Dragon's breath, two of them: lingering potions; one breath left, its glass bottle
        // dropped inside the block before the event.
        let next = BlockPos::new(6, -60, 0);
        place(&mut world, next);
        for i in 0..BOTTLE_SLOTS {
            put(&mut world, next, i, potion("splash_potion", "strength"));
        }
        put(&mut world, next, REAGENT_SLOT, stack("dragon_breath", 2));
        put(&mut world, next, FUEL_SLOT, stack("blaze_powder", 1));
        world.step(1);
        keys_mut(&mut world, next).brew_time = 1;
        seen(&mut world);
        world.step(1);
        let events = world.context().events.drain().collect::<Vec<_>>();
        let summary: Vec<Seen> = events
            .iter()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent {
                    event, pos, data, ..
                } => Some(Seen::Level(*event, *pos, *data)),
                WorldEvent::SpawnItem { stack, .. } => Some(Seen::Item(stack.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            summary,
            [
                Seen::Item(stack("glass_bottle", 1)),
                Seen::Level(1035, next, 0)
            ]
        );
        let Some(WorldEvent::SpawnItem { pos: [x, y, z], .. }) = events
            .iter()
            .find(|e| matches!(e, WorldEvent::SpawnItem { .. }))
        else {
            panic!("no item");
        };
        assert!((6.0..7.0).contains(x) && (-60.0..-59.0).contains(y) && (0.0..1.0).contains(z));
        for i in 0..BOTTLE_SLOTS {
            assert_eq!(
                item(&world, next, i),
                potion("lingering_potion", "strength")
            );
        }
        assert_eq!(item(&world, next, REAGENT_SLOT), stack("dragon_breath", 1));
        // The last breath: its glass bottle takes the slot; no reagent, nothing starts.
        for i in 0..BOTTLE_SLOTS {
            put(&mut world, next, i, potion("splash_potion", "strength"));
        }
        world.step(1);
        keys_mut(&mut world, next).brew_time = 1;
        world.step(1);
        assert_eq!(seen(&mut world), [Seen::Level(1035, next, 0)]);
        assert_eq!(item(&world, next, REAGENT_SLOT), stack("glass_bottle", 1));
        world.step(1);
        assert_eq!(data(&world, next)[0], 0);
        assert!(seen(&mut world).is_empty());
    }
}
