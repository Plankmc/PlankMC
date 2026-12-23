//! The composter (design D29; package HO, GR §1.11; `ComposterBlock`).
//!
//! * **Use with an item** (`useItemOn`): below level 8, an item with the `compostable`
//!   component is the composter's click (success, the arm swings). Below level 7 it adds the
//!   item's layers ([`add_layer`]), level event 1500 follows (data 1 when the level rose; the
//!   client plays the fill sound and its particles from it) and the item is used up unless the
//!   player has infinite materials; at level 7 nothing happens. Any other click falls through
//!   to the empty-hand use.
//! * **Use without an item** (`useWithoutItem`): at level 8 the bone meal comes out
//!   ([`extract_produce`]): one bone meal item entity at the top centre, offset at random by up
//!   to 0.35 on x and z (the level random), with the default pickup delay; the composter
//!   empties (level 0, flags 3) and `block.composter.empty` plays. Below level 8 the click is
//!   not the composter's.
//! * **Layers** ([`add_layer`]): the item's `compostable` layers, evaluated as a context int
//!   provider with the composter's state and the level random (D37: low items add a layer 30 %
//!   of the time, always on an empty composter); when it adds any, the level rises (at most to
//!   7) with flags 3, and reaching 7 schedules the 20-tick tick (D19).
//! * **Level 7**: `onPlace` at level 7 schedules the 20-tick tick too ([`on_place`]: a
//!   composter set to level 7 by a command still advances); the tick ([`tick`]) turns level 7
//!   into 8 (flags 3) and plays `block.composter.ready`.
//! * **Hoppers and droppers** (D25): the composter's container is made from its level on each
//!   access ([`container_slot`]); [`crate::container::insert`] puts items in through the top
//!   below level 7 and takes the bone meal out of the bottom at level 8 ([`empty`]).
//!
//! Paper's compost events and `EntityChangeBlockEvent` are not modelled (no plugins).

use plank_items::{ComponentType, ItemId, ItemSlot, ItemStack};
use plank_types::BlockPos;

use crate::blocks::families::state::{get_int, with_int};
use crate::blocks::sign::play_block_sound;
use crate::entity::item::DEFAULT_PICKUP_DELAY;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::ticks::schedule_block_tick;

/// The level event of an item put in (`LevelEvent.COMPOSTER_FILL`; data 1 when a layer was
/// added).
pub const FILL_EVENT: i32 = 1500;
/// The level at which the composter takes nothing and waits for its tick (`MAX_LEVEL`).
pub const READY_LEVEL: i32 = 7;
/// The level holding bone meal (`READY`).
pub const FULL_LEVEL: i32 = 8;
/// The delay of the tick from level 7 to 8.
pub const READY_DELAY: i32 = 20;
/// The sound of the tick to level 8.
const READY_SOUND: &str = "minecraft:block.composter.ready";
/// The sound of the bone meal taken out by use.
const EMPTY_SOUND: &str = "minecraft:block.composter.empty";
/// The bone meal's offset range around the top centre on x and z
/// (`Vec3.offsetRandomXZ(random, 0.7)`).
const PRODUCE_SPREAD: f32 = 0.7;
/// The bone meal's height above the composter's base.
const PRODUCE_HEIGHT: f64 = 1.01;

/// The composter's `level` (0 when the state has none).
pub fn level(state: u16) -> i32 {
    get_int(state, "level").unwrap_or(0)
}

