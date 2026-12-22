//! Shelves (M9b design D35; package ST, `ShelfBlock`, `SideChainPartBlock`): placement, the
//! power and the side-by-side chain, use swapping the held items, the analog output.
//!
//! * **Placement**: facing the player (`facing` is the opposite of their horizontal
//!   direction), `powered` when the position has a neighbour signal, waterlogged in water.
//! * **Power** (`neighborChanged`): when the neighbour signal differs from `powered`, the
//!   shelf writes it (an unpowered shelf also becomes `unconnected`) with flags 3 and plays
//!   `block.shelf.activate` or `block.shelf.deactivate`.
//! * **Chain** (`onPlace`): a powered wooden shelf joins the powered shelves facing the same
//!   way on its left (clockwise of its facing) and right, up to three in a chain, unless the
//!   change came from a neighbour connecting it; an unpowered one disconnects its two
//!   neighbours. Each part is written with flags 3 only when it changes.
//! * **Use** ([`use_item_on`], main hand only, on the front face): the hit column picks the
//!   slot. Unpowered, the held stack and the slot swap (a player with infinite materials
//!   keeps the held stack when the slot was empty), sounds `take_item`, `single_swap` or
//!   `place_item`; an empty hand on an empty slot passes. Powered, the chain swaps with the
//!   hotbar ([`swap_hotbar`]). Every swap calls the shelf's `setChanged`: the comparators hear
//!   it and the block entity data goes to the clients.
//! * **Analog output** ([`analog_output`]): only towards a reader behind the shelf, the bits
//!   of its three occupied slots.
//!
//! Shelves keep their items in their block entity's `Items` (no live entry): every change is
//! written to the NBT at once, which makes the chunk unsaved.

use std::collections::{HashMap, VecDeque};

use plank_items::slot::{decode_slot_list, encode_slot_list};
use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};
use plank_nbt::Tag;
use plank_types::BlockPos;

use super::families::state::{self, clockwise, counter_clockwise, get_bool, get_dir, with_bool};
use super::sign::play_block_sound;
use crate::interaction::place_context::{Hand, Hit, PlaceContext};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::redstone::signal::{has_neighbor_signal, update_neighbour_for_output_signal};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id, relative, set_block};

/// Slots of a shelf (`MAX_ITEMS`).
pub const SLOTS: usize = 3;
/// `getMaxChainLength`.
pub const MAX_CHAIN_LENGTH: usize = 3;
/// The saved items.
const ITEMS: &str = "Items";
/// The chain property.
const SIDE_CHAIN: &str = "side_chain";

/// `SideChainPart`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Not connected.
    Unconnected,
    /// The right end of a chain.
    Right,
    /// Inside a chain.
    Center,
    /// The left end of a chain.
    Left,
}

impl Part {
    /// The part of `state` (`None` without the property).
    pub fn of(state: u16) -> Option<Self> {
        Some(match state::get(state, SIDE_CHAIN)? {
            "right" => Self::Right,
            "center" => Self::Center,
            "left" => Self::Left,
            _ => Self::Unconnected,
        })
    }

    /// The property value.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unconnected => "unconnected",
            Self::Right => "right",
            Self::Center => "center",
            Self::Left => "left",
        }
    }

    /// `isConnected`.
    pub const fn is_connected(self) -> bool {
        !matches!(self, Self::Unconnected)
    }

    /// `isConnectionTowards`.
    fn is_connection_towards(self, end: Self) -> bool {
        matches!(self, Self::Center) || self == end
    }

    /// `isChainEnd`.
    const fn is_chain_end(self) -> bool {
        !matches!(self, Self::Center)
    }

    /// `whenConnectedToTheRight`.
    const fn when_connected_to_the_right(self) -> Self {
        match self {
            Self::Unconnected | Self::Left => Self::Left,
            Self::Right | Self::Center => Self::Center,
        }
    }

    /// `whenConnectedToTheLeft`.
    const fn when_connected_to_the_left(self) -> Self {
        match self {
            Self::Unconnected | Self::Right => Self::Right,
            Self::Center | Self::Left => Self::Center,
        }
    }

    /// `whenDisconnectedFromTheRight`.
    const fn when_disconnected_from_the_right(self) -> Self {
        match self {
            Self::Unconnected | Self::Left => Self::Unconnected,
            Self::Right | Self::Center => Self::Right,
        }
    }

    /// `whenDisconnectedFromTheLeft`.
    const fn when_disconnected_from_the_left(self) -> Self {
        match self {
            Self::Unconnected | Self::Right => Self::Unconnected,
            Self::Center | Self::Left => Self::Left,
        }
    }
}

/// A shelf's facing (north when absent).
fn facing(state: u16) -> Direction {
    get_dir(state, "facing").unwrap_or(Direction::North)
}

