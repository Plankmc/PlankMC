//! Campfires (M9b design D23, D27; structs and codecs package BE, the tick and the food
//! package FU): the live state (`Items`, `CookingTimes`, `CookingTotalTimes`, Paper's
//! `Paper.StopCooking`), the ticker (cooking while lit, cooling while not) and food placed by
//! use.
//!
//! # Keys and types (spike S3)
//!
//! Four slots in `Items` (written even when empty), the progress and the totals as two
//! `IntArray`s of four, and Paper's `Paper.StopCooking`, a `ByteArray` of four (1 stops a slot),
//! always written. Soul campfires share the type `minecraft:campfire`.
//!
//! A campfire is no container: its items are its own ([`CampfireLive::items`]), and its
//! `setChanged` calls (every tick it holds food or cools) are counted with
//! [`super::BlockEntityStore::set_changed`].
//!
//! # The ticker (D27, spike S3)
//!
//! One ticker reads `lit` each tick (vanilla rebinds the wrapper in place, D24). Lit
//! (`cookTick`): each occupied slot's progress grows by one (unless Paper's `StopCooking` holds
//! it); at its total the `campfire_cooking` result (the item itself when no recipe takes it any
//! more) drops at the exact block centre with Paper's random motion
//! (`triangle(0, 0.11485)`, `triangle(0.2, 0.11485)`, `triangle(0, 0.11485)` from the level
//! random after the `nextInt(21) + 10` split), the slot empties but keeps its progress, and the
//! block is sent to clients (`sendBlockUpdated`): the broadcast carries the campfire's
//! `block_entity_data` (`{Items}`). Unlit (`cooldownTick`): every slot with progress loses 2,
//! floor 0. Either way a tick that held food or cooled calls `setChanged` (the chunk stays
//! unsaved, the comparators hear it), so the real commit runs, not the quiet write.
//!
//! # Food (D27)
//!
//! Using a `campfire_input` item on a campfire (lit or not) puts one item into the first empty
//! slot with its recipe's time as the total and progress 0 (one item used unless the player has
//! infinite materials), counts a `setChanged` and sends the block (`markUpdated`): a server
//! swing. A full campfire consumes the click. Any other item falls through to the shovel's
//! douse ([`crate::blocks::families::tier2_campfire::use_item_on`]). Contact damage is M10.

use plank_items::slot::{decode_slot_list, encode_slot_list};
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::LiveState;
use crate::blocks::families::state::get_bool;
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::random::RandomSource;
use crate::recipe::cooking;
use crate::recipe::model::RecipeType;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// Number of slots.
pub const SLOTS: usize = 4;
/// How much an unlit campfire's progress cools per tick (`BURN_COOL_SPEED`).
pub const BURN_COOL_SPEED: i32 = 2;

/// `Items`.
pub const ITEMS: &str = "Items";
/// `CookingTimes`: each slot's progress.
pub const COOKING_TIMES: &str = "CookingTimes";
/// `CookingTotalTimes`: each slot's total.
pub const COOKING_TOTAL_TIMES: &str = "CookingTotalTimes";
/// Paper's `Paper.StopCooking` (its campfire API).
pub const PAPER_STOP_COOKING: &str = "Paper.StopCooking";

/// The spread of a dropped result's motion: `0.05F × RandomSource.GAUSSIAN_SPREAD_FACTOR`.
const DROP_SPREAD: f64 = 0.114_850_001_711_398_36;

/// A campfire's own live keys, its `Items` included (the store's
/// [`super::LiveState::Campfire`]).
#[derive(Debug, Clone, PartialEq)]
pub struct CampfireLive {
    /// The four slots (undecodable entries stay locked in theirs).
    pub items: Vec<ItemSlot>,
    /// `CookingTimes` (vanilla's `cookingProgress`).
    pub cooking_progress: [i32; SLOTS],
    /// `CookingTotalTimes` (vanilla's `cookingTime`).
    pub cooking_total: [i32; SLOTS],
    /// Paper's `Paper.StopCooking`.
    pub stop_cooking: [bool; SLOTS],
}

