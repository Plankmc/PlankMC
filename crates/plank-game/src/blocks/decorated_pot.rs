//! Decorated pots: inserting by hand (the wobble, the insert sounds), the comparator
//! fill, and hoppers.
//!
//! * **Hand** (`useItemOn`): one item at a time — into an empty pot, or growing the
//!   stack when it is the same item and below its maximum — with the positive wobble
//!   (block event 1, parameter 0), the insert sound pitched by the fill and a dust
//!   plume; anything else tries the empty hand. `useWithoutItem` always answers with
//!   the fail sound, the negative wobble (parameter 1) and `block_change`.
//! * **Comparator**: the fill formula over the one item; a pending loot table is
//!   unpacked first, as every read of the pot's item does.
//! * **Hoppers**: one slot through any face (Paper's container maximum is 99, past
//!   every item maximum): a stack goes in whole, matching items merge, and a take
//!   shrinks it; every move counts one `setChanged` before the push's own.
//!
//! The item lives in the block entity's `item` (no live entry); a pending
//! `LootTable` is unpacked on every access with no player (`getTheItem`).

use plank_items::{ItemSlot, ItemStack};
use plank_nbt::Tag;
use plank_types::BlockPos;

use super::sign;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::block_events::block_event;
use crate::world::events::{Particle, WorldEvent};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, block_id};

/// The block entity type name.
const KIND: &str = "minecraft:decorated_pot";
/// `EVENT_POT_WOBBLES`.
const WOBBLE_EVENT: i32 = 1;
/// `WobbleStyle.POSITIVE` (7 ticks).
const WOBBLE_POSITIVE: i32 = 0;
/// `WobbleStyle.NEGATIVE` (10 ticks).
const WOBBLE_NEGATIVE: i32 = 1;

/// Whether the block entity at `pos` is a decorated pot's.
pub fn has_pot(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.block_entity(pos).is_some_and(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind) == Some(KIND)
    })
}

/// The pot's item (`getTheItem`, without unpacking a pending loot table).
pub fn item(world: &dyn BlockWorld, pos: BlockPos) -> ItemSlot {
    match world
        .block_entity(pos)
        .and_then(|entity| entity.nbt.compound("item"))
    {
        Some(tag) => ItemSlot::from_nbt(tag),
        None => ItemSlot::Empty,
    }
}

/// Writes the pot's `item` (the key goes away for an empty stack).
fn write_item(world: &mut dyn BlockWorld, pos: BlockPos, slot: &ItemSlot) {
    if let Some(entity) = world.block_entity_mut(pos) {
        match slot.to_nbt() {
            Ok(Some(tag)) => {
                entity.nbt.insert("item", Tag::Compound(tag));
            }
            _ => {
                entity.nbt.remove("item");
            }
        }
    }
}

/// One counted `setChanged`: the comparators hear it and the block entity data goes
/// to the clients (no `block_update`: the state does not change, and Paper sends no
/// block entity packet at all while the pot's update tag is empty).
pub(crate) fn set_changed(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    if !plank_data::blocks::is_air(state) {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(state));
    }
    world.block_entity_changed(pos);
}

/// `DecoratedPotBlockEntity.wobble`: the block event (1, style) queued and run.
fn wobble(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, style: i32) {
    block_event(world, pos, state, WOBBLE_EVENT, style);
}

/// `gameEvent(player, BLOCK_CHANGE, pos)`.
fn block_change(world: &mut dyn BlockWorld, pos: BlockPos, player: i32) {
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of(crate::entity::EntityRef::Player(player)),
    );
}