/// `isConnectable`: a powered wooden shelf.
fn is_connectable(state: u16) -> bool {
    state::in_tag(state, "minecraft:wooden_shelves")
        && state::has(state, "powered")
        && get_bool(state, "powered")
}

/// `setPart`: the part of the shelf at `pos` (read now) becomes `part`, written with flags 3
/// only when it changes.
fn set_part(world: &mut dyn BlockWorld, pos: BlockPos, part: Part) {
    let current = world.state(pos);
    if Part::of(current).is_some_and(|p| p != part) {
        set_block(
            world,
            pos,
            state::with(current, SIDE_CHAIN, part.name()),
            UpdateFlags::ALL,
            UPDATE_LIMIT,
        );
    }
}

/// A neighbour along the chain (`SideChainPartBlock.Neighbor`): its part when it is a
/// connectable shelf facing the same way (`SideChainNeighbor`), else `None` (`EmptyNeighbor`).
#[derive(Debug, Clone, Copy)]
struct Neighbor {
    pos: BlockPos,
    part: Option<Part>,
}

impl Neighbor {
    const fn is_connectable(self) -> bool {
        self.part.is_some()
    }

    fn is_unconnectable_or_chain_end(self) -> bool {
        self.part.is_none_or(Part::is_chain_end)
    }

    fn connects_towards(self, end: Part) -> bool {
        self.part
            .is_some_and(|part| part.is_connection_towards(end))
    }

    fn connect_to_the_right(self, world: &mut dyn BlockWorld) {
        if let Some(part) = self.part {
            set_part(world, self.pos, part.when_connected_to_the_right());
        }
    }

    fn connect_to_the_left(self, world: &mut dyn BlockWorld) {
        if let Some(part) = self.part {
            set_part(world, self.pos, part.when_connected_to_the_left());
        }
    }

    fn disconnect_from_right(self, world: &mut dyn BlockWorld) {
        if let Some(part) = self.part {
            set_part(world, self.pos, part.when_disconnected_from_the_right());
        }
    }

    fn disconnect_from_left(self, world: &mut dyn BlockWorld) {
        if let Some(part) = self.part {
            set_part(world, self.pos, part.when_disconnected_from_the_left());
        }
    }
}

/// `SideChainPartBlock.Neighbors`: the neighbours of `center` along a chain facing `facing`,
/// each read once (the cache keeps what it saw first).
struct Neighbors {
    facing: Direction,
    center: BlockPos,
    cache: HashMap<BlockPos, Neighbor>,
}

impl Neighbors {
    fn new(center: BlockPos, facing: Direction) -> Self {
        Self {
            facing,
            center,
            cache: HashMap::new(),
        }
    }

    fn get(&mut self, world: &dyn BlockWorld, direction: Direction, steps: usize) -> Neighbor {
        let mut pos = self.center;
        for _ in 0..steps {
            pos = relative(pos, direction);
        }
        let facing = self.facing;
        *self.cache.entry(pos).or_insert_with(|| {
            let state = world.state(pos);
            let part = if is_connectable(state) && self::facing(state) == facing {
                Part::of(state)
            } else {
                None
            };
            Neighbor { pos, part }
        })
    }

    fn left(&mut self, world: &dyn BlockWorld, steps: usize) -> Neighbor {
        self.get(world, clockwise(self.facing), steps)
    }

    fn right(&mut self, world: &dyn BlockWorld, steps: usize) -> Neighbor {
        self.get(world, counter_clockwise(self.facing), steps)
    }
}

/// `getAllBlocksConnectedTo`: the shelves of the chain of the shelf at `pos`, left to right
/// (empty when it is not connectable).
pub fn connected_to(world: &dyn BlockWorld, pos: BlockPos) -> Vec<BlockPos> {
    let state = world.state(pos);
    if !is_connectable(state) {
        return Vec::new();
    }
    let mut neighbors = Neighbors::new(pos, facing(state));
    let mut results = VecDeque::from([pos]);
    for steps in 1..MAX_CHAIN_LENGTH {
        let neighbor = neighbors.left(world, steps);
        if neighbor.connects_towards(Part::Left) {
            results.push_front(neighbor.pos);
        }
        if neighbor.is_unconnectable_or_chain_end() {
            break;
        }
    }
    for steps in 1..MAX_CHAIN_LENGTH {
        let neighbor = neighbors.right(world, steps);
        if neighbor.connects_towards(Part::Right) {
            results.push_back(neighbor.pos);
        }
        if neighbor.is_unconnectable_or_chain_end() {
            break;
        }
    }
    results.into()
}

/// `updateNeighborsAfterPoweringDown`: the left neighbour disconnects from its right, the
/// right one from its left.
fn update_neighbors_after_powering_down(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let mut neighbors = Neighbors::new(pos, facing(state));
    let left = neighbors.left(world.as_dyn(), 1);
    left.disconnect_from_right(world);
    let right = neighbors.right(world.as_dyn(), 1);
    right.disconnect_from_left(world);
}

