//! The crafter (M9 design D29, a should): the power trigger, crafting with the recipe manager
//! into the container in front (or dropped), level events 1049, 1050 and 2010, the `crafting`
//! animation by its ticker, and its live state (`crafting_ticks_remaining`, `triggered`,
//! `disabled_slots`, `Items`).
//!
//! # Placement and trigger
//!
//! `getStateForPlacement`: the front is the opposite of the nearest looking direction; the top
//! is up for a horizontal front, the horizontal direction (front up) or its opposite (front
//! down); `triggered` is the neighbour signal at the clicked position, and a crafter placed
//! triggered schedules its tick in 4 (`setPlacedBy`, [`set_placed_by`]). `neighborChanged`
//! (no quasi-connectivity): on the rising edge a tick in 4, then `triggered` (flags 2) and the
//! block entity's `triggered`; on the falling edge `triggered` and `crafting` cleared (flags 2)
//! and the block entity's `triggered` cleared.
//!
//! # The craft
//!
//! The tick crafts the 3×3 grid with the recipe manager (the first matching crafting recipe in
//! registry order, like vanilla's recipe cache): without a recipe, or with an empty result,
//! level event 1050. Otherwise `crafting_ticks_remaining` becomes 6, `crafting` is set
//! (flags 2), the result and then each non-empty remaining item go out ([`dispense_item`]),
//! every non-empty grid slot loses one item and the crafter counts one `setChanged`.
//!
//! An item goes out into the M9 container in front through the front's opposite face
//! ([`crate::container::insert`]): one item at a time into a crafter, or when the stack is
//! larger than the container's slots take; otherwise the stack, again and again while it
//! shrinks. What is left is dropped 0.7 blocks out of the centre like a dispenser's item, the
//! crafter advancement trigger fires for the players whose box intersects the 17³ box around
//! the centre, then level events 1049 (the craft sound) and 2010 (the particles, data =
//! front). `onCraftedBySystem` runs through the world's map seam (a crafted map's
//! post-processing), like vanilla's, before the result goes out.
//!
//! # The ticker
//!
//! Each tick of the block-entity phase counts `crafting_ticks_remaining` down; when it reaches
//! 0, `crafting` is cleared (flags 3). The block entity's `triggered` and the countdown are not
//! `setChanged` in vanilla: they are written through to the block entity's NBT without
//! comparator updates ([`block_entity::write_through`]).

use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::block_entity::{self, LiveState};
use crate::blocks::families::state::{dir_from_name, dir_name, get_bool, with, with_bool};
use crate::container::block_entity::{ContainerContents, ITEMS};
use crate::container::insert::{insert_into, receiver_at, set_quietly};
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::menu::Storage;
use crate::menu::slot::CONTAINER_MAX_STACK;
use crate::recipe::CraftingInput;
use crate::recipe::matching::{assemble, remaining};
use crate::redstone::dispenser::{dispense_position, level_event, spawn_item};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, relative};

/// The tick after the rising edge (`CRAFTING_TICK_DELAY`).
pub const TRIGGER_DELAY: i32 = 4;
/// How long the `crafting` state lasts (`MAX_CRAFTING_TICKS`).
pub const CRAFTING_TICKS: i32 = 6;
/// The crafter's grid size.
pub const GRID: usize = 9;
/// Level event of a craft (`SOUND_CRAFTER_CRAFT`).
pub const CRAFT: i32 = 1049;
/// Level event of a failed craft (`SOUND_CRAFTER_FAIL`).
pub const CRAFT_FAIL: i32 = 1050;
/// Level event of the craft particles (`PARTICLES_CRAFTER`), data = front.
pub const CRAFT_PARTICLES: i32 = 2010;
/// The accuracy of a dropped result.
const ACCURACY: i32 = 6;

/// The NBT key of the countdown.
const TICKS_KEY: &str = "crafting_ticks_remaining";
/// The NBT key of the disabled slots.
const DISABLED_KEY: &str = "disabled_slots";
/// The NBT key of the trigger.
const TRIGGERED_KEY: &str = "triggered";

/// The fields a fresh crafter block entity saves (`saveAdditional` with the defaults, in its
/// order): no countdown, the empty `Items`, no disabled slot and `triggered` as given
/// (`newBlockEntity` copies the block's).
pub fn fresh_fields(triggered: bool) -> Compound {
    let mut nbt = Compound::new();
    nbt.insert(TICKS_KEY, Tag::Int(0));
    nbt.insert(ITEMS, Tag::List(Vec::new()));
    CrafterLive {
        triggered,
        ..CrafterLive::default()
    }
    .encode(&mut nbt);
    nbt
}

