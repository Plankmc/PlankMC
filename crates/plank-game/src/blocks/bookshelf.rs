//! Chiseled bookshelves: putting books in and taking them out by hand, the hit slot,
//! the comparator output, and hoppers (see [`super::shelf`] for the shared slot math).
//!
//! * **Hand** (`useItemOn` / `useWithoutItem`): a `#bookshelf_books` item on the front
//!   face goes into the hit slot when it is empty (an occupied slot, or any other item,
//!   tries the empty hand instead); an empty-hand click on an occupied slot takes the
//!   whole stack out to the player's inventory (the application receives it through
//!   [`UseReply::GiveItem`], which drops what does not fit). Every change updates
//!   `last_interacted_slot`, the six `slot_N_occupied` properties and the block entity
//!   data, and posts `block_change` with the new state.
//! * **Comparator**: the analog output is the last interacted slot + 1 (read from the
//!   block entity in [`crate::redstone::analog`]).
//! * **Hoppers** (Paper's `tryMoveInItem` / optimized pull): one book per slot —
//!   Paper splits the moving stack to the container maximum of one — through any face,
//!   and back out below; the slot's own `setChanged` counts once per move before the
//!   push's own. Taking out obeys the block entity's `canTakeItem` (the receiving
//!   container must have an empty slot or room for the same stack).
//!
//! The six slots live in the block entity's `Items` (no live entry), written through
//! on every change.

use plank_items::slot::{decode_slot_list, encode_slot_list};
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::Tag;
use plank_types::BlockPos;

use super::families::state::{get_bool, with_bool};
use super::shelf;
use super::sign::play_block_sound;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id};

/// The bookshelf's slots (`MAX_BOOKS_IN_STORAGE`).
pub const SLOTS: usize = 6;
/// The block entity type name.
const KIND: &str = "minecraft:chiseled_bookshelf";

/// Whether the block entity at `pos` is a chiseled bookshelf's.
pub fn has_bookshelf(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.block_entity(pos).is_some_and(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind) == Some(KIND)
    })
}

/// The six slots of the bookshelf at `pos` (`None` without its block entity).
pub fn slots(world: &dyn BlockWorld, pos: BlockPos) -> Option<Vec<ItemSlot>> {
    if !has_bookshelf(world, pos) {
        return None;
    }
    let nbt = &world.block_entity(pos)?.nbt;
    Some(nbt.list("Items").map_or_else(
        || vec![ItemSlot::Empty; SLOTS],
        |list| decode_slot_list(list, SLOTS).0,
    ))
}

/// Writes the bookshelf's `Items` and `last_interacted_slot`.
fn write_slots(world: &mut dyn BlockWorld, pos: BlockPos, slots: &[ItemSlot], last: i32) {
    let Ok(list) = encode_slot_list(slots) else {
        return;
    };
    if let Some(entity) = world.block_entity_mut(pos) {
        entity.nbt.insert("Items", Tag::List(list));
        entity.nbt.insert("last_interacted_slot", Tag::Int(last));
    }
}

/// `ChiseledBookShelfBlockEntity.updateState(interactedSlot)`: the `slot_N_occupied`
/// properties follow the slots (flags 3) and `block_change` is posted with the new
/// state. Every slot change runs it.
fn sync_state(world: &mut dyn BlockWorld, pos: BlockPos, slots: &[ItemSlot], slot: usize) {
    let mut state = world.state(pos);
    for (index, item) in slots.iter().enumerate() {
        state = with_bool(state, &format!("slot_{index}_occupied"), !item.is_empty());
    }
    write_slots(world, pos, slots, i32::try_from(slot).unwrap_or(0));
    world.set_block_default(pos, state, UpdateFlags::ALL);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_state(state),
    );
}

/// One counted `setChanged`: the comparators hear it and the block entity data goes
/// to the clients.
pub(crate) fn set_changed(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    if !plank_data::blocks::is_air(state) {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(state));
    }
    world.block_changed(pos);
}