/// `canConnect`.
const fn can_connect(blocks: usize, chain_length: usize) -> bool {
    blocks > 0 && chain_length + blocks <= MAX_CHAIN_LENGTH
}

/// `updateSelfAndNeighborsOnPoweringUp`: a connectable shelf that was not connected by a
/// neighbour joins the chain on its left, then the one on its right, while the chain stays at
/// most [`MAX_CHAIN_LENGTH`] long.
fn update_self_and_neighbors_on_powering_up(
    world: &mut dyn BlockWorld,
    cell: BlockPos,
    shelf_state: u16,
    previous_state: u16,
) {
    if !is_connectable(shelf_state) {
        return;
    }
    // A shelf a neighbour already joined (in its new or its previous state) takes no
    // part here: joining chains is work for the shelf that just powered up.
    let neighbour_joined_it = Part::of(shelf_state).is_some_and(Part::is_connected);
    let was_joined_before =
        is_connectable(previous_state) && Part::of(previous_state).is_some_and(Part::is_connected);
    if neighbour_joined_it || was_joined_before {
        return;
    }
    let mut side_shelves = Neighbors::new(cell, facing(shelf_state));
    let left_shelf = side_shelves.left(world.as_dyn(), 1);
    let right_shelf = side_shelves.right(world.as_dyn(), 1);
    // Both chains are measured before either side is joined, so the left joining
    // below cannot change what the right side was counted as.
    let shelves_in_the_left_chain = if left_shelf.is_connectable() {
        connected_to(world.as_dyn(), left_shelf.pos).len()
    } else {
        0
    };
    let shelves_in_the_right_chain = if right_shelf.is_connectable() {
        connected_to(world.as_dyn(), right_shelf.pos).len()
    } else {
        0
    };
    let mut own_chain_part = Part::Unconnected;
    let mut joined_so_far = 1;
    if can_connect(shelves_in_the_left_chain, joined_so_far) {
        own_chain_part = own_chain_part.when_connected_to_the_left();
        left_shelf.connect_to_the_right(world);
        joined_so_far += shelves_in_the_left_chain;
    }
    if can_connect(shelves_in_the_right_chain, joined_so_far) {
        own_chain_part = own_chain_part.when_connected_to_the_right();
        right_shelf.connect_to_the_left(world);
    }
    set_part(world, cell, own_chain_part);
}

/// `getStateForPlacement` (`state` is the default state, waterlogged in a water source):
/// facing the player, powered by a neighbour signal.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let placed = state::with_dir(state, "facing", context.horizontal_direction().opposite());
    Some(with_bool(
        placed,
        "powered",
        has_neighbor_signal(world, context.clicked_pos()),
    ))
}

/// `neighborChanged`: the power follows the neighbour signal (see the module documentation).
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    let signal = has_neighbor_signal(world.as_dyn(), pos);
    if get_bool(state, "powered") == signal {
        return;
    }
    let mut new_state = with_bool(state, "powered", signal);
    if !signal {
        new_state = state::with(new_state, SIDE_CHAIN, Part::Unconnected.name());
    }
    set_block(world, pos, new_state, UpdateFlags::ALL, UPDATE_LIMIT);
    play_block_sound(
        world,
        pos,
        if signal {
            "minecraft:block.shelf.activate"
        } else {
            "minecraft:block.shelf.deactivate"
        },
    );
    let event = if signal {
        GameEvent::BLOCK_ACTIVATE
    } else {
        GameEvent::BLOCK_DEACTIVATE
    };
    world.post_game_event(
        event,
        block_center(pos),
        &GameEventContext::of_state(new_state),
    );
}

/// `onPlace`: a powered shelf joins its chain, an unpowered one leaves its neighbours.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if get_bool(state, "powered") {
        update_self_and_neighbors_on_powering_up(world, pos, state, old_state);
    } else {
        update_neighbors_after_powering_down(world, pos, state);
    }
}

/// `affectNeighborsAfterRemoval`: the comparators hear the removed shelf
/// (`Containers.updateNeighboursAfterDestroy`), then its neighbours leave it.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    update_neighbour_for_output_signal(world, pos, block_id(old_state));
    update_neighbors_after_powering_down(world, pos, old_state);
}

/// Whether the block entity at `pos` is a shelf's.
fn has_shelf(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.block_entity(pos).is_some_and(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
            == Some("minecraft:shelf")
    })
}

/// The three slots of the shelf at `pos` (`None` without its block entity).
pub fn slots(world: &dyn BlockWorld, pos: BlockPos) -> Option<Vec<ItemSlot>> {
    if !has_shelf(world, pos) {
        return None;
    }
    let nbt = &world.block_entity(pos)?.nbt;
    Some(nbt.list(ITEMS).map_or_else(
        || vec![ItemSlot::Empty; SLOTS],
        |list| decode_slot_list(list, SLOTS).0,
    ))
}

