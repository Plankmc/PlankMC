//! Analog outputs, the comparator inputs (M9 design D25, RS §1.5).
//!
//! [`has_analog_output`] is the probe's per-state flag (D33). [`analog_output`] answers by
//! block:
//!
//! * containers of the live store (chests of every kind, barrels, shulker boxes, dispensers,
//!   droppers, hoppers, and since M9b furnaces, smokers, blast furnaces and brewing stands,
//!   design D25): [`block_entity::container_fill`](crate::block_entity::container_fill), the
//!   fill formula ([`fill_signal`]) over the container's live slots, a chest combined with its
//!   other half. A chest that cannot be opened (a conductor above it or above its other half)
//!   reads 0, as vanilla's comparator reads chests through the same combiner as the menu;
//! * the crafter: the number of slots that hold an item or are disabled, from its NBT
//!   (`Items`, `disabled_slots`), which the store's write-through keeps current (D15);
//! * from the state: cauldrons (`level`, lava 3), the composter, cakes (`(7 − bites) × 2`),
//!   candle cakes (14), end portal frames, respawn anchors (scaled charges), beehives and bee
//!   nests (`honey_level`), copper golem statues (pose + 1), copper bulbs (15 when lit);
//! * from the block entity's NBT: chiseled bookshelves (last interacted slot + 1), command
//!   blocks (`SuccessCount`), active sculk sensors (the last vibration frequency), decorated
//!   pots (the fill formula over their one item);
//! * from the live store (M9b design D35): jukeboxes (their disc's song's comparator output,
//!   [`jukebox::analog_output`]) and lecterns with a book (the page's progress through it,
//!   [`lectern::analog_output`]);
//! * shelves answer only a reader behind them ([`analog_output_towards`] with the direction
//!   from the shelf to its reader: the bits of their three occupied slots,
//!   [`shelf::analog_output`]); the direction-less hook gives them 0;
//! * 0: creaking hearts (the value follows a creaking, an entity) and detector rails
//!   (minecarts, M10). Item frames are entities (M10).
//!
//! [`affect_neighbors_after_removal`] is the removal side: containers and the other blocks
//! vanilla routes through `Containers.updateNeighboursAfterDestroy` tell the comparators around
//! them; powered lecterns and active sculk sensors update their neighbours.

use plank_items::ItemSlot;
use plank_items::slot::decode_slot_list;
use plank_nbt::Compound;
use plank_types::BlockPos;

use super::signal::{MAX_SIGNAL, update_neighbour_for_output_signal};
use crate::block_entity::{jukebox, lectern};
use crate::blocks::reactor::{AnalogKind, CauldronKind, Reactor, reactor};
use crate::blocks::shelf;
use crate::container::{ChestCombine, ContainerKind, resolve_chest};
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// `Container.getMaxStackSize()`: the stack limit of every container slot (99), lowered by
/// the item's own `max_stack_size`.
pub const CONTAINER_MAX_STACK: i32 = 99;

/// `hasAnalogOutputSignal`: the probe's per-state flag.
pub fn has_analog_output(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.analog_output)
}

/// `getAnalogOutputSignal`, 0–15, for a state with an analog output (see the module
/// documentation). Mutable: a container may be decoded into the live store.
pub fn analog_output(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    use AnalogKind as A;
    use Reactor as R;
    match reactor(state) {
        R::OpenerContainer
        | R::TrappedChest
        | R::Hopper
        | R::Dispenser
        | R::Dropper
        | R::Furnace
        | R::BrewingStand
        | R::Analog(A::ShulkerBox) => store_container(world, state, pos),
        R::Crafter => crafter(world.as_dyn(), state, pos),
        R::CopperBulb => {
            // Vanilla reads the level's state, not the one it was given.
            if property(world.state(pos), "lit") == Some("true") {
                MAX_SIGNAL
            } else {
                0
            }
        }
        // M11c2 CK: the creaking heart's signal is its block entity's.
        R::Analog(A::CreakingHeart) => {
            crate::blocks::creaking_heart::analog_output(world, state, pos)
        }
        R::Analog(A::DecoratedPot) => {
            // `getTheItem` unpacks a pending loot table before the fill is read.
            crate::loot::container::unpack_block_entity(world, pos, None);
            by_kind(world.as_dyn(), state, pos, A::DecoratedPot)
        }
        R::Analog(kind) => by_kind(world.as_dyn(), state, pos, kind),
        // M10 gave cakes and respawn anchors their own reactors (design D46).
        R::Cake if property(state, "bites").is_some() => {
            by_kind(world.as_dyn(), state, pos, A::Cake)
        }
        R::Cake => by_kind(world.as_dyn(), state, pos, A::CandleCake),
        R::RespawnAnchor => by_kind(world.as_dyn(), state, pos, A::RespawnAnchor),
        R::Cauldron(kind) => cauldron(state, kind),
        R::Composter => int_property(state, "level"),
        R::Lectern => lectern::analog_output(world, state, pos),
        R::Jukebox => jukebox::analog_output(world, pos),
        R::Rail(crate::blocks::reactor::RailKind::Detector) => {
            crate::rail::detector::analog_output(world, state, pos)
        }
        _ => 0,
    }
}