/// Whether `stack` is a `#bookshelf_books` item.
pub fn is_book(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", "minecraft:bookshelf_books")
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `SelectableSlotContainer.getHitSlot`: the slot a click on the front face points
/// at (two rows of three, [`shelf::hit_slot_grid`]).
pub fn hit_slot(hit: &Hit, facing: Direction) -> Option<usize> {
    shelf::hit_slot_grid(hit, facing, 2, 3)
}

fn facing_of(state: u16) -> Direction {
    crate::blocks::families::state::get_dir(state, "facing").unwrap_or(Direction::North)
}

fn occupied(state: u16, slot: usize) -> bool {
    get_bool(state, &format!("slot_{slot}_occupied"))
}

/// `ChiseledBookShelfBlock.useItemOn` with `stack` in `hand`.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &UseContext<'_, '_>,
    _hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    if !has_bookshelf(world.as_dyn(), pos) {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    if !is_book(stack) {
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    }
    let Some(slot) = hit_slot(&hit, facing_of(state)) else {
        return Some(UseOutcome::of(InteractionResult::Pass));
    };
    if occupied(state, slot) {
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    }
    let mut slots = slots(world.as_dyn(), pos)?;
    if slots[slot].is_locked() {
        return Some(UseOutcome::of(InteractionResult::Consume));
    }
    let enchanted = stack.item().name() == "minecraft:enchanted_book";
    let taken = stack.copy_with_count(1);
    // `ChiseledBookShelfBlock.addBook`: the used statistic for the book.
    world.context().award.award(
        context.placer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    if !context.placer.infinite_materials() {
        stack.shrink(1);
    }
    slots[slot] = ItemSlot::from_stack(taken);
    sync_state(world, pos, &slots, slot);
    play_block_sound(
        world,
        pos,
        if enchanted {
            "minecraft:block.chiseled_bookshelf.insert.enchanted"
        } else {
            "minecraft:block.chiseled_bookshelf.insert"
        },
    );
    world.block_changed(pos);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `ChiseledBookShelfBlock.useWithoutItem`: take the hit slot's book out to the
/// player's inventory (through [`UseReply::GiveItem`]).
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    if !has_bookshelf(world.as_dyn(), pos) {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    let Some(slot) = hit_slot(&hit, facing_of(state)) else {
        return Some(UseOutcome::of(InteractionResult::Pass));
    };
    if !occupied(state, slot) {
        return Some(UseOutcome::of(InteractionResult::Consume));
    }
    let mut slots = slots(world.as_dyn(), pos)?;
    if slots[slot].is_locked() {
        return Some(UseOutcome::of(InteractionResult::Consume));
    }
    let retrieved = std::mem::replace(&mut slots[slot], ItemSlot::Empty)
        .stack()
        .cloned()
        .unwrap_or(ItemStack::EMPTY);
    if retrieved.is_empty() {
        return Some(UseOutcome::of(InteractionResult::Consume));
    }
    sync_state(world, pos, &slots, slot);
    play_block_sound(
        world,
        pos,
        if retrieved.item().name() == "minecraft:enchanted_book" {
            "minecraft:block.chiseled_bookshelf.pickup.enchanted"
        } else {
            "minecraft:block.chiseled_bookshelf.pickup"
        },
    );
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of(crate::entity::EntityRef::Player(context.placer.entity_id)),
    );
    world.block_changed(pos);
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies: vec![UseReply::GiveItem {
            stack: retrieved,
            unless_present: false,
        }],
    })
}

/// Hopper insertion (`tryMoveInItem` under Paper's container-max split): each empty
/// slot takes one book. Returns what did not fit.
pub fn insert_book(world: &mut dyn BlockWorld, pos: BlockPos, stack: ItemStack) -> ItemStack {
    let mut rest = stack;
    let Some(mut slots) = slots(world.as_dyn(), pos) else {
        return rest;
    };
    for slot in 0..SLOTS {
        if rest.is_empty() {
            break;
        }
        if !is_book(&rest) || !slots[slot].is_empty() || slots[slot].is_locked() {
            continue;
        }
        let taken = rest.split(1);
        slots[slot] = ItemSlot::from_stack(taken);
        sync_state(world, pos, &slots, slot);
        set_changed(world, pos);
    }
    rest
}

/// Hopper extraction of `count` from `index` (the slot shrinks quietly, the state
/// syncs, then one counted `setChanged`).
pub fn take_book(world: &mut dyn BlockWorld, pos: BlockPos, index: usize, count: i32) {
    let Some(mut slots) = slots(world.as_dyn(), pos) else {
        return;
    };
    if let ItemSlot::Stack(current) = &slots[index] {
        let rest = current.copy_with_count((current.count() - count).max(0));
        slots[index] = ItemSlot::from_stack(rest);
    }
    sync_state(world, pos, &slots, index);
    set_changed(world, pos);
}