/// Writes the shelf's `Items` (the chunk becomes unsaved).
fn write_slots(world: &mut dyn BlockWorld, pos: BlockPos, slots: &[ItemSlot]) {
    let Ok(list) = encode_slot_list(slots) else {
        return;
    };
    if let Some(entity) = world.block_entity_mut(pos) {
        entity.nbt.insert(ITEMS, Tag::List(list));
    }
}

/// `ShelfBlockEntity.setChanged(event)`: the comparators hear it, then the block goes to the
/// clients (`sendBlockUpdated`: its block entity data); a `Some` event is posted with the
/// shelf's state.
fn set_changed(world: &mut dyn BlockWorld, pos: BlockPos, event: Option<GameEvent>) {
    let state = world.state(pos);
    if !plank_data::blocks::is_air(state) {
        update_neighbour_for_output_signal(world, pos, block_id(state));
    }
    world.block_changed(pos);
    if let Some(event) = event {
        world.post_game_event(event, block_center(pos), &GameEventContext::of_state(state));
    }
}

/// `ShelfBlockEntity.setChanged()` with no event given, as a command that writes the
/// shelf's data runs it: `block_activate` with the shelf's state. Nothing where there is no
/// shelf.
pub fn data_changed(world: &mut dyn BlockWorld, pos: BlockPos) {
    if has_shelf(world.as_dyn(), pos) {
        set_changed(world, pos, Some(GameEvent::BLOCK_ACTIVATE));
    }
}

/// `SelectableSlotContainer.getSection`: which of `sections` equal parts of 16 pixels
/// `coordinate` (0 to 1) falls in, clamped.
fn section(coordinate: f32, sections: i32) -> i32 {
    let pixel = coordinate * 16.0;
    #[allow(clippy::cast_precision_loss, reason = "Java's (float) int")]
    let size = 16.0 / sections as f32;
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
    let index = (pixel / size).floor() as i32;
    index.clamp(0, sections - 1)
}

/// `getHitSlot`: the slot a click on the shelf's front face (`facing`) points at: one row of
/// three columns, left to right as the player sees them; `None` for another face.
pub fn hit_slot(hit: &Hit, facing: Direction) -> Option<usize> {
    hit_slot_grid(hit, facing, 1, 3)
}

/// `SelectableSlotContainer.getHitSlot` for a `rows` × `columns` grid on the front
/// face (`facing`): rows run top to bottom, columns as the player sees them.
pub fn hit_slot_grid(hit: &Hit, facing: Direction, rows: i32, columns: i32) -> Option<usize> {
    if hit.face != facing {
        return None;
    }
    let front = relative(hit.pos, hit.face);
    let along_x = hit.location.x - f64::from(front.x);
    let height = hit.location.y - f64::from(front.y);
    let along_z = hit.location.z - f64::from(front.z);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the hit coordinates are floats"
    )]
    let (across, up) = match hit.face {
        Direction::North => ((1.0 - along_x) as f32, height as f32),
        Direction::South => (along_x as f32, height as f32),
        Direction::West => (along_z as f32, height as f32),
        Direction::East => ((1.0 - along_z) as f32, height as f32),
        Direction::Down | Direction::Up => return None,
    };
    let row = section(1.0 - up, rows);
    let column = section(across, columns);
    usize::try_from(column + row * columns).ok()
}

/// `swapHotbar`: the shelves of the chain of the powered shelf at `pos` swap their slots with
/// the hotbar, the last shelf with hotbar slots 6–8, the one before with 3–5, the first of
/// three with 0–2; every shelf of the chain calls `setChanged`. Returns whether anything moved
/// (nothing for a shelf that is not connectable). Undecodable slots stay where they are.
pub fn swap_hotbar(world: &mut dyn BlockWorld, pos: BlockPos, hotbar: &mut [ItemStack; 9]) -> bool {
    let chain = connected_to(world.as_dyn(), pos);
    let mut any = false;
    for (index, &part) in chain.iter().enumerate() {
        let Some(mut slots) = slots(world.as_dyn(), part) else {
            continue;
        };
        for (slot, shelf_slot) in slots.iter_mut().enumerate() {
            let Some(hotbar_slot) = (9 + slot).checked_sub((chain.len() - index) * SLOTS) else {
                continue;
            };
            if shelf_slot.is_locked() {
                continue;
            }
            let placed = std::mem::take(&mut hotbar[hotbar_slot]);
            let removed = std::mem::replace(shelf_slot, ItemSlot::from_stack(placed.clone()))
                .stack()
                .cloned()
                .unwrap_or(ItemStack::EMPTY);
            if !placed.is_empty() || !removed.is_empty() {
                any = true;
            }
            hotbar[hotbar_slot] = removed;
        }
        write_slots(world, part, &slots);
        set_changed(world, part, Some(GameEvent::ENTITY_INTERACT));
    }
    any
}