/// `ComposterBlock.useItemOn` (a compostable item below level 8); `None` when the click is not
/// the composter's (the empty-hand use follows).
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    held_stack: &mut ItemStack,
    composter_state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    let contents = level(composter_state);
    if contents >= FULL_LEVEL
        || held_stack.is_empty()
        || !held_stack.has(ComponentType::COMPOSTABLE)
    {
        return None;
    }
    // At the ready level the click is accepted but nothing is added, announced or consumed:
    // the contents are only waiting for their tick to full.
    if contents == READY_LEVEL {
        return Some(UseOutcome::of(InteractionResult::Success(
            SwingSource::Client,
        )));
    }
    let at = hit.pos;
    let after_layer = add_layer(world, at, composter_state, held_stack);
    world.context().events.push(WorldEvent::LevelEvent {
        event: FILL_EVENT,
        pos: at,
        data: i32::from(after_layer != composter_state),
        global: false,
        except: None,
    });
    // `player.awardStat(Stats.ITEM_USED.get(itemStack.getItem()))`, before the consume.
    world.context().award.award(
        context.placer.entity_id,
        crate::stat::StatKind::Used,
        held_stack.item().name(),
        1,
    );
    if !context.placer.infinite_materials() {
        held_stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `ComposterBlock.useWithoutItem` (the bone meal out at level 8); `None` when the click is not
/// the composter's.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = context;
    if level(state) != FULL_LEVEL {
        return None;
    }
    extract_produce(world, state, hit.pos);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `ComposterBlock.onPlace`: a composter at level 7 schedules its tick to 8 (the route from
/// the block behaviour is the families' `on_place`).
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (old_state, moved_by_piston);
    if level(state) == READY_LEVEL {
        schedule_block_tick(world, pos, state, READY_DELAY);
    }
}

/// The scheduled tick: level 7 becomes 8 (flags 3) and `block.composter.ready` plays.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if level(state) == READY_LEVEL {
        world.set_block_default(pos, with_int(state, "level", FULL_LEVEL), UpdateFlags::ALL);
        play_block_sound(world, pos, READY_SOUND);
    }
}

/// `ComposterBlock.addLayer`: the item's layers (the `compostable` providers with the
/// composter's state and the level random); when it adds any, the level rises (at most to 7,
/// flags 3) and reaching 7 schedules the tick to 8. Returns the composter's new state.
pub fn add_layer(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, item: &ItemStack) -> u16 {
    let layers = {
        let random = &mut world.context().random;
        crate::providers::compost_layers(item, state, random).unwrap_or(0)
    };
    if layers <= 0 {
        return state;
    }
    let new_level = level(state).saturating_add(layers).clamp(0, READY_LEVEL);
    let new_state = with_int(state, "level", new_level);
    // M10 (design D40): the rising contents push entities up.
    let new_state = crate::entity::push_up::push_entities_up(world, state, new_state, pos);
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    // `level.gameEvent(BLOCK_CHANGE, pos, Context.of(sourceEntity, newState))`: the source
    // entity is not carried here (a hopper passes none in vanilla either).
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_state(new_state),
    );
    if new_level == READY_LEVEL {
        schedule_block_tick(world, pos, state, READY_DELAY);
    }
    new_state
}

/// `ComposterBlock.extractProduce` by a player: one bone meal item at the top centre, moved at
/// random on x and z (two `nextFloat` of the level random; the item's own motion is the
/// spawner's), then [`empty`] and `block.composter.empty`. Returns the empty state.
pub fn extract_produce(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let (dx, dz) = {
        let random = &mut world.context().random;
        let x = (random.next_float() - 0.5) * PRODUCE_SPREAD;
        let z = (random.next_float() - 0.5) * PRODUCE_SPREAD;
        (f64::from(x), f64::from(z))
    };
    if let Some(bone_meal) = ItemId::from_name("minecraft:bone_meal") {
        world.context().events.push(WorldEvent::SpawnItem {
            pos: [
                f64::from(pos.x) + 0.5 + dx,
                f64::from(pos.y) + PRODUCE_HEIGHT,
                f64::from(pos.z) + 0.5 + dz,
            ],
            stack: ItemStack::of(bone_meal, 1),
            motion: None,
            pickup_delay: DEFAULT_PICKUP_DELAY,
            thrower: None,
            owner: None,
            draws_motion: false,
        });
    }
    let empty_state = empty(world, state, pos);
    play_block_sound(world, pos, EMPTY_SOUND);
    empty_state
}