/// Whether a hopper may pull `stack` from slot `index` into the container `into`
/// (`ChiseledBookShelfBlockEntity.canTakeItem`): it has an empty slot, or a slot of
/// the same item with room for the stack under its own maximum.
pub fn can_take_book(
    into_size: usize,
    into_slot: impl Fn(usize) -> ItemSlot,
    stack: &ItemStack,
) -> bool {
    let max = crate::menu::slot::CONTAINER_MAX_STACK.min(stack.max_stack_size());
    (0..into_size).any(|index| match into_slot(index) {
        ItemSlot::Empty => true,
        ItemSlot::Stack(other) => {
            other.is_same_item_same_components(stack) && other.count() + stack.count() <= max
        }
        ItemSlot::Locked(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_items::slot::decode_slot_list;
    use plank_items::{ItemSlot, ItemStack};
    use plank_nbt::Tag;
    use plank_types::{BlockPos, GameMode, Vec3};
    use plank_world::BlockEntity;

    use crate::blocks::families::state::{get, get_bool};
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::interaction::use_on::{
        InteractionResult, SwingSource, UseContext, UseOutcome, use_item_on,
    };
    use crate::loot::random::LegacyRandom;
    use crate::world::game_event::GameEvent;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, Direction};

    const POS: BlockPos = BlockPos::new(0, 64, 0);

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn state_of(name: &str, props: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(name)
            .unwrap()
            .state_with(props)
            .unwrap()
    }

    fn placer() -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 0.0,
            pitch: 0.0,
            eyes: Vec3::new(0.5, 65.62, 2.5),
            feet: Vec3::new(0.5, 64.0, 2.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn world_with(facing: &str) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        let state = state_of("minecraft:chiseled_bookshelf", &[("facing", facing)]);
        world.put(POS, state);
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of("minecraft:chiseled_bookshelf"))
            .unwrap();
        let mut be = BlockEntity::new_at(kind, POS.x, POS.y, POS.z).unwrap();
        be.nbt.insert("Items", Tag::List(Vec::new()));
        be.nbt.insert("last_interacted_slot", Tag::Int(-1));
        world.put_block_entity(POS, be);
        world
    }

    fn use_main(world: &mut MemoryWorld, held: &mut ItemStack, hit: Hit) -> UseOutcome {
        let who = placer();
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            sequences: None,
            hotbar: None,
        };
        use_item_on(
            world,
            &mut context,
            Hand::Main,
            held,
            &ItemStack::EMPTY,
            hit,
        )
    }

    fn front(x: f64, y: f64) -> Hit {
        Hit {
            pos: POS,
            face: Direction::South,
            location: Vec3::new(
                f64::from(POS.x) + x,
                f64::from(POS.y) + y,
                f64::from(POS.z) + 1.0,
            ),
            inside: false,
        }
    }

    fn sounds(world: &mut MemoryWorld) -> Vec<String> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                crate::world::events::WorldEvent::Sound { sound, .. } => {
                    registry.entry(sound).map(ToOwned::to_owned)
                }
                _ => None,
            })
            .collect()
    }

    fn slots(world: &MemoryWorld) -> Vec<ItemSlot> {
        let nbt = &world.block_entity(POS).unwrap().nbt;
        nbt.list("Items").map_or_else(
            || vec![ItemSlot::Empty; 6],
            |list| decode_slot_list(list, 6).0,
        )
    }

    fn last_slot(world: &MemoryWorld) -> i32 {
        world
            .block_entity(POS)
            .unwrap()
            .nbt
            .int("last_interacted_slot")
            .unwrap_or(-99)
    }

    /// Putting a book in (hit slot, occupied state, sound, comparator), taking it out
    /// with an empty hand, and the refusals around them.
    #[test]
    fn hand_put_in_and_take_out() {
        let mut world = world_with("south");
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.listen(POS, 16);
        world.take_game_events();
        world.context().events.drain().for_each(drop);
        // Top-left slot (slot 0): a book goes in, one is consumed.
        let mut held = stack("minecraft:book", 2);
        let outcome = use_main(&mut world, &mut held, front(0.1, 0.75));
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(held.count(), 1);
        assert_eq!(
            slots(&world)[0].stack().cloned(),
            Some(stack("minecraft:book", 1))
        );
        assert_eq!(last_slot(&world), 0);
        let state = world.state(POS);
        assert!(get_bool(state, "slot_0_occupied"));
        assert!(!get_bool(state, "slot_1_occupied"));
        assert_eq!(
            sounds(&mut world),
            ["minecraft:block.chiseled_bookshelf.insert"]
        );
        // `addBook` awards the used statistic for the book.
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == "award:7:Used:minecraft:book:1"),
            "used statistic for the inserted book: {log:?}"
        );
        assert_eq!(
            crate::redstone::analog::analog_output(&mut world, state, POS),
            1
        );
        let posts: Vec<_> = world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::BLOCK_CHANGE)
            .collect();
        assert_eq!(
            posts.len(),
            1,
            "insert posts block_change with the new state"
        );
        assert_eq!(posts[0].context.affected_state, Some(state));

        // An occupied slot clicked with a book in hand takes the book out instead
        // (TRY_WITH_EMPTY_HAND): the held book stays, the slot empties.
        let mut held2 = stack("minecraft:book", 1);
        let outcome = use_main(&mut world, &mut held2, front(0.1, 0.75));
        assert!(outcome.result.consumes_action());
        assert_eq!(held2.count(), 1, "the held stack is untouched");
        assert!(slots(&world)[0].is_empty());
        assert!(!get_bool(world.state(POS), "slot_0_occupied"));
        // The last interacted slot (and so the comparator) stays where it was.
        assert_eq!(last_slot(&world), 0);
        let state = world.state(POS);
        assert_eq!(
            crate::redstone::analog::analog_output(&mut world, state, POS),
            1
        );
        assert_eq!(
            sounds(&mut world),
            ["minecraft:block.chiseled_bookshelf.pickup"]
        );

        // Bottom-right slot is slot 5; putting an enchanted book there reads 6 on a
        // comparator and plays the enchanted insert sound.
        let mut held = stack("minecraft:enchanted_book", 1);
        let outcome = use_main(&mut world, &mut held, front(0.9, 0.25));
        assert!(outcome.result.consumes_action());
        assert!(held.is_empty());
        assert_eq!(last_slot(&world), 5);
        let state = world.state(POS);
        assert_eq!(
            crate::redstone::analog::analog_output(&mut world, state, POS),
            6
        );
        assert_eq!(
            sounds(&mut world),
            ["minecraft:block.chiseled_bookshelf.insert.enchanted"]
        );
        // Taking it out with an empty hand plays the enchanted pickup sound.
        let mut empty = ItemStack::EMPTY;
        let outcome = use_main(&mut world, &mut empty, front(0.9, 0.25));
        assert!(outcome.result.consumes_action());
        assert!(slots(&world)[5].is_empty());
        assert_eq!(
            sounds(&mut world),
            ["minecraft:block.chiseled_bookshelf.pickup.enchanted"]
        );
    }

    /// The refusals: a non-book item and an empty hand on an empty slot only consume
    /// the click (`TRY_WITH_EMPTY_HAND` into an empty slot); the top face passes.
    #[test]
    fn hand_refusals() {
        let mut world = world_with("south");
        world.context().events.drain().for_each(drop);
        let mut stick = stack("minecraft:stick", 1);
        let outcome = use_main(&mut world, &mut stick, front(0.5, 0.75));
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert_eq!(stick.count(), 1);
        assert!(slots(&world).iter().all(ItemSlot::is_empty));
        let mut empty = ItemStack::EMPTY;
        let outcome = use_main(&mut world, &mut empty, front(0.5, 0.75));
        assert_eq!(outcome.result, InteractionResult::Consume);
        // The top face is not the front: a book click passes entirely.
        let mut book = stack("minecraft:book", 1);
        let top = Hit {
            face: Direction::Up,
            ..front(0.5, 0.75)
        };
        let outcome = use_main(&mut world, &mut book, top);
        assert!(!outcome.result.consumes_action());
        assert!(slots(&world).iter().all(ItemSlot::is_empty));
        assert_eq!(get(world.state(POS), "facing"), Some("south"));
    }
}