/// A crafter's live state in the block-entity store (D15).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrafterLive {
    /// `crafting_ticks_remaining`.
    pub crafting_ticks_remaining: i32,
    /// `triggered`.
    pub triggered: bool,
    /// `disabled_slots`, ascending.
    pub disabled_slots: Vec<i32>,
}

impl CrafterLive {
    /// Decodes the crafter keys of a block entity's NBT (`loadAdditional`): a disabled slot
    /// must be in the grid and empty; `triggered` is set only by the value 1.
    pub fn decode(nbt: &Compound) -> Self {
        let occupied: Vec<i32> = nbt.list(ITEMS).map_or_else(Vec::new, |list| {
            list.iter()
                .filter_map(|entry| match entry {
                    Tag::Compound(entry) => {
                        Some(i32::from(entry.byte("Slot").unwrap_or(0).cast_unsigned()))
                    }
                    _ => None,
                })
                .collect()
        });
        let mut disabled_slots: Vec<i32> = nbt
            .int_array(DISABLED_KEY)
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|slot| (0..9).contains(slot) && !occupied.contains(slot))
            .collect();
        disabled_slots.sort_unstable();
        disabled_slots.dedup();
        Self {
            crafting_ticks_remaining: nbt.int(TICKS_KEY).unwrap_or(0),
            triggered: nbt.int(TRIGGERED_KEY) == Some(1),
            disabled_slots,
        }
    }

    /// Writes the crafter keys back into the block entity's NBT (`saveAdditional`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(TICKS_KEY, Tag::Int(self.crafting_ticks_remaining));
        nbt.insert(DISABLED_KEY, Tag::IntArray(self.disabled_slots.clone()));
        nbt.insert(TRIGGERED_KEY, Tag::Int(i32::from(self.triggered)));
    }

    /// `isSlotDisabled`.
    pub fn is_disabled(&self, slot: usize) -> bool {
        i32::try_from(slot).is_ok_and(|slot| self.disabled_slots.contains(&slot))
    }

    /// `setSlotState(slot, enabled)`: changes a grid slot's state when it is empty (one
    /// `setChanged`, even when the state was already that); anything else is ignored.
    pub fn set_slot_state(&mut self, contents: &mut ContainerContents, slot: i32, enabled: bool) {
        let Some(index) = usize::try_from(slot).ok().filter(|&i| i < GRID) else {
            return;
        };
        if !contents.get(index).is_empty() {
            return;
        }
        self.disabled_slots.retain(|&s| s != slot);
        if !enabled {
            self.disabled_slots.push(slot);
            self.disabled_slots.sort_unstable();
        }
        contents.set_changed();
    }

    /// `CrafterBlockEntity.setItem` for `index`: a disabled slot is enabled first (one
    /// `setChanged`), then the slot is set (one more).
    pub fn set_item(&mut self, contents: &mut ContainerContents, index: usize, slot: ItemSlot) {
        if self.is_disabled(index)
            && let Ok(i) = i32::try_from(index)
        {
            self.set_slot_state(contents, i, true);
        }
        contents.set(index, slot);
    }

    /// The menu's data slots: one per grid slot (1 when disabled), then the trigger.
    pub fn data_slots(&self) -> [i32; GRID + 1] {
        let mut data = [0; GRID + 1];
        for (index, value) in data.iter_mut().take(GRID).enumerate() {
            *value = i32::from(self.is_disabled(index));
        }
        data[GRID] = i32::from(self.triggered);
        data
    }
}

/// The crafter's front, from its `orientation` (`down_east` is front down, top east).
pub fn front(state: u16) -> Direction {
    crate::blocks::families::state::get(state, "orientation")
        .and_then(|o| o.split('_').next())
        .and_then(dir_from_name)
        .unwrap_or(Direction::North)
}

/// `getStateForPlacement` (crafters); see the module documentation.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let front = context.nearest_looking_direction().opposite();
    let top = match front {
        Direction::Down => context.horizontal_direction().opposite(),
        Direction::Up => context.horizontal_direction(),
        _ => Direction::Up,
    };
    let orientation = format!("{}_{}", dir_name(front), dir_name(top));
    let oriented = with(state, "orientation", &orientation);
    let powered = has_neighbor_signal(world, context.clicked_pos());
    Some(with_bool(oriented, "triggered", powered))
}

/// `setPlacedBy` (crafters): a crafter placed triggered schedules its tick in 4.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    placer: Option<&Placer>,
) {
    let _ = placer;
    if get_bool(state, "triggered") {
        schedule_block_tick(world, pos, state, TRIGGER_DELAY);
    }
}