/// `ComposterBlock.empty`: level 0 with flags 3. Returns the empty state.
pub fn empty(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let empty_state = with_int(state, "level", 0);
    world.set_block_default(pos, empty_state, UpdateFlags::ALL);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_state(empty_state),
    );
    empty_state
}

/// Slot `index` of the container the composter `state` makes (`getContainer`): one bone meal
/// at level 8, otherwise empty (below level 7 one empty input slot, at level 7 no slot).
pub fn container_slot(state: u16, index: usize) -> ItemSlot {
    if level(state) == FULL_LEVEL && index == 0 {
        ItemId::from_name("minecraft:bone_meal").map_or(ItemSlot::Empty, |id| {
            ItemSlot::from_stack(ItemStack::of(id, 1))
        })
    } else {
        ItemSlot::Empty
    }
}

#[cfg(test)]
mod tests {
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::{SignEditors, sound_id};
    use crate::container::insert::testing::{clear_events, level_events, spawned, stack, sw};
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::{self, ContainerUse};
    use crate::loot::random::LegacyRandom;
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};

    const P: BlockPos = BlockPos::new(0, 64, 0);
    const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

    fn composter(level: i32) -> u16 {
        sw("composter", &[("level", &level.to_string())])
    }

    /// Clicks the composter at `P` with `stack` in the main hand through the use dispatch
    /// (the block's use with the item, then its empty-hand use, then the item's use).
    fn click(world: &mut MemoryWorld, mode: GameMode, stack: &mut ItemStack) -> UseOutcome {
        let who = Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(0.5, 66.0, -1.5),
            feet: Vec3::new(0.5, 64.4, -1.5),
            secondary_use: false,
            op_level: 0,
        };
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
            hotbar: None,
        };
        let hit = Hit {
            pos: P,
            face: Direction::Up,
            location: Vec3::new(0.5, 65.0, 0.5),
            inside: false,
        };
        use_on::use_item_on(
            world,
            &mut context,
            Hand::Main,
            stack,
            &ItemStack::EMPTY,
            hit,
        )
    }

    fn sounds(world: &MemoryWorld) -> Vec<u32> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::Sound { sound, .. } => Some(*sound),
                _ => None,
            })
            .collect()
    }

    /// D29 (GR §1.11): compostable items add their layers below level 7 (level event 1500,
    /// data 1 when the level rose), used up unless creative; level 7 takes the click and does
    /// nothing; the 20-tick tick makes it 8 with its sound; at 8 a click takes the bone meal
    /// out (with or without an item in the hand), empties it and plays its sound; `onPlace`
    /// at level 7 schedules the tick.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one composter through its life")]
    fn composter_use_layers_and_ready() {
        let mut world = MemoryWorld::new();
        world.put(P, composter(0));
        world.listen(P, 16);
        // An empty composter always takes a layer, even from a low item.
        let mut seeds = stack("wheat_seeds", 10);
        assert_eq!(
            click(&mut world, GameMode::Survival, &mut seeds).result,
            SUCCESS
        );
        assert_eq!(level(world.state(P)), 1);
        assert_eq!(level_events(&world), [(FILL_EVENT, P, 1)]);
        // GX: the layer posts `block_change` with the new state.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].origin, block_center(P));
        assert_eq!(posts[0].context.affected_state, Some(composter(1)));
        assert_eq!(seeds.count(), 9);
        // From level 1 a low item adds a layer only sometimes; data 1 exactly when it did.
        let mut rose = 0;
        for _ in 0..60 {
            world.put(P, composter(1));
            clear_events(&mut world);
            assert_eq!(
                click(&mut world, GameMode::Survival, &mut seeds).result,
                SUCCESS
            );
            let added = level(world.state(P)) == 2;
            rose += i32::from(added);
            assert_eq!(level_events(&world), [(FILL_EVENT, P, i32::from(added))]);
            assert_eq!(seeds.count(), 8);
            seeds.grow(1);
        }
        assert!((1..60).contains(&rose), "{rose} of 60");
        // Creative players keep the item.
        world.put(P, composter(0));
        let mut creative_seeds = stack("wheat_seeds", 10);
        click(&mut world, GameMode::Creative, &mut creative_seeds);
        assert_eq!(level(world.state(P)), 1);
        assert_eq!(creative_seeds.count(), 10);
        // Something not compostable is not the composter's click.
        clear_events(&mut world);
        let mut ingot = stack("iron_ingot", 1);
        assert_eq!(
            click(&mut world, GameMode::Survival, &mut ingot).result,
            InteractionResult::Pass
        );
        assert!(level_events(&world).is_empty());
        assert_eq!(level(world.state(P)), 1);

        // A pie at level 6 reaches 7: the tick to 8 follows 20 ticks later.
        world.put(P, composter(6));
        let mut pie = stack("pumpkin_pie", 2);
        click(&mut world, GameMode::Survival, &mut pie);
        assert_eq!(level(world.state(P)), READY_LEVEL);
        let block = crate::world::block_id(composter(7));
        assert!(has_scheduled_tick(&world, TickKind::Block, P, block));
        // Level 7 takes the click and nothing else.
        clear_events(&mut world);
        assert_eq!(
            click(&mut world, GameMode::Survival, &mut pie).result,
            SUCCESS
        );
        assert_eq!(pie.count(), 1);
        assert!(level_events(&world).is_empty());
        world.step(19);
        assert_eq!(level(world.state(P)), READY_LEVEL);
        world.step(1);
        assert_eq!(level(world.state(P)), FULL_LEVEL);
        assert_eq!(sounds(&world), [sound_id(READY_SOUND).unwrap()]);

        // At 8, a compostable item in the hand still takes the bone meal out.
        clear_events(&mut world);
        assert_eq!(
            click(&mut world, GameMode::Survival, &mut pie).result,
            SUCCESS
        );
        assert_eq!(pie.count(), 1);
        assert_eq!(level(world.state(P)), 0);
        let out = spawned(&world);
        assert_eq!(out.len(), 1);
        let item = &out[0];
        assert_eq!((item.item.as_str(), item.count), ("bone_meal", 1));
        assert_eq!((item.motion, item.pickup_delay), (None, 10));
        assert!((0.15..=0.85).contains(&item.pos[0]), "{:?}", item.pos);
        assert!((0.15..=0.85).contains(&item.pos[2]), "{:?}", item.pos);
        assert!((item.pos[1] - 65.01).abs() < 1e-9);
        assert_eq!(sounds(&world), [sound_id(EMPTY_SOUND).unwrap()]);
        // And with an empty hand.
        world.put(P, composter(8));
        clear_events(&mut world);
        let mut empty_hand = ItemStack::EMPTY;
        assert_eq!(
            click(&mut world, GameMode::Survival, &mut empty_hand).result,
            SUCCESS
        );
        assert_eq!(level(world.state(P)), 0);
        assert_eq!(spawned(&world).len(), 1);
        // Below 8 an empty hand does nothing.
        clear_events(&mut world);
        assert_eq!(
            click(&mut world, GameMode::Survival, &mut empty_hand).result,
            InteractionResult::Pass
        );
        assert!(spawned(&world).is_empty());

        // `onPlace` at level 7 (a command's composter) schedules the tick; other levels not.
        let other = BlockPos::new(4, 64, 0);
        world.put(other, composter(3));
        on_place(&mut world, composter(3), other, 0, false);
        assert!(!has_scheduled_tick(&world, TickKind::Block, other, block));
        world.put(other, composter(7));
        on_place(&mut world, composter(7), other, 0, false);
        assert!(has_scheduled_tick(&world, TickKind::Block, other, block));
        world.step(20);
        assert_eq!(level(world.state(other)), FULL_LEVEL);
    }
}