/// `ShelfBlock.useItemOn` with `stack` in `hand` (see the module documentation). A powered
/// shelf swaps its chain with the hotbar the use context lends ([`swap_hotbar`]): when
/// anything moved, `block.shelf.multi_swap` and a server success; otherwise (or without a
/// hotbar in the context) the click is consumed. The held `stack` is the context's copy of
/// the selected slot: the caller keeps the hotbar's version of it.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    if hand == Hand::Off || !has_shelf(world.as_dyn(), pos) {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    let Some(slot) = hit_slot(&hit, facing(state)) else {
        return Some(UseOutcome::of(InteractionResult::Pass));
    };
    if get_bool(state, "powered") {
        let swapped = context
            .hotbar
            .as_deref_mut()
            .is_some_and(|hotbar| swap_hotbar(world, pos, hotbar));
        if !swapped {
            return Some(UseOutcome::of(InteractionResult::Consume));
        }
        play_block_sound(world, pos, "minecraft:block.shelf.multi_swap");
        return Some(UseOutcome::of(InteractionResult::Success(
            SwingSource::Server,
        )));
    }
    let mut slots = slots(world.as_dyn(), pos)?;
    if slots[slot].is_locked() {
        return Some(UseOutcome::of(InteractionResult::Consume));
    }
    // `swapSingleItem`: the held stack goes in, the slot's stack comes out.
    let held = stack.clone();
    let removed = std::mem::replace(&mut slots[slot], ItemSlot::from_stack(held.clone()))
        .stack()
        .cloned()
        .unwrap_or(ItemStack::EMPTY);
    *stack = if context.placer.infinite_materials() && removed.is_empty() {
        held.clone()
    } else {
        removed.clone()
    };
    write_slots(world, pos, &slots);
    // `swapSingleItem`'s event: suppressed when the stack now in the selected hotbar
    // slot (`*stack`) has use effects with interaction vibrations off (a spear).
    let suppressed = matches!(
        stack.get(ComponentType::USE_EFFECTS),
        Some(ComponentValue::UseEffects(effects)) if !effects.interact_vibrations
    );
    set_changed(
        world,
        pos,
        (!suppressed).then_some(GameEvent::ITEM_INTERACT_FINISH),
    );
    let sound = if !removed.is_empty() {
        if held.is_empty() {
            "minecraft:block.shelf.take_item"
        } else {
            "minecraft:block.shelf.single_swap"
        }
    } else if held.is_empty() {
        return Some(UseOutcome::of(InteractionResult::Pass));
    } else {
        "minecraft:block.shelf.place_item"
    };
    play_block_sound(world, pos, sound);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Server,
    )))
}

/// `ShelfBlock.useWithoutItem` (vanilla's default): shelves do everything in
/// [`use_item_on`], so this answers `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}