/// `DecoratedPotBlock.useItemOn` with `stack` in `hand`.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &UseContext<'_, '_>,
    _hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: crate::interaction::place_context::Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    if !has_pot(world.as_dyn(), pos) {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    // `getTheItem` unpacks a pending loot table with no player (`unpackLootTable(null)`):
    // no loot trigger and no entity in the loot context.
    crate::loot::container::unpack_block_entity(world, pos, None);
    let current = item(world.as_dyn(), pos);
    let current_stack = current.stack().cloned().unwrap_or(ItemStack::EMPTY);
    let fits = !stack.is_empty()
        && (current_stack.is_empty()
            || (current_stack.is_same_item_same_components(stack)
                && current_stack.count() < current_stack.max_stack_size()));
    if !fits {
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    }
    wobble(world, pos, state, WOBBLE_POSITIVE);
    // `DecoratedPotBlock.useItemOn`: the used statistic for the inserted item.
    world.context().award.award(
        context.placer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    let infinite = context.placer.infinite_materials();
    #[allow(
        clippy::cast_precision_loss,
        reason = "Java's float division of the stack counts"
    )]
    let (new_stack, bend) = if current_stack.is_empty() {
        let taken = stack.copy_with_count(1);
        let bend = 1.0_f32 / taken.max_stack_size().max(1) as f32;
        (taken, bend)
    } else {
        let grown = current_stack.copy_with_count(current_stack.count() + 1);
        let bend = grown.count() as f32 / grown.max_stack_size().max(1) as f32;
        (grown, bend)
    };
    if !infinite {
        stack.shrink(1);
    }
    write_item(world, pos, &ItemSlot::from_stack(new_stack));
    if let Some(sound) = sign::sound_id("minecraft:block.decorated_pot.insert") {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 0.7 + 0.5 * bend,
            except: None,
        });
    }
    if let Some(dust) =
        plank_items::registry::id_of("minecraft:particle_type", "minecraft:dust_plume")
    {
        world.context().events.push(WorldEvent::Particles {
            particle: Particle::Simple(dust),
            override_limiter: false,
            always_show: false,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.2,
                f64::from(pos.z) + 0.5,
            ],
            dist: [0.0, 0.0, 0.0],
            max_speed: [0.0, 0.0, 0.0],
            count: 7,
        });
    }
    set_changed(world, pos);
    block_change(world, pos, context.placer.entity_id);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `DecoratedPotBlock.useWithoutItem`: the fail sound, the negative wobble and