/// `neighborChanged` (crafters): the power trigger; see the module documentation.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    let powered = has_neighbor_signal(world.as_dyn(), pos);
    let triggered = get_bool(state, "triggered");
    if powered && !triggered {
        schedule_block_tick(world, pos, state, TRIGGER_DELAY);
        world.set_block_default(
            pos,
            with_bool(state, "triggered", true),
            UpdateFlags::CLIENTS,
        );
        set_triggered(world, pos, true);
    } else if !powered && triggered {
        let off = with_bool(with_bool(state, "triggered", false), "crafting", false);
        world.set_block_default(pos, off, UpdateFlags::CLIENTS);
        set_triggered(world, pos, false);
    }
}

/// Runs `f` on the crafter's live keys at `pos` (decoded if needed), then writes them through
/// without comparator updates. Returns `f`'s result, `None` without the block entity.
fn update_keys<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    f: impl FnOnce(&mut CrafterLive) -> R,
) -> Option<R> {
    block_entity::ensure(world, pos)?;
    let live = world.context().block_entities.get_mut(pos)?;
    let LiveState::Crafter(_, crafter) = &mut live.state else {
        return None;
    };
    let result = f(crafter);
    block_entity::write_through(world, pos);
    Some(result)
}

/// `setBlockEntityTriggered`.
fn set_triggered(world: &mut dyn BlockWorld, pos: BlockPos, triggered: bool) {
    update_keys(world, pos, |crafter| crafter.triggered = triggered);
}

/// The crafter keys at `pos` (decoded if needed; the menu shows them), `None` without the
/// block entity. A block change creates the block entity with them ([`fresh_fields`]); one
/// that lacks them anyway takes `triggered` from the block state, written through.
pub fn keys(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<CrafterLive> {
    let fresh = world
        .block_entity(pos)
        .is_some_and(|entity| !entity.nbt.contains_key(TRIGGERED_KEY));
    if fresh && get_bool(world.state(pos), "triggered") {
        set_triggered(world, pos, true);
    }
    block_entity::ensure(world, pos)?;
    match &world.context_ref().block_entities.get(pos)?.state {
        LiveState::Crafter(_, crafter) => Some(crafter.clone()),
        _ => None,
    }
}

/// The crafter's scheduled tick: `dispenseFrom`, the craft (see the module documentation).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if block_entity::ensure(world, pos).is_none() {
        return;
    }
    let grid: Vec<ItemStack> = match world.context_ref().block_entities.get(pos) {
        Some(live) => match live.contents() {
            Some(contents) => (0..GRID)
                .map(|i| contents.get(i).stack().cloned().unwrap_or_default())
                .collect(),
            None => return,
        },
        None => return,
    };
    let mut input = CraftingInput::of_grid(3, 3, &grid);
    // Map extending reads the level's map data (vanilla's recipe `matches` uses the level),
    // so the filled map in the grid contributes its scale through the map seam.
    if let Some(seam) = world.exploration_maps()
        && let Some(id) = grid
            .iter()
            .find_map(|stack| match stack.get(ComponentType::MAP_ID) {
                Some(ComponentValue::Int(id)) => Some(*id),
                _ => None,
            })
    {
        input.map_scale = seam.map_scale(id);
    }
    let manager = crate::recipe::manager();
    let Some(recipe) = manager
        .find_crafting(&input, None)
        .and_then(|index| manager.get(index))
    else {
        level_event(world, CRAFT_FAIL, pos, 0);
        return;
    };
    let mut result = assemble(recipe, &input);
    if result.is_empty() {
        level_event(world, CRAFT_FAIL, pos, 0);
        return;
    }
    update_keys(world, pos, |crafter| {
        crafter.crafting_ticks_remaining = CRAFTING_TICKS;
    });
    world.set_block_default(
        pos,
        with_bool(state, "crafting", true),
        UpdateFlags::CLIENTS,
    );
    // `results.onCraftedBySystem(level)` before dispensing (map post-processing).
    if let Some(seam) = world.exploration_maps() {
        seam.crafted_map_post_process(&mut result);
    }
    let recipe_id = recipe.id.clone();
    let mut award = |world: &mut dyn BlockWorld| {
        award_crafter_crafted(world, pos, &recipe_id, &grid);
    };
    dispense_item(world, pos, state, result, &mut award);
    for item in remaining(recipe, &input) {
        if !item.is_empty() {
            dispense_item(world, pos, state, item, &mut award);
        }
    }
    block_entity::with_live(world, pos, |_, live| {
        let Some(contents) = live.contents_mut() else {
            return;
        };
        for index in 0..contents.size() {
            if let ItemSlot::Stack(stack) = contents.get(index) {
                let mut stack = stack.clone();
                stack.shrink(1);
                set_quietly(contents, index, ItemSlot::from_stack(stack));
            }
        }
        contents.set_changed();
    });
}