/// `getAnalogOutputSignal(level, pos, direction)`: towards the reader behind the shelf
/// (`direction` is the opposite of its facing), bit 0, 1 and 2 for its occupied slots 0, 1
/// and 2; 0 towards any other side.
pub fn analog_output(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if direction != facing(state).opposite() {
        return 0;
    }
    slots(world, pos).map_or(0, |slots| {
        slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| !slot.is_empty())
            .fold(0, |bits, (index, _)| bits | (1 << index))
    })
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;

    /// Three oak shelves facing south in a row: west (left), middle, east (right).
    const WEST: BlockPos = BlockPos::new(1, -60, 2);
    const MIDDLE: BlockPos = BlockPos::new(2, -60, 2);
    const EAST: BlockPos = BlockPos::new(3, -60, 2);

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    fn placer(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 0.0,
            eyes: Vec3::new(2.5, -58.38, 4.5),
            feet: Vec3::new(2.5, -60.0, 4.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// A click on the front (south) face of the shelf at `pos`, `x` across it from the west.
    fn front(pos: BlockPos, x: f64) -> Hit {
        Hit {
            pos,
            face: Direction::South,
            location: Vec3::new(
                f64::from(pos.x) + x,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 1.0,
            ),
            inside: false,
        }
    }

    fn click(
        world: &mut MemoryWorld,
        mode: GameMode,
        hand: Hand,
        held: &mut ItemStack,
        hit: Hit,
    ) -> InteractionResult {
        click_with_hotbar(world, mode, hand, held, hit, None)
    }

    /// [`click`] with the player's hotbar lent to the use context.
    fn click_with_hotbar(
        world: &mut MemoryWorld,
        mode: GameMode,
        hand: Hand,
        held: &mut ItemStack,
        hit: Hit,
        hotbar: Option<&mut [ItemStack; 9]>,
    ) -> InteractionResult {
        let who = placer(mode);
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar,
        };
        let state = world.state(hit.pos);
        use_item_on(world, &mut context, hand, held, state, hit)
            .unwrap()
            .result
    }

    /// The sound names pushed since the last call.
    fn take_sounds(world: &mut MemoryWorld) -> Vec<&'static str> {
        let sounds = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::Sound { sound, .. } => sounds.entry(sound),
                _ => None,
            })
            .collect()
    }

    fn items(world: &MemoryWorld, pos: BlockPos) -> Vec<Option<ItemStack>> {
        slots(world, pos)
            .unwrap()
            .iter()
            .map(|slot| slot.stack().cloned())
            .collect()
    }

    fn part(world: &MemoryWorld, pos: BlockPos) -> Part {
        Part::of(world.state(pos)).unwrap()
    }

    fn powered(world: &MemoryWorld, pos: BlockPos) -> bool {
        get_bool(world.state(pos), "powered")
    }

    /// D35 (`ShelfBlock`): unpowered, a click on the front swaps the held stack with the
    /// column's slot (sounds by what moved; creative keeps the stack placed into an empty
    /// slot; an empty hand on an empty slot passes; the off hand and other faces pass); every
    /// swap is a `setChanged` that sends the block. A neighbour signal powers a shelf (with its
    /// sound); powered shelves facing the same way chain up to three, left end first; a chain
    /// swaps with the hotbar; losing the signal disconnects its neighbours. The comparator
    /// behind reads the occupied slots as bits.
    #[test]
    #[allow(clippy::too_many_lines, reason = "three shelves through their life")]
    fn shelf_swap_power() {
        let mut world = MemoryWorld::new();
        let shelf = plank_data::blocks::block("minecraft:oak_shelf")
            .unwrap()
            .state_with(&[("facing", "south")])
            .unwrap();
        for pos in [WEST, MIDDLE, EAST] {
            world.set_block_default(pos, shelf, UpdateFlags::ALL);
        }
        world.listen(MIDDLE, 16);
        world.context().events.drain().for_each(drop);
        world.mark_saved(MIDDLE.chunk());
        let changed = world.changed().len();

        // Stone into the middle column of the middle shelf: the hand empties.
        let mut held = stack("minecraft:stone", 5);
        let result = click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut held,
            front(MIDDLE, 0.5),
        );
        assert_eq!(result, InteractionResult::Success(SwingSource::Server));
        assert!(held.is_empty());
        assert_eq!(
            items(&world, MIDDLE),
            [None, Some(stack("minecraft:stone", 5)), None]
        );
        assert_eq!(
            take_sounds(&mut world),
            ["minecraft:block.shelf.place_item"]
        );
        assert!(world.chunk(MIDDLE.chunk()).unwrap().is_unsaved());
        assert_eq!(&world.changed()[changed..], &[MIDDLE]);
        // GX: the swap posts `item_interact_finish` with the shelf's state.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::ITEM_INTERACT_FINISH);
        assert_eq!(posts[0].origin, block_center(MIDDLE));
        // The comparator behind (north of a south-facing shelf) reads bit 1; the others 0.
        assert_eq!(
            analog_output(&world, shelf, MIDDLE, Direction::North),
            0b010
        );
        assert_eq!(analog_output(&world, shelf, MIDDLE, Direction::South), 0);
        assert_eq!(analog_output(&world, shelf, MIDDLE, Direction::East), 0);
        // Taken back with an empty hand.
        let result = click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut held,
            front(MIDDLE, 0.6),
        );
        assert_eq!(result, InteractionResult::Success(SwingSource::Server));
        assert_eq!(held, stack("minecraft:stone", 5));
        assert_eq!(take_sounds(&mut world), ["minecraft:block.shelf.take_item"]);
        // Swapped with dirt in the west column.
        click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut held,
            front(MIDDLE, 0.1),
        );
        take_sounds(&mut world);
        let mut dirt = stack("minecraft:dirt", 2);
        click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut dirt,
            front(MIDDLE, 0.2),
        );
        assert_eq!(dirt, stack("minecraft:stone", 5));
        assert_eq!(
            take_sounds(&mut world),
            ["minecraft:block.shelf.single_swap"]
        );
        assert_eq!(
            analog_output(&world, shelf, MIDDLE, Direction::North),
            0b001
        );
        // An empty hand on an empty slot passes; so do the off hand and the top face.
        let mut empty = ItemStack::EMPTY;
        assert_eq!(
            click(
                &mut world,
                GameMode::Survival,
                Hand::Main,
                &mut empty,
                front(MIDDLE, 0.9)
            ),
            InteractionResult::Pass
        );
        assert_eq!(
            click(
                &mut world,
                GameMode::Survival,
                Hand::Off,
                &mut dirt,
                front(MIDDLE, 0.9)
            ),
            InteractionResult::Pass
        );
        let top = Hit {
            face: Direction::Up,
            ..front(MIDDLE, 0.9)
        };
        assert_eq!(
            click(&mut world, GameMode::Survival, Hand::Main, &mut dirt, top),
            InteractionResult::Pass
        );
        // Creative keeps the stack it puts into an empty slot.
        let mut apple = stack("minecraft:apple", 1);
        click(
            &mut world,
            GameMode::Creative,
            Hand::Main,
            &mut apple,
            front(MIDDLE, 0.9),
        );
        assert_eq!(apple, stack("minecraft:apple", 1));
        assert_eq!(
            items(&world, MIDDLE),
            [
                Some(stack("minecraft:dirt", 2)),
                None,
                Some(stack("minecraft:apple", 1))
            ]
        );
        take_sounds(&mut world);

        // Power: a redstone block behind each shelf, middle first, then west, then east.
        let redstone = plank_data::blocks::default_state("minecraft:redstone_block").unwrap();
        let behind = |pos: BlockPos| relative(pos, Direction::North);
        world.take_game_events();
        world.set_block_default(behind(MIDDLE), redstone, UpdateFlags::ALL);
        assert!(powered(&world, MIDDLE));
        assert_eq!(part(&world, MIDDLE), Part::Unconnected);
        assert_eq!(take_sounds(&mut world), ["minecraft:block.shelf.activate"]);
        // GX: the power posts `block_activate` with the new state.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_ACTIVATE);
        assert_eq!(posts[0].origin, block_center(MIDDLE));
        assert_eq!(posts[0].context.affected_state, Some(world.state(MIDDLE)));
        world.set_block_default(behind(WEST), redstone, UpdateFlags::ALL);
        assert_eq!(
            (part(&world, WEST), part(&world, MIDDLE)),
            (Part::Left, Part::Right)
        );
        world.set_block_default(behind(EAST), redstone, UpdateFlags::ALL);
        assert_eq!(
            [part(&world, WEST), part(&world, MIDDLE), part(&world, EAST)],
            [Part::Left, Part::Center, Part::Right]
        );
        assert_eq!(connected_to(&world, EAST), [WEST, MIDDLE, EAST]);
        // A powered shelf's click needs the hotbar: consumed without one.
        assert_eq!(
            click(
                &mut world,
                GameMode::Survival,
                Hand::Main,
                &mut dirt,
                front(MIDDLE, 0.5)
            ),
            InteractionResult::Consume
        );
        // The chain swaps with the hotbar: west 0–2, middle 3–5, east 6–8.
        let mut hotbar: [ItemStack; 9] = std::array::from_fn(|i| {
            if i == 4 {
                ItemStack::EMPTY
            } else {
                stack("minecraft:oak_planks", i32::try_from(i).unwrap() + 1)
            }
        });
        take_sounds(&mut world);
        assert_eq!(
            click_with_hotbar(
                &mut world,
                GameMode::Survival,
                Hand::Main,
                &mut dirt,
                front(MIDDLE, 0.5),
                Some(&mut hotbar),
            ),
            InteractionResult::Success(SwingSource::Server)
        );
        assert_eq!(
            take_sounds(&mut world),
            ["minecraft:block.shelf.multi_swap"]
        );
        assert_eq!(hotbar[3], stack("minecraft:dirt", 2));
        assert!(hotbar[4].is_empty());
        assert_eq!(hotbar[5], stack("minecraft:apple", 1));
        assert!(hotbar[0].is_empty() && hotbar[8].is_empty());
        assert_eq!(
            items(&world, WEST),
            [
                Some(stack("minecraft:oak_planks", 1)),
                Some(stack("minecraft:oak_planks", 2)),
                Some(stack("minecraft:oak_planks", 3))
            ]
        );
        assert_eq!(
            items(&world, MIDDLE),
            [
                Some(stack("minecraft:oak_planks", 4)),
                None,
                Some(stack("minecraft:oak_planks", 6))
            ]
        );
        assert_eq!(
            analog_output(&world, shelf, MIDDLE, Direction::North),
            0b101
        );

        // The middle shelf loses its signal: unconnected, its neighbours let go of it.
        take_sounds(&mut world);
        world.set_block_default(behind(MIDDLE), shelf_air(), UpdateFlags::ALL);
        assert!(!powered(&world, MIDDLE));
        assert_eq!(
            take_sounds(&mut world),
            ["minecraft:block.shelf.deactivate"]
        );
        assert_eq!(
            [part(&world, WEST), part(&world, MIDDLE), part(&world, EAST)],
            [Part::Unconnected; 3]
        );
        // A lone powered shelf swaps with hotbar 6–8.
        let mut hotbar: [ItemStack; 9] = std::array::from_fn(|_| ItemStack::EMPTY);
        assert!(swap_hotbar(&mut world, EAST, &mut hotbar));
        assert_eq!(hotbar[6], stack("minecraft:oak_planks", 7));
        // Nothing to swap (an empty hotbar against the emptied shelf): consumed, no sound.
        assert_eq!(items(&world, EAST), [None, None, None]);
        let mut empty: [ItemStack; 9] = std::array::from_fn(|_| ItemStack::EMPTY);
        let mut empty_hand = ItemStack::EMPTY;
        take_sounds(&mut world);
        assert_eq!(
            click_with_hotbar(
                &mut world,
                GameMode::Survival,
                Hand::Main,
                &mut empty_hand,
                front(EAST, 0.5),
                Some(&mut empty),
            ),
            InteractionResult::Consume
        );
        assert!(take_sounds(&mut world).is_empty());
    }

    fn shelf_air() -> u16 {
        plank_data::blocks::default_state("minecraft:air").unwrap()
    }

    /// `getHitSlot`: the column as the player sees it, for each facing; other faces miss.
    #[test]
    fn hit_slot_by_facing() {
        let pos = BlockPos::new(0, 0, 0);
        let at = |face: Direction, x: f64, z: f64| Hit {
            pos,
            face,
            location: Vec3::new(x, 0.5, z),
            inside: false,
        };
        assert_eq!(
            hit_slot(&at(Direction::South, 0.1, 1.0), Direction::South),
            Some(0)
        );
        assert_eq!(
            hit_slot(&at(Direction::South, 0.9, 1.0), Direction::South),
            Some(2)
        );
        // North: mirrored.
        assert_eq!(
            hit_slot(&at(Direction::North, 0.1, 0.0), Direction::North),
            Some(2)
        );
        assert_eq!(
            hit_slot(&at(Direction::West, 0.0, 0.1), Direction::West),
            Some(0)
        );
        assert_eq!(
            hit_slot(&at(Direction::East, 1.0, 0.1), Direction::East),
            Some(2)
        );
        assert_eq!(
            hit_slot(&at(Direction::East, 1.0, 0.5), Direction::East),
            Some(1)
        );
        assert_eq!(
            hit_slot(&at(Direction::South, 0.1, 1.0), Direction::North),
            None
        );
    }

    /// `swapSingleItem`: the finish vibration is suppressed when the stack landing in
    /// the selected hotbar slot has use effects that disable interaction vibrations
    /// (a spear taken from the shelf); bread taken the same way still posts it.
    #[test]
    fn single_swap_suppresses_the_finish_for_a_spear() {
        let mut world = MemoryWorld::new();
        let shelf = plank_data::blocks::block("minecraft:oak_shelf")
            .unwrap()
            .state_with(&[("facing", "south")])
            .unwrap();
        world.set_block_default(MIDDLE, shelf, UpdateFlags::ALL);
        world.listen(MIDDLE, 16);
        world.context().events.drain().for_each(drop);

        // Put a spear in the west slot and bread in the east slot.
        let mut spear = stack("minecraft:iron_spear", 1);
        click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut spear,
            front(MIDDLE, 0.1),
        );
        let mut bread = stack("minecraft:bread", 1);
        click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut bread,
            front(MIDDLE, 0.9),
        );
        world.take_game_events();
        take_sounds(&mut world);

        // Taking the spear back: no finish post.
        let mut empty = ItemStack::EMPTY;
        click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut empty,
            front(MIDDLE, 0.1),
        );
        assert_eq!(empty, stack("minecraft:iron_spear", 1));
        assert!(
            world.take_game_events().is_empty(),
            "the spear suppresses the finish vibration"
        );

        // Taking the bread back: the finish posts with the shelf's state.
        let mut empty = ItemStack::EMPTY;
        click(
            &mut world,
            GameMode::Survival,
            Hand::Main,
            &mut empty,
            front(MIDDLE, 0.9),
        );
        assert_eq!(empty, stack("minecraft:bread", 1));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::ITEM_INTERACT_FINISH]
        );
        assert_eq!(posts[0].context.affected_state, Some(world.state(MIDDLE)));
    }

    /// `setChanged()` after a command wrote the data: `block_activate` with the shelf's
    /// state and no source, only where a shelf is.
    #[test]
    fn written_data_posts_block_activate() {
        let mut world = MemoryWorld::new();
        let shelf = plank_data::blocks::default_state("minecraft:oak_shelf").expect("shelf");
        world.set_block_default(MIDDLE, shelf, UpdateFlags::ALL);
        world.listen(MIDDLE, 16);
        world.take_game_events();

        data_changed(&mut world, MIDDLE);
        data_changed(&mut world, EAST);

        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_ACTIVATE);
        assert_eq!(posts[0].origin, block_center(MIDDLE));
        assert_eq!(posts[0].context.source, None);
        assert_eq!(posts[0].context.affected_state, Some(world.state(MIDDLE)));
    }
}