/// `getAnalogOutputSignal(level, pos, direction)`: [`analog_output`], except that a shelf
/// answers by `direction`, the direction from the block to the reader (a comparator passes
/// the opposite of its facing).
pub fn analog_output_towards(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if reactor(state) == Reactor::Shelf {
        return shelf::analog_output(world.as_dyn(), state, pos, direction);
    }
    analog_output(world, state, pos)
}

/// A cauldron's level (lava 3; the empty cauldron 0).
fn cauldron(state: u16, kind: CauldronKind) -> i32 {
    match kind {
        CauldronKind::Lava => 3,
        // Water and powder snow: their level.
        CauldronKind::Water | CauldronKind::PowderSnow => int_property(state, "level"),
        CauldronKind::Empty => 0,
    }
}

/// `AbstractContainerMenu.getRedstoneSignalFromContainer` over a container's slots: the
/// fill `f` = Σ count / min(99, max stack) over the slots, divided by the number of slots,
/// gives `floor(f × 14) + (f > 0 ? 1 : 0)`, computed in `float` like vanilla. A locked slot
/// (an entry Plank could not decode) counts with its bare item.
pub fn fill_signal<'a>(slots: impl IntoIterator<Item = &'a ItemSlot>) -> i32 {
    let mut total = 0.0_f32;
    let mut size = 0_usize;
    for slot in slots {
        size += 1;
        let (count, max) = match slot {
            ItemSlot::Empty => continue,
            ItemSlot::Stack(stack) => (stack.count(), stack.max_stack_size()),
            ItemSlot::Locked(raw) => {
                let view = raw.client_view();
                if view.is_empty() {
                    continue;
                }
                (view.count(), view.max_stack_size())
            }
        };
        total += java_float(count) / java_float(CONTAINER_MAX_STACK.min(max).max(1));
    }
    if size == 0 {
        return 0;
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "Java's float division by the int slot count"
    )]
    let size = size as f32;
    lerp_discrete(total / size, 0, MAX_SIGNAL)
}

/// Java's `(float) int`.
#[allow(clippy::cast_precision_loss, reason = "Java's (float) int")]
fn java_float(value: i32) -> f32 {
    value as f32
}

/// `Mth.floor(float)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) float saturates like Rust's cast"
)]
fn java_floor(value: f32) -> i32 {
    value.floor() as i32
}

/// `Mth.lerpDiscrete(alpha, p0, p1)`: `p0 + floor(alpha × (p1 − p0 − 1)) + (alpha > 0 ? 1 : 0)`.
fn lerp_discrete(alpha: f32, p0: i32, p1: i32) -> i32 {
    p0 + java_floor(alpha * java_float(p1 - p0 - 1)) + i32::from(alpha > 0.0)
}

fn property(state: u16, name: &str) -> Option<&'static str> {
    plank_data::blocks::property_of(state, name)
}