/// `CrafterBlock.dispenseItem` fired for the players near the crafter when an item
/// spilled out of it (`level.getEntitiesOfClass(ServerPlayer, AABB.ofSize(centre, 17, 17,
/// 17))`, which tests the players' bounding boxes): the recipe and the grid it was crafted
/// from.
fn award_crafter_crafted(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    recipe_id: &str,
    ingredients: &[ItemStack],
) {
    let center = plank_types::Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let area = [
        center.x - 8.5,
        center.y - 8.5,
        center.z - 8.5,
        center.x + 8.5,
        center.y + 8.5,
        center.z + 8.5,
    ];
    let players: Vec<i32> = world
        .players()
        .iter()
        .filter(|facts| intersects(&facts.bounding_box, &area))
        .map(|facts| facts.entity_id)
        .collect();
    for player in players {
        world.context().award.trigger_facts(
            player,
            crate::award::trigger::CRAFTER_RECIPE_CRAFTED,
            crate::award::TriggerFacts {
                recipe: Some(recipe_id.to_owned()),
                ingredients: ingredients.to_vec(),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
}

/// Whether two boxes overlap (`AABB.intersects`: strict on every axis).
fn intersects(a: &[f64; 6], b: &[f64; 6]) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// `CrafterBlock.dispenseItem`: `item` into the container in front, the rest dropped with
/// the craft trigger (`award`, before the level events), sound and particles; whether
/// anything spilled (see the module documentation).
pub fn dispense_item(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    item: ItemStack,
    award: &mut dyn FnMut(&mut dyn BlockWorld),
) -> bool {
    let front = front(state);
    let mut rest = item;
    if let Some(receiver) = receiver_at(world, relative(pos, front)) {
        let slot_limit = rest.max_stack_size().min(CONTAINER_MAX_STACK);
        if receiver.is_crafter() || rest.count() > slot_limit {
            while !rest.is_empty() {
                let left = insert_into(world, receiver, front.opposite(), rest.copy_with_count(1));
                if !left.is_empty() {
                    break;
                }
                rest.shrink(1);
            }
        } else {
            while !rest.is_empty() {
                let before = rest.count();
                rest = insert_into(world, receiver, front.opposite(), rest);
                if rest.count() == before {
                    break;
                }
            }
        }
    }
    let spilled = !rest.is_empty();
    if spilled {
        spawn_item(world, rest, ACCURACY, front, dispense_position(pos, front));
        award(world);
        level_event(world, CRAFT, pos, 0);
        level_event(world, CRAFT_PARTICLES, pos, front as i32);
    }
    spilled
}

/// The crafter's block-entity ticker: the `crafting` animation (see the module
/// documentation).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    let Some(remaining) = (match world.context_ref().block_entities.get(pos) {
        Some(live) => match &live.state {
            LiveState::Crafter(_, crafter) => Some(crafter.crafting_ticks_remaining - 1),
            _ => None,
        },
        // Not decoded: the countdown is in the NBT.
        None => world
            .block_entity(pos)
            .map(|entity| entity.nbt.int(TICKS_KEY).unwrap_or(0) - 1),
    }) else {
        return;
    };
    if remaining < 0 {
        return;
    }
    update_keys(world, pos, |crafter| {
        crafter.crafting_ticks_remaining = remaining;
    });
    if remaining == 0 {
        world.set_block_default(pos, with_bool(state, "crafting", false), UpdateFlags::ALL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::insert::testing::*;
    use crate::redstone::interact::testing::{lever_on_side, pull, set};
    use crate::world::memory::MemoryWorld;

    const P: BlockPos = BlockPos::new(0, 64, 0);

    fn crafter_state(front: &str, top: &str) -> u16 {
        sw("crafter", &[("orientation", &format!("{front}_{top}"))])
    }

    fn keys(world: &mut MemoryWorld, pos: BlockPos) -> CrafterLive {
        block_entity::ensure(world, pos).unwrap();
        match &world.context_ref().block_entities.get(pos).unwrap().state {
            LiveState::Crafter(_, crafter) => crafter.clone(),
            other => panic!("not a crafter: {other:?}"),
        }
    }

    fn set_keys(world: &mut MemoryWorld, pos: BlockPos, keys: CrafterLive) {
        update_keys(world, pos, |crafter| *crafter = keys);
    }

    fn planks_grid() -> Vec<(i8, ItemStack)> {
        vec![(4, stack("oak_log", 2))]
    }

    #[test]
    fn a_fresh_block_entity_saves_the_vanilla_keys() {
        // `saveAdditional` of a new crafter, in its order: the countdown, the empty items, no
        // disabled slot and the block's `triggered` (`newBlockEntity`), then the metadata.
        let mut world = MemoryWorld::new();
        for (pos, triggered) in [(P, false), (BlockPos::new(2, 64, 0), true)] {
            let state = with_bool(crafter_state("north", "up"), "triggered", triggered);
            world.set_block_default(pos, state, UpdateFlags::ALL);
            let nbt = &world.block_entity(pos).unwrap().nbt;
            let keys: Vec<&str> = nbt.iter().map(|(key, _)| key).take(4).collect();
            assert_eq!(keys, [TICKS_KEY, ITEMS, DISABLED_KEY, TRIGGERED_KEY]);
            assert_eq!(nbt.int(TICKS_KEY), Some(0));
            assert_eq!(nbt.list(ITEMS), Some(&[][..]));
            assert_eq!(nbt.int_array(DISABLED_KEY), Some(&[][..]));
            assert_eq!(nbt.int(TRIGGERED_KEY), Some(i32::from(triggered)));
        }
    }

    #[test]
    fn keys_round_trip_and_decode_rules() {
        let mut nbt = Compound::new();
        nbt.insert(ITEMS, items(&[(2, stack("stone", 1))]));
        nbt.insert(TICKS_KEY, Tag::Int(3));
        // Slot 2 holds an item and 11 is outside the grid: neither can be disabled.
        nbt.insert(DISABLED_KEY, Tag::IntArray(vec![5, 2, 1, 11, 5]));
        nbt.insert(TRIGGERED_KEY, Tag::Int(1));
        let live = CrafterLive::decode(&nbt);
        assert_eq!(
            live,
            CrafterLive {
                crafting_ticks_remaining: 3,
                triggered: true,
                disabled_slots: vec![1, 5],
            }
        );
        let mut out = Compound::new();
        live.encode(&mut out);
        assert_eq!(out.int(TICKS_KEY), Some(3));
        assert_eq!(out.int_array(DISABLED_KEY), Some(&[1, 5][..]));
        assert_eq!(out.int(TRIGGERED_KEY), Some(1));
        assert_eq!(CrafterLive::decode(&out), live);
        assert_eq!(live.data_slots(), [0, 1, 0, 0, 0, 1, 0, 0, 0, 1]);
        // Missing keys are the defaults; `triggered` other than 1 is not triggered.
        let mut odd = Compound::new();
        odd.insert(TRIGGERED_KEY, Tag::Int(2));
        assert_eq!(CrafterLive::decode(&odd), CrafterLive::default());
    }

    #[test]
    fn slot_state_needs_an_empty_slot_and_set_item_enables() {
        let mut contents = ContainerContents::empty(9);
        contents.set(3, ItemSlot::from_stack(stack("stone", 1)));
        contents.take_changes();
        let mut live = CrafterLive::default();
        live.set_slot_state(&mut contents, 3, false);
        live.set_slot_state(&mut contents, 9, false);
        assert!(live.disabled_slots.is_empty());
        assert_eq!(contents.changes(), 0);
        live.set_slot_state(&mut contents, 4, false);
        live.set_slot_state(&mut contents, 0, false);
        assert_eq!(live.disabled_slots, vec![0, 4]);
        assert_eq!(contents.changes(), 2);
        // Setting an item into a disabled slot enables it first.
        live.set_item(&mut contents, 4, ItemSlot::from_stack(stack("dirt", 1)));
        assert_eq!(live.disabled_slots, vec![0]);
        assert_eq!(contents.changes(), 4);
    }

    #[test]
    fn placement_orientation_and_trigger() {
        use crate::interaction::place_context::{Hand, Hit};
        use plank_types::{GameMode, Vec3};
        let mut world = MemoryWorld::new();
        let placer = |yaw: f32, pitch: f32| Placer {
            entity_id: 1,
            uuid: 1,
            mode: GameMode::Survival,
            yaw,
            pitch,
            eyes: Vec3::new(0.5, 1.62, 3.5),
            feet: Vec3::new(0.5, 0.0, 3.5),
            secondary_use: false,
            op_level: 0,
        };
        let item = stack("crafter", 1);
        let base = sw("crafter", &[]);
        let place = |world: &MemoryWorld, placer: &Placer| {
            let hit = Hit {
                pos: P,
                face: Direction::Up,
                location: Vec3::new(0.5, 64.0, 0.5),
                inside: false,
            };
            let context = PlaceContext::new(world, placer, Hand::Main, &item, hit);
            state_for_placement(world, base, &context).unwrap()
        };
        // Looking north (yaw 180): the front faces the player (south), the top is up.
        let state = place(&world, &placer(180.0, 0.0));
        assert_eq!(
            crate::blocks::families::state::get(state, "orientation"),
            Some("south_up")
        );
        assert_eq!(front(state), Direction::South);
        assert!(!get_bool(state, "triggered"));
        // Looking down while facing north: front up, top north.
        let state = place(&world, &placer(180.0, 90.0));
        assert_eq!(
            crate::blocks::families::state::get(state, "orientation"),
            Some("up_north")
        );
        // Looking up while facing east: front down, top west.
        let state = place(&world, &placer(270.0, -90.0));
        assert_eq!(
            crate::blocks::families::state::get(state, "orientation"),
            Some("down_west")
        );
        // A redstone block next to the clicked position: placed triggered, tick in 4.
        world.put(BlockPos::new(1, 64, 0), sw("redstone_block", &[]));
        let state = place(&world, &placer(180.0, 0.0));
        assert!(get_bool(state, "triggered"));
        container(&mut world, P, state, "crafter", &planks_grid());
        set_placed_by(&mut world, state, P, None);
        world.step(3);
        assert!(level_events(&world).is_empty());
        world.step(1);
        assert_eq!(summary(&mut world, P), vec![(4, "oak_log".into(), 1)]);
    }

    #[test]
    fn trigger_without_quasi_connectivity() {
        let mut world = MemoryWorld::new();
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        // Power into the block above does not trigger a crafter (no quasi-connectivity),
        // even when a neighbour update reaches it.
        world.put(BlockPos::new(0, 66, 0), sw("redstone_block", &[]));
        set(&mut world, BlockPos::new(-1, 64, 0), sw("stone", &[]));
        assert!(!get_bool(world.state(P), "triggered"));
        // A lever on its side does: triggered at once, the block entity too, the craft at 4.
        let side = lever_on_side(&mut world, P, Direction::East);
        pull(&mut world, side);
        assert!(get_bool(world.state(P), "triggered"));
        assert!(keys(&mut world, P).triggered);
        assert_eq!(
            world.block_entity(P).unwrap().nbt.int(TRIGGERED_KEY),
            Some(1)
        );
        world.step(4);
        assert!(get_bool(world.state(P), "crafting"));
        // The falling edge clears both `triggered` and `crafting`.
        pull(&mut world, side);
        assert!(!get_bool(world.state(P), "triggered"));
        assert!(!get_bool(world.state(P), "crafting"));
        assert!(!keys(&mut world, P).triggered);
    }

    #[test]
    fn crafts_into_container_or_drops() {
        let mut world = MemoryWorld::new();
        // Front north: the chest is at z − 1.
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        let chest = BlockPos::new(0, 64, -1);
        container(&mut world, chest, sw("chest", &[]), "chest", &[]);
        tick(&mut world, state, P);
        assert_eq!(
            summary(&mut world, chest),
            vec![(0, "oak_planks".into(), 4)]
        );
        assert_eq!(summary(&mut world, P), vec![(4, "oak_log".into(), 1)]);
        assert!(spawned(&world).is_empty());
        assert!(level_events(&world).is_empty());
        assert!(get_bool(world.state(P), "crafting"));
        assert_eq!(keys(&mut world, P).crafting_ticks_remaining, CRAFTING_TICKS);
        // Written through: the grid and the countdown.
        let nbt = &world.block_entity(P).unwrap().nbt;
        assert_eq!(nbt.int(TICKS_KEY), Some(CRAFTING_TICKS));
        // Without a container the result is dropped: the craft sound and particles.
        world.take_block_entity(chest);
        world.put(chest, 0);
        clear_events(&mut world);
        let current = world.state(P);
        tick(&mut world, current, P);
        assert!(summary(&mut world, P).is_empty());
        let items = spawned(&world);
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].item.as_str(), items[0].count), ("oak_planks", 4));
        // 0.7 out of the centre towards the front, lowered by 0.15625.
        assert_eq!(items[0].pos, [0.5, 64.5 - 0.156_25, 0.5 - 0.7]);
        assert_eq!(items[0].pickup_delay, 0);
        assert_eq!(
            level_events(&world),
            vec![(CRAFT, P, 0), (CRAFT_PARTICLES, P, Direction::North as i32)]
        );
    }

    /// A craft whose result spills out of the crafter fires `crafter_recipe_crafted` for
    /// the players near it, with the recipe and the grid ingredients.
    #[test]
    fn spilling_craft_awards_crafter_recipe_crafted() {
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            plank_types::Vec3::new(2.5, 64.0, 0.5),
        ));
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        tick(&mut world, state, P);
        let recorded = awards.facts.lock().unwrap().clone();
        let crafted: Vec<_> = recorded
            .into_iter()
            .filter(|(_, trigger, _)| *trigger == "minecraft:crafter_recipe_crafted")
            .collect();
        assert_eq!(crafted.len(), 1, "{crafted:?}");
        let (player, _, facts) = &crafted[0];
        assert_eq!(*player, 7);
        assert_eq!(facts.recipe.as_deref(), Some("minecraft:oak_planks"));
        assert!(
            facts
                .ingredients
                .iter()
                .any(|stack| stack.item().name() == "minecraft:oak_log"),
            "{facts:?}"
        );
    }

    /// `CrafterBlock.dispenseItem` selects the players whose bounding box intersects
    /// `AABB.ofSize(centre, 17, 17, 17)`, not the players whose feet are within 8.5.
    #[test]
    fn crafter_award_selects_players_by_bounding_box() {
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        // Feet 8.6 out on X: outside the old feet test, but the 0.6 wide box reaches in.
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            plank_types::Vec3::new(9.1, 64.0, 0.5),
        ));
        // Feet 8.6 below the centre: the box is 1.8 tall, so it reaches in too.
        world.add_player(crate::world::PlayerFacts::standing(
            9,
            plank_types::Vec3::new(0.5, 55.9, 0.5),
        ));
        // Just outside the box on X: not selected.
        world.add_player(crate::world::PlayerFacts::standing(
            8,
            plank_types::Vec3::new(9.6, 64.0, 0.5),
        ));
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        tick(&mut world, state, P);
        let recorded = awards.facts.lock().unwrap().clone();
        let mut crafted: Vec<i32> = recorded
            .into_iter()
            .filter(|(_, trigger, _)| *trigger == "minecraft:crafter_recipe_crafted")
            .map(|(player, _, _)| player)
            .collect();
        crafted.sort_unstable();
        assert_eq!(crafted, [7, 9]);
    }

    /// `CrafterBlock.dispenseItem` fires the craft trigger before level events 1049 and 2010.
    #[test]
    fn crafter_award_runs_before_the_level_events() {
        let mut world = MemoryWorld::new();
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        let mut level_events_at_award = Vec::new();
        dispense_item(&mut world, P, state, stack("oak_planks", 4), &mut |world| {
            level_events_at_award = world
                .context_ref()
                .events
                .events()
                .iter()
                .filter_map(|event| match event {
                    crate::world::events::WorldEvent::LevelEvent { event, .. } => Some(*event),
                    _ => None,
                })
                .collect();
        });
        assert!(
            level_events_at_award.is_empty(),
            "the award runs before 1049/2010: {level_events_at_award:?}"
        );
        assert_eq!(
            level_events(&world),
            vec![(CRAFT, P, 0), (CRAFT_PARTICLES, P, Direction::North as i32)]
        );
    }

    #[test]
    fn level_events_1049_1050_2010() {
        let mut world = MemoryWorld::new();
        let state = crafter_state("up", "north");
        // No recipe: 1050, nothing used, `crafting` stays off.
        container(&mut world, P, state, "crafter", &[(0, stack("dirt", 1))]);
        tick(&mut world, state, P);
        assert_eq!(level_events(&world), vec![(CRAFT_FAIL, P, 0)]);
        assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
        assert!(!get_bool(world.state(P), "crafting"));
        // An empty grid: 1050 too.
        container(&mut world, P, state, "crafter", &[]);
        clear_events(&mut world);
        tick(&mut world, state, P);
        assert_eq!(level_events(&world), vec![(CRAFT_FAIL, P, 0)]);
        // A craft with a remainder: the cake's three milk buckets come back as buckets, each
        // dropped with its own sound and particles (front up: lowered by 0.125).
        let milk = stack("milk_bucket", 1);
        let grid = [
            (0, milk.clone()),
            (1, milk.clone()),
            (2, milk),
            (3, stack("sugar", 1)),
            (4, stack("egg", 1)),
            (5, stack("sugar", 1)),
            (6, stack("wheat", 1)),
            (7, stack("wheat", 1)),
            (8, stack("wheat", 1)),
        ];
        container(&mut world, P, state, "crafter", &grid);
        clear_events(&mut world);
        tick(&mut world, state, P);
        let names: Vec<(String, i32)> = spawned(&world)
            .into_iter()
            .map(|s| (s.item, s.count))
            .collect();
        assert_eq!(
            names,
            vec![
                ("cake".into(), 1),
                ("bucket".into(), 1),
                ("bucket".into(), 1),
                ("bucket".into(), 1)
            ]
        );
        let up = Direction::Up as i32;
        assert_eq!(
            level_events(&world),
            [(CRAFT, P, 0), (CRAFT_PARTICLES, P, up)].repeat(4)
        );
        assert_eq!(spawned(&world)[0].pos, [0.5, 64.5 + 0.7 - 0.125, 0.5]);
        assert!(summary(&mut world, P).is_empty());
    }

    #[test]
    fn crafting_animation_by_the_ticker() {
        let mut world = MemoryWorld::new();
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        // The craft in the tick phase; the ticker counts 6 down from the same tick.
        let lever = lever_on_side(&mut world, P, Direction::East);
        pull(&mut world, lever);
        world.step(4);
        assert!(get_bool(world.state(P), "crafting"));
        assert_eq!(keys(&mut world, P).crafting_ticks_remaining, 5);
        world.step(4);
        assert!(get_bool(world.state(P), "crafting"));
        assert_eq!(keys(&mut world, P).crafting_ticks_remaining, 1);
        world.step(1);
        assert!(!get_bool(world.state(P), "crafting"));
        assert_eq!(keys(&mut world, P).crafting_ticks_remaining, 0);
        assert_eq!(world.block_entity(P).unwrap().nbt.int(TICKS_KEY), Some(0));
        world.step(3);
        assert_eq!(keys(&mut world, P).crafting_ticks_remaining, 0);
    }

    #[test]
    fn crafter_into_crafter_one_by_one() {
        let mut world = MemoryWorld::new();
        let state = crafter_state("east", "up");
        container(&mut world, P, state, "crafter", &planks_grid());
        let other = BlockPos::new(1, 64, 0);
        container(
            &mut world,
            other,
            crafter_state("north", "up"),
            "crafter",
            &[],
        );
        set_keys(
            &mut world,
            other,
            CrafterLive {
                disabled_slots: vec![0, 1, 2, 3, 4, 5, 6],
                ..CrafterLive::default()
            },
        );
        tick(&mut world, state, P);
        // Two slots are enabled: the four planks go in one by one, balanced.
        assert_eq!(
            summary(&mut world, other),
            vec![(7, "oak_planks".into(), 2), (8, "oak_planks".into(), 2)]
        );
        assert!(spawned(&world).is_empty());
    }

    #[test]
    fn disabled_slots_count_for_comparators() {
        let mut world = MemoryWorld::new();
        let state = crafter_state("north", "up");
        container(&mut world, P, state, "crafter", &[(0, stack("stone", 1))]);
        set_keys(
            &mut world,
            P,
            CrafterLive {
                disabled_slots: vec![3, 4],
                ..CrafterLive::default()
            },
        );
        assert_eq!(block_entity::container_fill(&mut world, P), 3);
    }

    /// A filled map centred in paper scales in the crafter: the match reads the map's scale
    /// from the level's map store, and the result is post-processed (`onCraftedBySystem`)
    /// before it is dispensed, so it carries the new map id and no post-processing marker.
    #[test]
    fn crafter_scales_a_filled_map_through_the_map_seam() {
        use plank_items::{ComponentType, ComponentValue};

        #[derive(Debug)]
        struct MapSeamStub;

        impl crate::exploration::ExplorationMaps for MapSeamStub {
            fn make_map(
                &self,
                _stack: &mut ItemStack,
                _request: &crate::exploration::ExplorationMapRequest<'_>,
            ) -> bool {
                false
            }

            fn map_scale(&self, id: crate::map::MapId) -> Option<i8> {
                (id == 7).then_some(0)
            }

            fn crafted_map_post_process(&self, stack: &mut ItemStack) {
                stack.remove(ComponentType::MAP_POST_PROCESSING);
                stack.set(ComponentType::MAP_ID, ComponentValue::Int(99));
            }
        }

        let mut world = MemoryWorld::new();
        world.set_exploration_maps(Box::new(MapSeamStub));
        let state = crafter_state("north", "up");
        let mut map = stack("filled_map", 1);
        map.set(ComponentType::MAP_ID, ComponentValue::Int(7));
        let mut grid: Vec<(i8, ItemStack)> = (0..9)
            .map(|i| (i8::try_from(i).unwrap(), stack("paper", 1)))
            .collect();
        grid[4] = (4, map);
        container(&mut world, P, state, "crafter", &grid);
        let chest = BlockPos::new(0, 64, -1);
        container(&mut world, chest, sw("chest", &[]), "chest", &[]);
        tick(&mut world, state, P);
        let slots = slots(&mut world, chest);
        let out = slots[0].stack().expect("the scaled map in the chest");
        assert_eq!(out.item().name(), "minecraft:filled_map");
        assert_eq!(
            out.get(ComponentType::MAP_ID),
            Some(&ComponentValue::Int(99))
        );
        assert!(!out.has(ComponentType::MAP_POST_PROCESSING));
        assert!(summary(&mut world, P).is_empty(), "the grid was consumed");
    }
}