impl Default for CampfireLive {
    /// A fresh campfire: four empty slots, everything 0.
    fn default() -> Self {
        Self {
            items: vec![ItemSlot::Empty; SLOTS],
            cooking_progress: [0; SLOTS],
            cooking_total: [0; SLOTS],
            stop_cooking: [false; SLOTS],
        }
    }
}

/// `System.arraycopy` of the first four values of an `IntArray` over zeros (a missing array
/// gives zeros).
fn four_ints(values: Option<&[i32]>) -> [i32; SLOTS] {
    let mut out = [0; SLOTS];
    for (target, value) in out.iter_mut().zip(values.unwrap_or(&[])) {
        *target = *value;
    }
    out
}

impl CampfireLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional` with
    /// Paper's `Paper.StopCooking`).
    pub fn decode(nbt: &Compound) -> Self {
        Self::decode_counting(nbt).0
    }

    /// [`CampfireLive::decode`], with the number of `Items` entries kept locked.
    pub fn decode_counting(nbt: &Compound) -> (Self, usize) {
        let (items, locked) = nbt.list(ITEMS).map_or_else(
            || (vec![ItemSlot::Empty; SLOTS], 0),
            |list| decode_slot_list(list, SLOTS),
        );
        let mut stop_cooking = [false; SLOTS];
        for (target, byte) in stop_cooking
            .iter_mut()
            .zip(nbt.byte_array(PAPER_STOP_COOKING).unwrap_or(&[]))
        {
            *target = *byte == 1;
        }
        (
            Self {
                items,
                cooking_progress: four_ints(nbt.int_array(COOKING_TIMES)),
                cooking_total: four_ints(nbt.int_array(COOKING_TOTAL_TIMES)),
                stop_cooking,
            },
            locked,
        )
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional` with Paper's key): `Items`
    /// even when empty.
    ///
    /// # Errors
    ///
    /// When a stack does not encode (the compound keeps its previous `Items`).
    pub fn encode(&self, nbt: &mut Compound) -> Result<(), plank_items::Error> {
        let items = encode_slot_list(&self.items)?;
        nbt.insert(ITEMS, Tag::List(items));
        nbt.insert(COOKING_TIMES, Tag::IntArray(self.cooking_progress.to_vec()));
        nbt.insert(
            COOKING_TOTAL_TIMES,
            Tag::IntArray(self.cooking_total.to_vec()),
        );
        nbt.insert(
            PAPER_STOP_COOKING,
            Tag::ByteArray(
                self.stop_cooking
                    .iter()
                    .map(|&stop| i8::from(stop))
                    .collect(),
            ),
        );
        Ok(())
    }
}

/// `Mth.clamp(int)`: `min` below it, else at most `max` (no panic when `max < min`).
const fn clamp(value: i32, min: i32, max: i32) -> i32 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// Paper's drop of a cooked result: item entities at the exact centre of the block at `pos`,
/// the stack split into pieces of `nextInt(21) + 10`, each with a triangular random motion
/// drawn from `random` and no pickup delay (`events` receives them in order).
pub fn drop_at_centre(
    random: &mut dyn RandomSource,
    events: &mut Vec<WorldEvent>,
    pos: BlockPos,
    mut result: ItemStack,
) {
    let at = [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ];
    while !result.is_empty() {
        let piece = result.split(random.next_int_bounded(21) + 10);
        let motion = [
            random.triangle(0.0, DROP_SPREAD),
            random.triangle(0.2, DROP_SPREAD),
            random.triangle(0.0, DROP_SPREAD),
        ];
        events.push(WorldEvent::SpawnItem {
            pos: at,
            stack: piece,
            motion: Some(motion),
            pickup_delay: 0,
            thrower: None,
            owner: None,
            motion_drawn: false,
        });
    }
}