/// `block_change`, always.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &UseContext<'_, '_>,
    state: u16,
    hit: crate::interaction::place_context::Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    if !has_pot(world.as_dyn(), pos) {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    sign::play_block_sound(world, pos, "minecraft:block.decorated_pot.insert_fail");
    wobble(world, pos, state, WOBBLE_NEGATIVE);
    block_change(world, pos, context.placer.entity_id);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// Hopper insertion (`tryMoveInItem`): the whole stack into an empty pot, a merge of
/// the same item up to its maximum, one counted `setChanged`. Returns the rest.
pub fn insert_item(world: &mut dyn BlockWorld, pos: BlockPos, stack: ItemStack) -> ItemStack {
    if !has_pot(world.as_dyn(), pos) {
        return stack;
    }
    crate::loot::container::unpack_block_entity(world, pos, None);
    let current = item(world.as_dyn(), pos);
    let current_stack = current.stack().cloned().unwrap_or(ItemStack::EMPTY);
    let mut rest = stack;
    if current_stack.is_empty() {
        write_item(world, pos, &ItemSlot::from_stack(rest.clone()));
        set_changed(world, pos);
        return ItemStack::EMPTY;
    }
    if !current_stack.is_same_item_same_components(&rest) {
        return rest;
    }
    let room = (current_stack.max_stack_size() - current_stack.count()).max(0);
    let moved = room.min(rest.count());
    if moved <= 0 {
        return rest;
    }
    rest.shrink(moved);
    let grown = current_stack.copy_with_count(current_stack.count() + moved);
    write_item(world, pos, &ItemSlot::from_stack(grown));
    set_changed(world, pos);
    rest
}

/// Hopper extraction of `count` from the pot's one slot (quietly, then one counted
/// `setChanged`).
pub fn take_item(world: &mut dyn BlockWorld, pos: BlockPos, count: i32) {
    if !has_pot(world.as_dyn(), pos) {
        return;
    }
    crate::loot::container::unpack_block_entity(world, pos, None);
    let current = item(world.as_dyn(), pos);
    if let Some(stack) = current.stack() {
        let rest = stack.copy_with_count((stack.count() - count).max(0));
        write_item(world, pos, &ItemSlot::from_stack(rest));
        set_changed(world, pos);
    }
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_items::{ItemSlot, ItemStack};
    use plank_nbt::Tag;
    use plank_types::{BlockPos, GameMode, Vec3};
    use plank_world::BlockEntity;

    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::interaction::use_on::{
        InteractionResult, SwingSource, UseContext, UseOutcome, use_item_on,
    };
    use crate::loot::random::LegacyRandom;
    use crate::world::block_events::BlockEventRecord;
    use crate::world::game_event::GameEvent;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, Direction};

    const POS: BlockPos = BlockPos::new(0, 64, 0);

    fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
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

    fn world_with_pot(item: Option<ItemStack>) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        let state = plank_data::blocks::default_state("minecraft:decorated_pot").unwrap();
        world.put(POS, state);
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of("minecraft:decorated_pot"))
            .unwrap();
        let mut be = BlockEntity::new_at(kind, POS.x, POS.y, POS.z).unwrap();
        if let Some(item) = item
            && let Ok(tag) = item.to_nbt()
        {
            be.nbt.insert("item", Tag::Compound(tag));
        }
        world.put_block_entity(POS, be);
        world
    }

    fn pot_item(world: &MemoryWorld) -> ItemSlot {
        match world.block_entity(POS).unwrap().nbt.compound("item") {
            Some(tag) => ItemSlot::from_nbt(tag),
            None => ItemSlot::Empty,
        }
    }

    fn use_main(world: &mut MemoryWorld, held: &mut ItemStack) -> UseOutcome {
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
            hotbar: None,
        };
        let hit = Hit {
            pos: POS,
            face: Direction::South,
            location: Vec3::new(0.5, 64.5, 1.0),
            inside: false,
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

    fn sounds(world: &mut MemoryWorld) -> Vec<(String, f32)> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                crate::world::events::WorldEvent::Sound { sound, pitch, .. } => {
                    registry.entry(sound).map(|name| (name.to_owned(), pitch))
                }
                _ => None,
            })
            .collect()
    }

    fn block_id() -> u32 {
        crate::world::block_id(
            plank_data::blocks::default_state("minecraft:decorated_pot").unwrap(),
        )
    }

    /// Inserting by hand: one item at a time into the pot, the positive wobble, the
    /// pitch rising with the fill, and the comparator reading the fill.
    #[test]
    fn hand_insert_grows_and_wobbles() {
        let mut world = world_with_pot(None);
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.listen(POS, 16);
        world.take_game_events();
        world.context().events.drain().for_each(drop);
        let mut held = stack("minecraft:stone", 5);
        let outcome = use_main(&mut world, &mut held);
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(held.count(), 4);
        assert_eq!(
            pot_item(&world).stack().cloned(),
            Some(stack("minecraft:stone", 1))
        );
        assert_eq!(
            sounds(&mut world),
            [(
                "minecraft:block.decorated_pot.insert".to_owned(),
                0.7 + 0.5 * (1.0 / 64.0)
            )]
        );
        // The insert awards the used statistic for the item.
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == "award:7:Used:minecraft:stone:1"),
            "used statistic for the inserted stone: {log:?}"
        );
        assert_eq!(
            world.context_ref().block_events.records(),
            [BlockEventRecord {
                pos: POS,
                block: block_id(),
                b0: 1,
                b1: 0
            }]
        );
        world.context().block_events = crate::world::block_events::BlockEvents::new();
        // A second stone grows the stack; the pitch follows the new count.
        let outcome = use_main(&mut world, &mut held);
        assert!(outcome.result.consumes_action());
        assert_eq!(held.count(), 3);
        assert_eq!(
            pot_item(&world).stack().cloned(),
            Some(stack("minecraft:stone", 2))
        );
        assert_eq!(
            sounds(&mut world),
            [(
                "minecraft:block.decorated_pot.insert".to_owned(),
                0.7 + 0.5 * (2.0 / 64.0)
            )]
        );
        let pot_state = world.state(POS);
        assert_eq!(
            crate::redstone::analog::analog_output(&mut world, pot_state, POS),
            1,
            "2 of 64 reads 1"
        );
        let posts: Vec<_> = world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::BLOCK_CHANGE)
            .collect();
        assert_eq!(posts.len(), 2, "each insert posts block_change");
    }

    /// Hand use unpacks a pending loot table with no player (`getTheItem` calls
    /// `unpackLootTable(null)`): the table is forgotten and filled, but no
    /// `player_generates_container_loot` trigger fires for the clicker.
    #[test]
    fn hand_insert_unpacks_loot_without_the_player() {
        let mut world = world_with_pot(None);
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.block_entity_mut(POS).unwrap().nbt.insert(
            "LootTable",
            Tag::String("minecraft:archaeology/desert_pyramid".to_owned()),
        );
        let mut held = stack("minecraft:stick", 1);
        let _ = use_main(&mut world, &mut held);
        let nbt = &world.block_entity(POS).unwrap().nbt;
        assert!(nbt.string("LootTable").is_none(), "the table was unpacked");
        let log = awards.log.lock().unwrap().clone();
        assert!(
            !log.iter().any(|line| line.starts_with("trigger_loot:")),
            "no loot trigger for the player: {log:?}"
        );
    }

    /// The click that only unpacks calls no `setChanged`: the chunk stays saved, so a save
    /// keeps the stored loot table, while the pot in memory holds the rolled item.
    #[test]
    fn a_click_that_only_unpacks_leaves_the_chunk_saved() {
        let mut world = world_with_pot(None);
        let entity = world.block_entity_mut(POS).unwrap();
        entity.nbt.insert(
            "LootTable",
            Tag::String("minecraft:archaeology/desert_pyramid".to_owned()),
        );
        entity.nbt.insert("LootTableSeed", Tag::Long(42));
        world.mark_saved(POS.chunk());
        let mut held = stack("minecraft:stick", 1);
        let _ = use_main(&mut world, &mut held);
        assert_eq!(held.count(), 1, "nothing went in");
        assert!(pot_item(&world).stack().is_some(), "the loot is there");
        assert!(!world.chunk(POS.chunk()).unwrap().is_unsaved());
        // An insert does mark it.
        let mut same = pot_item(&world).stack().unwrap().copy_with_count(1);
        let _ = use_main(&mut world, &mut same);
        assert!(world.chunk(POS.chunk()).unwrap().is_unsaved());
    }

    /// The refusals: another item, a full pot and an empty hand all take the
    /// empty-hand path — the fail sound, the negative wobble, nothing moves.
    #[test]
    fn hand_refusals_wobble_negative() {
        let mut world = world_with_pot(Some(stack("minecraft:stone", 3)));
        world.context().events.drain().for_each(drop);
        let mut dirt = stack("minecraft:dirt", 2);
        let outcome = use_main(&mut world, &mut dirt);
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(dirt.count(), 2);
        assert_eq!(
            pot_item(&world).stack().cloned(),
            Some(stack("minecraft:stone", 3))
        );
        assert_eq!(
            sounds(&mut world),
            [("minecraft:block.decorated_pot.insert_fail".to_owned(), 1.0)]
        );
        assert_eq!(
            world.context_ref().block_events.records(),
            [BlockEventRecord {
                pos: POS,
                block: block_id(),
                b0: 1,
                b1: 1
            }]
        );
        world.context().block_events = crate::world::block_events::BlockEvents::new();
        let mut empty = ItemStack::EMPTY;
        let outcome = use_main(&mut world, &mut empty);
        assert!(outcome.result.consumes_action());
        assert_eq!(
            sounds(&mut world),
            [("minecraft:block.decorated_pot.insert_fail".to_owned(), 1.0)]
        );

        // A full pot refuses even the matching item.
        let mut world = world_with_pot(Some(stack("minecraft:stone", 64)));
        world.context().events.drain().for_each(drop);
        let mut held = stack("minecraft:stone", 2);
        let outcome = use_main(&mut world, &mut held);
        assert!(outcome.result.consumes_action());
        assert_eq!(held.count(), 2);
        assert_eq!(
            pot_item(&world).stack().cloned(),
            Some(stack("minecraft:stone", 64))
        );
        assert_eq!(
            sounds(&mut world),
            [("minecraft:block.decorated_pot.insert_fail".to_owned(), 1.0)]
        );
    }
}