/// An integer property of `state` (0 when absent).
fn int_property(state: u16, name: &str) -> i32 {
    property(state, name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// The NBT of the block entity at `pos`, when it is the type the block of `state` expects
/// (vanilla's `instanceof` checks).
fn entity_nbt(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> Option<&Compound> {
    world
        .block_entity(pos)
        .filter(|entity| plank_world::is_valid_for(entity.kind, state))
        .map(|entity| &entity.nbt)
}

/// The `Items` list of `nbt` decoded into `size` slots.
fn items(nbt: &Compound, size: usize) -> Vec<ItemSlot> {
    nbt.list("Items").map_or_else(
        || vec![ItemSlot::Empty; size],
        |list| decode_slot_list(list, size).0,
    )
}

/// A container of the live store, through `container_fill`; a blocked chest reads 0.
fn store_container(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let Some(kind) = ContainerKind::of_state(state) else {
        return 0;
    };
    if !kind.has_items() {
        // The ender chest: no analog output.
        return 0;
    }
    // `ChestBlock.getAnalogOutputSignal` combines the chest with the blocked test, like the
    // menu: a chest (or its other half) under a conductor gives no container, so 0.
    if kind.is_chest()
        && matches!(
            resolve_chest(world.as_dyn(), pos, state, false),
            ChestCombine::None
        )
    {
        return 0;
    }
    crate::block_entity::container_fill(world, pos)
}

/// `CrafterBlockEntity.getRedstoneSignal`: the slots that hold an item or are disabled. A
/// slot can only be disabled while empty, and indices outside 0–8 are ignored.
fn crafter(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let Some(nbt) = entity_nbt(world, pos, state) else {
        return 0;
    };
    let slots = items(nbt, 9);
    let disabled = nbt.int_array("disabled_slots").unwrap_or(&[]);
    let count = (0_i32..9)
        .zip(&slots)
        .filter(|(index, slot)| !slot.is_empty() || disabled.contains(index))
        .count();
    i32::try_from(count).unwrap_or(0)
}

/// The analog output of a [`Reactor::Analog`] block other than the shulker box.
fn by_kind(world: &dyn BlockWorld, state: u16, pos: BlockPos, kind: AnalogKind) -> i32 {
    use AnalogKind as A;
    match kind {
        // The creaking heart is answered by its block entity before `by_kind` (M11c2 CK).
        A::ShulkerBox | A::CreakingHeart => 0,
        A::Cake => (7 - int_property(state, "bites")) * 2,
        A::CandleCake => 14,
        A::EndPortalFrame => {
            if property(state, "eye") == Some("true") {
                MAX_SIGNAL
            } else {
                0
            }
        }
        A::RespawnAnchor => {
            // `getScaledChargeLevel(state, 15)`: floor(charges / 4 × 15) in float.
            java_floor(java_float(int_property(state, "charges")) / 4.0 * java_float(MAX_SIGNAL))
        }
        A::Beehive => int_property(state, "honey_level"),
        A::ChiseledBookshelf => entity_nbt(world, pos, state)
            .map_or(0, |nbt| nbt.int("last_interacted_slot").unwrap_or(-1) + 1),
        A::CopperGolemStatue => match property(state, "copper_golem_pose") {
            Some("sitting") => 2,
            Some("running") => 3,
            Some("star") => 4,
            // `standing`, the first pose.
            _ => 1,
        },
        A::CommandBlock => {
            entity_nbt(world, pos, state).map_or(0, |nbt| nbt.int("SuccessCount").unwrap_or(0))
        }
        A::SculkSensor => {
            if property(state, "sculk_sensor_phase") == Some("active") {
                entity_nbt(world, pos, state)
                    .map_or(0, |nbt| nbt.int("last_vibration_frequency").unwrap_or(0))
            } else {
                0
            }
        }
        A::DecoratedPot => entity_nbt(world, pos, state).map_or(0, |nbt| {
            let item = nbt
                .compound("item")
                .map_or(ItemSlot::Empty, ItemSlot::from_nbt);
            fill_signal([&item])
        }),
    }
}

/// `affectNeighborsAfterRemoval` of containers and analog blocks (the reactor routes chests,
/// barrels, ender chests, trapped chests, hoppers, dispensers, droppers, crafters, furnaces,
/// brewing stands, cauldrons, composters, jukeboxes, lecterns and every [`Reactor::Analog`]
/// block here):
///
/// * the blocks that call `Containers.updateNeighboursAfterDestroy` (every container,
///   chiseled bookshelves, creaking hearts, decorated pots, jukeboxes) and copper golem
///   statues: [`update_neighbour_for_output_signal`] from the removed block;
/// * a powered lectern: a six-neighbour update around the block below it;
/// * an active sculk sensor: six-neighbour updates around itself, then around the block below;
/// * the others (ender chests, cauldrons, composters, cakes, end portal frames, respawn anchors,
///   beehives, command blocks): nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    use AnalogKind as A;
    use Reactor as R;
    // Block entities never move with pistons; vanilla ignores the flag here.
    let _ = moved_by_piston;
    let block = block_id(old_state);
    match reactor(old_state) {
        R::OpenerContainer => {
            if ContainerKind::of_state(old_state).is_some_and(ContainerKind::has_items) {
                update_neighbour_for_output_signal(world, pos, block);
            }
        }
        R::TrappedChest
        | R::Hopper
        | R::Dispenser
        | R::Dropper
        | R::Crafter
        | R::Furnace
        | R::BrewingStand
        | R::Jukebox => {
            update_neighbour_for_output_signal(world, pos, block);
        }
        R::Analog(
            A::ShulkerBox
            | A::ChiseledBookshelf
            | A::CreakingHeart
            | A::DecoratedPot
            | A::CopperGolemStatue,
        ) => update_neighbour_for_output_signal(world, pos, block),
        R::Lectern if property(old_state, "powered") == Some("true") => {
            updater::update_neighbors_at(world, relative(pos, Direction::Down), block, None);
        }
        R::Analog(A::SculkSensor)
            if property(old_state, "sculk_sensor_phase") == Some("active") =>
        {
            updater::update_neighbors_at(world, pos, block, None);
            updater::update_neighbors_at(world, relative(pos, Direction::Down), block, None);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use plank_data::blocks::{block, default_state};
    use plank_items::components::book::{Filterable, WritableBookContent};
    use plank_items::slot::encode_slot_list;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    use plank_nbt::Tag;
    use plank_world::BlockEntity;

    use super::*;
    use crate::blocks::BlockBehaviour;
    use crate::world::memory::MemoryWorld;

    fn state(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn stack(name: &str, count: i32) -> ItemSlot {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemSlot::from_stack(ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
            count,
        ))
    }

    /// `size` slots with `filled` at the front.
    fn slots(size: usize, filled: &[ItemSlot]) -> Vec<ItemSlot> {
        let mut slots = vec![ItemSlot::Empty; size];
        slots[..filled.len()].clone_from_slice(filled);
        slots
    }

    /// Places `state` at `pos` with a block entity of its type whose NBT gets `keys`.
    fn place(world: &mut MemoryWorld, pos: BlockPos, state: u16, keys: Vec<(&str, Tag)>) {
        world.put(pos, state);
        let kind = plank_world::expected_block_entity(state).unwrap();
        let mut entity = BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
        for (key, value) in keys {
            entity.nbt.insert(key, value);
        }
        world.put_block_entity(pos, entity);
    }

    fn items_tag(slots: &[ItemSlot]) -> Tag {
        Tag::List(encode_slot_list(slots).unwrap())
    }

    /// The analog output of `state` at `pos` through the server's behaviour hooks.
    fn output(world: &mut MemoryWorld, state: u16, pos: BlockPos) -> i32 {
        assert!(
            crate::blocks::vanilla().has_analog_output(state),
            "{state} has an analog output"
        );
        crate::blocks::vanilla().analog_output(world, state, pos)
    }

    const P: BlockPos = BlockPos::new(4, 64, 4);

    #[test]
    fn fill_formula() {
        let none: [&ItemSlot; 0] = [];
        assert_eq!(fill_signal(none), 0, "no slot at all");
        // A hopper (5 slots): 22 items give 1, 23 give 2 (the wiki's table).
        assert_eq!(fill_signal(&slots(5, &[])), 0);
        assert_eq!(fill_signal(&slots(5, &[stack("stone", 1)])), 1);
        assert_eq!(fill_signal(&slots(5, &[stack("stone", 22)])), 1);
        assert_eq!(fill_signal(&slots(5, &[stack("stone", 23)])), 2);
        let full = vec![stack("stone", 64); 5];
        assert_eq!(fill_signal(&full), 15);
        // A chest (27 slots): 123 items give 1, 124 give 2, 246 give 2, 247 give 3.
        let chest = |counts: &[i32]| {
            let filled: Vec<ItemSlot> = counts.iter().map(|&c| stack("stone", c)).collect();
            fill_signal(&slots(27, &filled))
        };
        assert_eq!(chest(&[64, 59]), 1);
        assert_eq!(chest(&[64, 60]), 2);
        assert_eq!(chest(&[64, 64, 64, 54]), 2);
        assert_eq!(chest(&[64, 64, 64, 55]), 3);
        assert_eq!(chest(&[64; 27]), 15);
        // The item's own stack size counts: one sword or 16 ender pearls fill a slot.
        assert_eq!(fill_signal(&slots(5, &[stack("iron_sword", 1)])), 3);
        assert_eq!(fill_signal(&slots(5, &[stack("ender_pearl", 16)])), 3);
        assert_eq!(fill_signal(&slots(5, &[stack("ender_pearl", 8)])), 2);
        // Over-full stacks are not clamped (99 stone in one slot: 99 / 64).
        assert_eq!(fill_signal(&slots(1, &[stack("stone", 99)])), 22);
        // The double chest's 54 slots, first half first.
        let first = slots(27, &[stack("stone", 64)]);
        let second = slots(27, &[]);
        assert_eq!(fill_signal(first.iter().chain(&second)), 1);
    }

    #[test]
    fn analog_by_state() {
        let mut world = MemoryWorld::new();
        let mut at = |state: u16| output(&mut world, state, P);
        // Cauldrons.
        assert_eq!(at(state("cauldron")), 0);
        for level in 1..=3 {
            let l = level.to_string();
            assert_eq!(at(state_with("water_cauldron", &[("level", &l)])), level);
            assert_eq!(
                at(state_with("powder_snow_cauldron", &[("level", &l)])),
                level
            );
        }
        assert_eq!(at(state("lava_cauldron")), 3);
        // Composter, cakes, end portal frames, respawn anchors, beehives.
        for level in 0..=8 {
            let l = level.to_string();
            assert_eq!(at(state_with("composter", &[("level", &l)])), level);
        }
        assert_eq!(at(state_with("cake", &[("bites", "0")])), 14);
        assert_eq!(at(state_with("cake", &[("bites", "6")])), 2);
        assert_eq!(at(state("candle_cake")), 14);
        assert_eq!(at(state("red_candle_cake")), 14);
        assert_eq!(at(state_with("end_portal_frame", &[("eye", "true")])), 15);
        assert_eq!(at(state_with("end_portal_frame", &[("eye", "false")])), 0);
        for (charges, expected) in [(0, 0), (1, 3), (2, 7), (3, 11), (4, 15)] {
            let c = charges.to_string();
            assert_eq!(
                at(state_with("respawn_anchor", &[("charges", &c)])),
                expected
            );
        }
        assert_eq!(at(state_with("beehive", &[("honey_level", "5")])), 5);
        assert_eq!(at(state_with("bee_nest", &[("honey_level", "3")])), 3);
        // Copper golem statues: pose + 1, every oxidation stage.
        for (pose, expected) in [("standing", 1), ("sitting", 2), ("running", 3), ("star", 4)] {
            assert_eq!(
                at(state_with(
                    "copper_golem_statue",
                    &[("copper_golem_pose", pose)]
                )),
                expected
            );
            assert_eq!(
                at(state_with(
                    "waxed_oxidized_copper_golem_statue",
                    &[("copper_golem_pose", pose)]
                )),
                expected
            );
        }
        // Creaking hearts (an entity's distance) and jukeboxes (M9b) read 0.
        assert_eq!(
            at(state_with(
                "creaking_heart",
                &[("creaking_heart_state", "awake")]
            )),
            0
        );
        assert_eq!(at(state("jukebox")), 0);
        // Copper bulbs read the level's state.
        let lit = state_with("copper_bulb", &[("lit", "true")]);
        world.put(P, lit);
        assert_eq!(output(&mut world, lit, P), 15);
        let unlit = state_with("oxidized_copper_bulb", &[("lit", "false")]);
        world.put(P, unlit);
        assert_eq!(output(&mut world, unlit, P), 0);
    }

    #[test]
    fn analog_by_nbt() {
        let mut world = MemoryWorld::new();
        let bookshelf = state("chiseled_bookshelf");
        assert_eq!(output(&mut world, bookshelf, P), 0, "no block entity");
        place(&mut world, P, bookshelf, vec![]);
        assert_eq!(output(&mut world, bookshelf, P), 0, "never used");
        place(
            &mut world,
            P,
            bookshelf,
            vec![("last_interacted_slot", Tag::Int(3))],
        );
        assert_eq!(output(&mut world, bookshelf, P), 4);
        let command = state("command_block");
        place(&mut world, P, command, vec![("SuccessCount", Tag::Int(7))]);
        assert_eq!(output(&mut world, command, P), 7);
        for name in ["sculk_sensor", "calibrated_sculk_sensor"] {
            let active = state_with(name, &[("sculk_sensor_phase", "active")]);
            let cooldown = state_with(name, &[("sculk_sensor_phase", "cooldown")]);
            place(
                &mut world,
                P,
                active,
                vec![("last_vibration_frequency", Tag::Int(11))],
            );
            assert_eq!(output(&mut world, active, P), 11, "{name}");
            world.put(P, cooldown);
            assert_eq!(output(&mut world, cooldown, P), 0, "{name}");
        }
        // Decorated pots: the formula over their one item.
        let pot = state("decorated_pot");
        let item = |slot: &ItemSlot| Tag::Compound(slot.to_nbt().unwrap().unwrap());
        place(
            &mut world,
            P,
            pot,
            vec![("item", item(&stack("stone", 10)))],
        );
        assert_eq!(output(&mut world, pot, P), 3);
        place(&mut world, P, pot, vec![]);
        assert_eq!(output(&mut world, pot, P), 0);
        // A block entity of another type is not read.
        let chest_entity = BlockEntity::new_at(
            plank_world::expected_block_entity(state("chest")).unwrap(),
            P.x,
            P.y,
            P.z,
        )
        .unwrap();
        world.put(P, command);
        world.put_block_entity(P, chest_entity);
        assert_eq!(output(&mut world, command, P), 0);
    }

    #[test]
    fn furnaces_and_brewing_stands_read_their_slots() {
        // The fill formula over the slots (3 for furnaces, 5 for brewing stands), decoded into
        // the live store from the saved `Items`.
        let mut world = MemoryWorld::new();
        for name in ["furnace", "smoker", "blast_furnace"] {
            let furnace = state(name);
            place(&mut world, P, furnace, vec![]);
            assert_eq!(output(&mut world, furnace, P), 0, "{name}");
            let coal = [ItemSlot::Empty, stack("coal", 32)];
            place(&mut world, P, furnace, vec![("Items", items_tag(&coal))]);
            assert_eq!(output(&mut world, furnace, P), 3, "{name}");
            let full = vec![stack("coal", 64); 3];
            place(&mut world, P, furnace, vec![("Items", items_tag(&full))]);
            assert_eq!(output(&mut world, furnace, P), 15, "{name}");
        }
        let stand = state("brewing_stand");
        let potion = [stack("potion", 1)];
        place(&mut world, P, stand, vec![("Items", items_tag(&potion))]);
        assert_eq!(output(&mut world, stand, P), 3, "1 of 5 slots full");
        // Entries past the container's size are ignored.
        let mut past = vec![ItemSlot::Empty; 6];
        past[5] = stack("coal", 64);
        let furnace = state("furnace");
        place(&mut world, P, furnace, vec![("Items", items_tag(&past))]);
        assert_eq!(output(&mut world, furnace, P), 0);
    }

    /// M9b D25: a comparator reads a furnace's live slots, not its saved `Items` (the
    /// `AnalogKind::NbtContainer` reading retired).
    #[test]
    fn comparator_reads_live_furnace() {
        use crate::menu::Storage;

        let mut world = MemoryWorld::new();
        for name in ["furnace", "smoker", "blast_furnace", "brewing_stand"] {
            let block = state(name);
            place(&mut world, P, block, vec![]);
            assert_eq!(output(&mut world, block, P), 0, "{name}");
            // A live change not written to the NBT yet (a ticker's, before its commit).
            crate::block_entity::ensure(&mut world, P).unwrap();
            world
                .context()
                .block_entities
                .get_mut(P)
                .and_then(crate::block_entity::Live::contents_mut)
                .unwrap()
                .set(1, stack("coal", 64));
            assert!(
                world
                    .block_entity(P)
                    .unwrap()
                    .nbt
                    .list("Items")
                    .is_none_or(<[_]>::is_empty)
            );
            let expected = if name == "brewing_stand" { 3 } else { 5 };
            assert_eq!(output(&mut world, block, P), expected, "{name}");
        }
        // A mismatched block entity reads nothing.
        let furnace = state("furnace");
        world.put(P, furnace);
        let chest = BlockEntity::new_at(
            plank_world::expected_block_entity(state("chest")).unwrap(),
            P.x,
            P.y,
            P.z,
        )
        .unwrap();
        world.put_block_entity(P, chest);
        assert_eq!(output(&mut world, furnace, P), 0);
    }

    #[test]
    fn crafter_counts_filled_and_disabled_slots() {
        let mut world = MemoryWorld::new();
        let crafter = state("crafter");
        place(&mut world, P, crafter, vec![]);
        assert_eq!(output(&mut world, crafter, P), 0);
        let mut filled = vec![ItemSlot::Empty; 5];
        filled[0] = stack("stone", 1);
        filled[4] = stack("oak_planks", 3);
        place(
            &mut world,
            P,
            crafter,
            vec![
                ("Items", items_tag(&filled)),
                ("disabled_slots", Tag::IntArray(vec![1, 2, 4, 9, -1])),
            ],
        );
        // Slots 0 and 4 hold items, 1 and 2 are disabled; 9 and -1 do not exist.
        assert_eq!(output(&mut world, crafter, P), 4);
    }

    fn writable_book(pages: usize) -> Tag {
        let mut book = ItemStack::of(ItemId::from_name("minecraft:writable_book").unwrap(), 1);
        book.set(
            ComponentType::WRITABLE_BOOK_CONTENT,
            ComponentValue::WritableBook(Arc::new(WritableBookContent {
                pages: vec![Filterable::pass_through("page".to_owned()); pages],
            })),
        );
        Tag::Compound(book.to_nbt().unwrap())
    }

    #[test]
    fn lectern_reads_the_page() {
        let mut world = MemoryWorld::new();
        let with_book = state_with("lectern", &[("has_book", "true")]);
        let without = state_with("lectern", &[("has_book", "false")]);
        let mut read = |book: Option<Tag>, page: Option<i32>| {
            let mut keys = Vec::new();
            if let Some(book) = book {
                keys.push(("Book", book));
            }
            if let Some(page) = page {
                keys.push(("Page", Tag::Int(page)));
            }
            place(&mut world, P, with_book, keys);
            output(&mut world, with_book, P)
        };
        // Five pages: floor(page / 4 × 14) + 1, the page clamped to the book.
        assert_eq!(read(Some(writable_book(5)), Some(0)), 1);
        assert_eq!(read(Some(writable_book(5)), Some(1)), 4);
        assert_eq!(read(Some(writable_book(5)), Some(2)), 8);
        assert_eq!(read(Some(writable_book(5)), Some(4)), 15);
        assert_eq!(read(Some(writable_book(5)), Some(9)), 15);
        assert_eq!(read(Some(writable_book(5)), Some(-3)), 1);
        assert_eq!(read(Some(writable_book(5)), None), 1);
        // At most one page: progress 1.
        assert_eq!(read(Some(writable_book(1)), Some(0)), 15);
        assert_eq!(read(Some(writable_book(0)), None), 15);
        // No book in the block entity (or not a book): progress 1 without the book's 1.
        assert_eq!(read(None, None), 14);
        let stone = Tag::Compound(
            ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1)
                .to_nbt()
                .unwrap(),
        );
        assert_eq!(read(Some(stone), None), 14);
        // Without `has_book`, 0.
        world.put(P, without);
        assert_eq!(output(&mut world, without, P), 0);
    }

    #[test]
    fn store_containers_and_blocked_chests() {
        let mut world = MemoryWorld::new();
        // The ender chest has no analog output; shelves answer 0 without a direction (only a
        // reader behind them hears them, `analog_output_towards`).
        assert!(!has_analog_output(state("ender_chest")));
        assert_eq!(analog_output(&mut world, state("ender_chest"), P), 0);
        assert!(has_analog_output(state("oak_shelf")));
        assert_eq!(analog_output(&mut world, state("oak_shelf"), P), 0);
        assert!(!has_analog_output(state("stone")));
        // A chest under a conductor reads 0 whatever it holds (vanilla's blocked combine).
        let chest = state("chest");
        let full = vec![stack("stone", 64); 27];
        place(&mut world, P, chest, vec![("Items", items_tag(&full))]);
        world.put(relative(P, Direction::Up), state("stone"));
        assert_eq!(output(&mut world, chest, P), 0);
        // Glass does not block it; the value then comes from the store's container_fill
        // (package C).
        world.put(relative(P, Direction::Up), state("glass"));
        assert!(!matches!(
            resolve_chest(&world, P, chest, false),
            ChestCombine::None
        ));
    }

    /// Records neighbour updates; every other hook is vanilla's base.
    #[derive(Debug, Default)]
    struct Updates {
        trace: Mutex<Vec<String>>,
    }

    impl Updates {
        fn leak() -> &'static Updates {
            Box::leak(Box::default())
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.trace.lock().unwrap())
        }
    }

    impl BlockBehaviour for Updates {
        fn neighbor_changed(
            &self,
            _: &mut dyn BlockWorld,
            _: u16,
            pos: BlockPos,
            source: u32,
            _: bool,
        ) {
            self.trace
                .lock()
                .unwrap()
                .push(format!("{pos} from {source}"));
        }
    }

    #[test]
    fn removal_tells_comparators_and_neighbours() {
        let updates = Updates::leak();
        let mut world = MemoryWorld::with_behaviour(updates);
        let north = relative(P, Direction::North);
        world.put(north, state("comparator"));
        let removed = |world: &mut MemoryWorld, old: u16| {
            // Through the server's reactor routing.
            crate::blocks::vanilla().affect_neighbors_after_removal(world, old, P, false);
            updates.take()
        };
        // Containers and the blocks vanilla routes through `updateNeighboursAfterDestroy`.
        for name in [
            "chest",
            "trapped_chest",
            "copper_chest",
            "barrel",
            "hopper",
            "dispenser",
            "dropper",
            "crafter",
            "shulker_box",
            "furnace",
            "brewing_stand",
            "chiseled_bookshelf",
            "creaking_heart",
            "decorated_pot",
            "jukebox",
            "copper_golem_statue",
        ] {
            let old = state(name);
            assert_eq!(
                removed(&mut world, old),
                [format!("{north} from {}", block_id(old))],
                "{name}"
            );
        }
        // Nothing for the others.
        for name in [
            "ender_chest",
            "cauldron",
            "composter",
            "cake",
            "end_portal_frame",
            "respawn_anchor",
            "beehive",
            "command_block",
            "lectern",
            "sculk_sensor",
            "stone",
        ] {
            assert!(removed(&mut world, state(name)).is_empty(), "{name}");
        }
        // A powered lectern updates around the block below it (W E D U N S).
        let lectern = state_with("lectern", &[("powered", "true")]);
        let below = relative(P, Direction::Down);
        let around_below: Vec<String> = crate::world::UPDATE_ORDER
            .iter()
            .map(|d| format!("{} from {}", relative(below, *d), block_id(lectern)))
            .collect();
        assert_eq!(removed(&mut world, lectern), around_below);
        // An active sculk sensor updates around itself, then around the block below.
        let sensor = state_with("sculk_sensor", &[("sculk_sensor_phase", "active")]);
        let around = |at: BlockPos| {
            crate::world::UPDATE_ORDER
                .iter()
                .map(move |d| format!("{} from {}", relative(at, *d), block_id(sensor)))
        };
        let expected: Vec<String> = around(P).chain(around(below)).collect();
        assert_eq!(removed(&mut world, sensor), expected);
    }
}