/// `cookTick`: see the module documentation. Returns whether a slot was occupied (a
/// `setChanged`).
fn cook_tick(world: &mut dyn BlockWorld, pos: BlockPos, campfire: &mut CampfireLive) -> bool {
    let mut changed = false;
    for slot in 0..SLOTS {
        if campfire.items[slot].is_empty() {
            continue;
        }
        changed = true;
        if !campfire.stop_cooking[slot] {
            campfire.cooking_progress[slot] = campfire.cooking_progress[slot].wrapping_add(1);
        }
        if campfire.cooking_progress[slot] < campfire.cooking_total[slot] {
            continue;
        }
        // A locked stack cannot be cooked or dropped: it keeps its slot.
        let Some(item) = campfire.items[slot].stack().cloned() else {
            continue;
        };
        let result =
            cooking::find(RecipeType::CampfireCooking, &item, None).map_or(item, cooking::assemble);
        let context = world.context();
        let mut events = Vec::new();
        drop_at_centre(&mut context.random, &mut events, pos, result);
        for event in events {
            context.events.push(event);
        }
        campfire.items[slot] = ItemSlot::Empty;
        world.block_changed(pos);
        world.post_game_event(
            GameEvent::BLOCK_CHANGE,
            block_center(pos),
            &GameEventContext::of_state(world.state(pos)),
        );
    }
    changed
}

/// `cooldownTick`: every slot with progress loses 2, floor 0. Returns whether one had some (a
/// `setChanged`).
fn cooldown_tick(campfire: &mut CampfireLive) -> bool {
    let mut changed = false;
    for slot in 0..SLOTS {
        if campfire.cooking_progress[slot] > 0 {
            changed = true;
            campfire.cooking_progress[slot] = clamp(
                campfire.cooking_progress[slot] - BURN_COOL_SPEED,
                0,
                campfire.cooking_total[slot],
            );
        }
    }
    changed
}

/// The ticker of campfires and soul campfires (see the module documentation): cooking while
/// lit, cooling while not, one `setChanged` when the tick worked.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let lit = get_bool(world.state(pos), "lit");
    super::with_live_ticking(world, pos, |world, live| {
        let LiveState::Campfire(campfire) = &mut live.state else {
            return;
        };
        let changed = if lit {
            cook_tick(world, pos, campfire)
        } else {
            cooldown_tick(campfire)
        };
        if changed {
            // The entry is lent out: the store counts the call for its position.
            world.context().block_entities.set_changed(pos);
        }
    });
}

/// `placeFood`: one item of `stack` into the first empty slot, with its recipe's time as the
/// total (`false` when no slot is empty or no recipe takes it); counts a `setChanged` and sends
/// the block (`markUpdated`).
fn place_food(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    campfire: &mut CampfireLive,
    stack: &mut ItemStack,
    infinite_materials: bool,
    source: Option<EntityRef>,
) -> bool {
    let Some(slot) = campfire.items.iter().position(ItemSlot::is_empty) else {
        return false;
    };
    let Some(recipe) =
        cooking::find(RecipeType::CampfireCooking, stack, None).and_then(cooking::cooking)
    else {
        return false;
    };
    campfire.cooking_total[slot] = recipe.time;
    campfire.cooking_progress[slot] = 0;
    campfire.items[slot] = ItemSlot::from_stack(stack.copy_with_count(1));
    if !infinite_materials {
        stack.shrink(1);
    }
    world.context().block_entities.set_changed(pos);
    world.block_changed(pos);
    let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &context.with_state(world.state(pos)),
    );
    true
}

/// `CampfireBlock.useItemOn`'s cooking: a `campfire_input` item goes into the first empty slot
/// (a server swing), or consumes the click when it cannot; `None` when the click is not for
/// cooking or the campfire has no block entity (a shovel still douses through
/// [`crate::blocks::families::tier2_campfire::use_item_on`]).
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (hand, state);
    if !cooking::accepts(RecipeType::CampfireCooking, stack) {
        return None;
    }
    let pos = hit.pos;
    let infinite = context.placer.infinite_materials();
    let placed = super::with_live(world, pos, |world, live| match &mut live.state {
        LiveState::Campfire(campfire) => Some(place_food(
            world,
            pos,
            campfire,
            stack,
            infinite,
            Some(EntityRef::Player(context.placer.entity_id)),
        )),
        _ => None,
    })??;
    if placed {
        // `CampfireBlock.useItemOn`: a placed food counts the campfire interaction.
        world.context().award.award_stat(
            context.placer.entity_id,
            crate::award::stat::INTERACT_WITH_CAMPFIRE,
            1,
        );
    }
    Some(UseOutcome::of(if placed {
        InteractionResult::Success(SwingSource::Server)
    } else {
        InteractionResult::Consume
    }))
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::block_entity::{Live, ensure};
    use crate::blocks::families::state::with_bool;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::Direction;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    fn campfire_state(name: &str, lit: bool) -> u16 {
        let state = plank_data::blocks::default_state(name).unwrap();
        with_bool(state, "lit", lit)
    }

    /// A campfire placed with flags 3 (its block entity created with Paper's fields), the chunk
    /// saved afterwards.
    fn place(world: &mut MemoryWorld, pos: BlockPos, name: &str, lit: bool) {
        world.set_block_default(pos, campfire_state(name, lit), UpdateFlags::ALL);
        ensure(world, pos).unwrap();
        world.mark_saved(pos.chunk());
    }

    fn live(world: &MemoryWorld, pos: BlockPos) -> CampfireLive {
        match world
            .context_ref()
            .block_entities
            .get(pos)
            .map(|l| &l.state)
        {
            Some(LiveState::Campfire(campfire)) => campfire.clone(),
            other => panic!("not a campfire: {other:?}"),
        }
    }

    fn unsaved(world: &MemoryWorld, pos: BlockPos) -> bool {
        world.chunk(pos.chunk()).unwrap().is_unsaved()
    }

    fn placer(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(2.5, -58.38, -1.5),
            feet: Vec3::new(2.5, -60.0, -1.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// Uses `stack` on the campfire at `pos` (the block's own `useItemOn`).
    fn use_on(
        world: &mut MemoryWorld,
        pos: BlockPos,
        mode: GameMode,
        stack: &mut ItemStack,
    ) -> Option<UseOutcome> {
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
            hotbar: None,
        };
        let state = world.state(pos);
        let hit = Hit {
            pos,
            face: Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        };
        use_item_on(world, &mut context, Hand::Main, stack, state, hit)
    }

    /// A spawned item: position, stack, motion, pickup delay.
    type Spawned = ([f64; 3], ItemStack, Option<[f64; 3]>, i32);

    fn spawned(world: &mut MemoryWorld) -> Vec<Spawned> {
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::SpawnItem {
                    pos,
                    stack,
                    motion,
                    pickup_delay,
                    ..
                } => Some((pos, stack, motion, pickup_delay)),
                _ => None,
            })
            .collect()
    }

    /// D27, S3 item 1: food by use goes into the first empty slot with its recipe's time,
    /// progress 0, one item used (none in creative); the block is sent and the chunk unsaved;
    /// a full campfire consumes the click; other items fall through to the douse.
    #[test]
    fn campfire_food_by_use() {
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let pos = BlockPos::new(2, -60, 0);
        place(&mut world, pos, "minecraft:campfire", true);
        world.listen(pos, 16);
        let mut beef = stack("minecraft:beef", 5);
        let outcome = use_on(&mut world, pos, GameMode::Survival, &mut beef).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Server)
        );
        // GX: placing food posts `block_change` with the new state.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].origin, block_center(pos));
        assert_eq!(beef.count(), 4);
        let keys = live(&world, pos);
        assert_eq!(keys.items[0].stack(), Some(&stack("minecraft:beef", 1)));
        assert_eq!(
            (keys.cooking_progress, keys.cooking_total),
            ([0; 4], [600, 0, 0, 0])
        );
        assert!(world.changed().contains(&pos));
        assert!(unsaved(&world, pos));
        // Written through: the broadcast's `block_entity_data` reads the item.
        let saved = world.block_entity(pos).unwrap().nbt.clone();
        assert_eq!(saved.list(ITEMS).map(<[_]>::len), Some(1));
        assert_eq!(
            saved.int_array(COOKING_TOTAL_TIMES),
            Some(&[600, 0, 0, 0][..])
        );
        // A creative player keeps the item; an unlit soul campfire takes food too.
        let mut mutton = stack("minecraft:mutton", 1);
        use_on(&mut world, pos, GameMode::Creative, &mut mutton).unwrap();
        assert_eq!(mutton.count(), 1);
        let soul = BlockPos::new(2, -60, 2);
        place(&mut world, soul, "minecraft:soul_campfire", false);
        use_on(&mut world, soul, GameMode::Survival, &mut mutton).unwrap();
        assert!(mutton.is_empty());
        assert_eq!(
            live(&world, soul).items[0].stack(),
            Some(&stack("minecraft:mutton", 1))
        );
        // Four slots, then the click is consumed without taking anything.
        for _ in 0..2 {
            use_on(&mut world, pos, GameMode::Survival, &mut beef).unwrap();
        }
        assert_eq!(beef.count(), 2);
        let outcome = use_on(&mut world, pos, GameMode::Survival, &mut beef).unwrap();
        assert_eq!(outcome.result, InteractionResult::Consume);
        assert_eq!(beef.count(), 2);
        // Not food (a shovel, stone): the block's other uses decide.
        assert!(
            use_on(
                &mut world,
                pos,
                GameMode::Survival,
                &mut stack("minecraft:stone", 1)
            )
            .is_none()
        );
        assert!(
            use_on(
                &mut world,
                pos,
                GameMode::Survival,
                &mut stack("minecraft:wooden_shovel", 1)
            )
            .is_none()
        );
        // `CampfireBlock.useItemOn`: each placed food counts the interaction, the consumed
        // click of a full campfire does not.
        let log = awards.log.lock().unwrap();
        let counted = log
            .iter()
            .filter(|line| line.as_str() == "stat:7:minecraft:interact_with_campfire:1")
            .count();
        assert_eq!(counted, 5, "{log:?}");
    }

    /// D27, S3 item 3: the result drops in the tick the progress reaches 600, at the exact
    /// block centre, with the triangular motion drawn from the level random after the split
    /// draw, no pickup delay; the slot empties but keeps its progress.
    #[test]
    fn campfire_drop_at_centre_after_600() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(2, -60, 0);
        place(&mut world, pos, "minecraft:campfire", true);
        let mut beef = stack("minecraft:beef", 2);
        use_on(&mut world, pos, GameMode::Survival, &mut beef).unwrap();
        world.step(10);
        use_on(&mut world, pos, GameMode::Survival, &mut beef).unwrap();
        world.context().events.drain();
        world.step(589);
        assert_eq!(live(&world, pos).cooking_progress, [599, 589, 0, 0]);
        assert!(spawned(&mut world).is_empty());
        // The level random as it is before the drop tick gives the expected motion.
        let mut expected = world.context_ref().random.clone();
        let _split = expected.next_int_bounded(21);
        let motion = [
            expected.triangle(0.0, DROP_SPREAD),
            expected.triangle(0.2, DROP_SPREAD),
            expected.triangle(0.0, DROP_SPREAD),
        ];
        world.step(1);
        let drops = spawned(&mut world);
        assert_eq!(
            drops,
            vec![(
                [2.5, -59.5, 0.5],
                stack("minecraft:cooked_beef", 1),
                Some(motion),
                0
            )]
        );
        let keys = live(&world, pos);
        assert!(keys.items[0].is_empty());
        assert_eq!(keys.cooking_progress, [600, 590, 0, 0]);
        // The second slot drops 10 ticks later; the emptied slots keep their progress.
        world.step(9);
        assert!(spawned(&mut world).is_empty());
        world.step(1);
        assert_eq!(spawned(&mut world).len(), 1);
        assert_eq!(live(&world, pos).cooking_progress, [600, 600, 0, 0]);
        // An empty campfire does nothing: no `setChanged`, the chunk stays saved.
        world.mark_saved(pos.chunk());
        world.step(5);
        assert!(!unsaved(&world, pos));
        // Placing food resets its slot's progress. Paper's `StopCooking` holds a slot's
        // progress (the tick still counts as working).
        let mut more = stack("minecraft:beef", 1);
        use_on(&mut world, pos, GameMode::Survival, &mut more).unwrap();
        world.step(3);
        assert_eq!(live(&world, pos).cooking_progress[0], 3);
        if let Some(Live {
            state: LiveState::Campfire(campfire),
            ..
        }) = world.context().block_entities.get_mut(pos)
        {
            campfire.stop_cooking[0] = true;
        }
        world.mark_saved(pos.chunk());
        world.step(3);
        assert_eq!(live(&world, pos).cooking_progress[0], 3);
        assert!(unsaved(&world, pos));
    }

    /// D27, S3 item 4: unlit, every slot with progress cools by 2 (floor 0) and calls
    /// `setChanged`; relit, it cooks again from there.
    #[test]
    fn unlit_cools_by_2() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(2, -60, 2);
        place(&mut world, pos, "minecraft:soul_campfire", true);
        let mut mutton = stack("minecraft:mutton", 1);
        use_on(&mut world, pos, GameMode::Survival, &mut mutton).unwrap();
        world.step(300);
        assert_eq!(live(&world, pos).cooking_progress[0], 300);
        let lit = world.state(pos);
        world.set_block_default(pos, with_bool(lit, "lit", false), UpdateFlags::ALL);
        world.mark_saved(pos.chunk());
        world.step(10);
        assert_eq!(live(&world, pos).cooking_progress[0], 280);
        assert!(unsaved(&world, pos));
        world.set_block_default(pos, lit, UpdateFlags::ALL);
        world.step(1);
        assert_eq!(live(&world, pos).cooking_progress[0], 281);
        // Floor 0: an odd progress ends at 0, then nothing more is counted.
        let mut keys = live(&world, pos);
        keys.items[0] = ItemSlot::Empty;
        keys.cooking_progress = [3, 0, 0, 0];
        if let Some(Live {
            state: LiveState::Campfire(c),
            ..
        }) = world.context().block_entities.get_mut(pos)
        {
            *c = keys;
        }
        world.set_block_default(pos, with_bool(lit, "lit", false), UpdateFlags::ALL);
        world.step(2);
        assert_eq!(live(&world, pos).cooking_progress[0], 0);
        world.mark_saved(pos.chunk());
        world.step(2);
        assert!(!unsaved(&world, pos));
    }

    /// D27, S3 items 1, 3, 4: every change clients see as `block_entity_data` sends the block
    /// (the broadcast carries the campfire's update tag) with the `Items` already written
    /// through: food placed, a result dropped, put out and relit. Cooking ticks send nothing.
    #[test]
    fn campfire_block_entity_data() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(2, -60, 0);
        place(&mut world, pos, "minecraft:campfire", true);
        let base = world.changed().len();
        let mut beef = stack("minecraft:beef", 1);
        use_on(&mut world, pos, GameMode::Survival, &mut beef).unwrap();
        assert_eq!(&world.changed()[base..], &[pos]);
        let items = |world: &MemoryWorld| {
            world
                .block_entity(pos)
                .unwrap()
                .nbt
                .list(ITEMS)
                .map_or(0, <[_]>::len)
        };
        assert_eq!(items(&world), 1);
        world.step(599);
        assert_eq!(world.changed().len(), base + 1, "cooking sends nothing");
        world.step(1);
        assert_eq!(&world.changed()[base + 1..], &[pos]);
        assert_eq!(items(&world), 0);
        // Putting it out and relighting are block changes (flags 3) of the campfire.
        let lit = world.state(pos);
        world.set_block_default(pos, with_bool(lit, "lit", false), UpdateFlags::ALL);
        world.set_block_default(pos, lit, UpdateFlags::ALL);
        assert_eq!(&world.changed()[base + 2..], &[pos, pos]);
    }
}
