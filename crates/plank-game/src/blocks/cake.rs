//! Cakes and candle cakes (M10 design D30): eating a slice (2 food, 0.1 saturation modifier)
//! by use when the player can eat, the `bites` property, the `eat_cake_slice` award, the
//! candles a candle cake drops.
//!
//! The block rules cannot reach the player's food, so the application lends the user as an
//! [`Eater`] in the level's context for the use ([`crate::world::WorldContext::eater`]): the
//! cake reads `canEat(false)` from it and counts the slices eaten, which the application
//! feeds to the player afterwards (S15: two `set_health`, Paper's eat hook and the tick's).
//! Without an eater (a use the application did not lend one to) nobody can eat.
//!
//! - A candle (`#candles`) on an uneaten cake becomes that candle's candle cake (the candle
//!   used up, `block.cake.add_candle`); anything else asks for the empty-hand use.
//! - On a candle cake, flint and steel and fire charges pass to the item (which lights it), an
//!   empty hand on the lit candle (the hit above half the block) puts it out
//!   (`block.candle.extinguish`, flags 11); the rest asks for the empty-hand use.
//! - The empty-hand use eats a slice: `bites` + 1, or the block removed after the seventh; a
//!   candle cake becomes a cake with one bite and drops its candle.

use plank_items::{ItemId, ItemStack};

use crate::blocks::families::state::{default_of, get_bool, get_int, name, with_int};
use crate::blocks::sign::play_block_sound;
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::drops::pop_resource;
use crate::stat::StatKind;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, remove_block};

/// A slice's food.
pub const SLICE_NUTRITION: i32 = 2;
/// A slice's saturation modifier.
pub const SLICE_SATURATION_MODIFIER: f32 = 0.1;
/// The last `bites` value before the cake is gone.
pub const MAX_BITES: i32 = 6;
/// The sound of a candle put on a cake.
const ADD_CANDLE_SOUND: &str = "minecraft:block.cake.add_candle";
/// The `eat_cake_slice` statistic.
pub const EAT_CAKE_SLICE: &str = "minecraft:eat_cake_slice";

/// The player of a block use as a cake sees them (see the module documentation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Eater {
    /// The player's entity id.
    pub entity_id: i32,
    /// `canEat(false)`: food below 20, or the invulnerable ability.
    pub can_eat: bool,
    /// The slices eaten during the use (the application feeds them).
    pub slices: u32,
}

const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

/// `CakeBlock.useItemOn` / `CandleCakeBlock.useItemOn` (a candle on a cake, flint and steel
/// on a candle cake); `None` for a click it does not take.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    let item = stack.item().name();
    if name(state) == "minecraft:cake" {
        if is_candle(stack)
            && get_int(state, "bites") == Some(0)
            && let Some(cake) = default_of(&format!("{item}_cake"))
        {
            if !context.placer.infinite_materials() {
                stack.shrink(1);
            }
            play_block_sound(world, hit.pos, ADD_CANDLE_SOUND);
            world.set_block_default(hit.pos, cake, UpdateFlags::ALL);
            let player = context.placer.entity_id;
            world.post_game_event(
                GameEvent::BLOCK_CHANGE,
                block_center(hit.pos),
                &GameEventContext::of(EntityRef::Player(player)),
            );
            world
                .context()
                .award
                .award(player, StatKind::Used, &item, 1);
            return Some(UseOutcome::of(SUCCESS));
        }
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    }
    if matches!(item, "minecraft:flint_and_steel" | "minecraft:fire_charge") {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    if candle_hit(hit) && stack.is_empty() && get_bool(state, "lit") {
        // `AbstractCandleBlock.extinguish`: flags 11, the sound and `block_change`.
        crate::blocks::candle::extinguish(world, Some(context.placer.entity_id), state, hit.pos);
        return Some(UseOutcome::of(SUCCESS));
    }
    Some(UseOutcome::of(InteractionResult::TryWithEmptyHand))
}

/// `CakeBlock.useWithoutItem` (eat a slice) / `CandleCakeBlock.useWithoutItem`; `None` for a
/// click it does not take.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    let candle_cake = name(state) != "minecraft:cake";
    let id = context.placer.entity_id;
    let can_eat = world
        .context_ref()
        .eater
        .is_some_and(|eater| eater.entity_id == id && eater.can_eat);
    if !can_eat {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    if let Some(eater) = world.context().eater.as_mut() {
        eater.slices += 1;
    }
    world.context().award.award_stat(id, EAT_CAKE_SLICE, 1);
    let cake = if candle_cake {
        default_of("minecraft:cake").unwrap_or(state)
    } else {
        state
    };
    let bites = get_int(cake, "bites").unwrap_or(0);
    let context_of = GameEventContext::of(EntityRef::Player(id));
    world.post_game_event(GameEvent::EAT, block_center(pos), &context_of);
    if bites < MAX_BITES {
        world.set_block_default(pos, with_int(cake, "bites", bites + 1), UpdateFlags::ALL);
    } else {
        remove_block(world, pos, false);
        world.post_game_event(GameEvent::BLOCK_DESTROY, block_center(pos), &context_of);
    }
    if candle_cake {
        // `dropResources`: the candle cake's loot is its candle.
        let candle = name(state)
            .strip_suffix("_cake")
            .and_then(ItemId::from_name);
        let block_drops = world.context_ref().rules.block_drops;
        if let Some(candle) = candle
            && let Some(event) = pop_resource(
                &mut *context.random,
                pos,
                ItemStack::of(candle, 1),
                block_drops,
            )
        {
            world.context().events.push(event);
        }
    }
    Some(UseOutcome::of(SUCCESS))
}

/// The stack is a candle (`#minecraft:candles`).
fn is_candle(stack: &ItemStack) -> bool {
    plank_data::tags::registry_tag("minecraft:item", "minecraft:candles")
        .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `CandleCakeBlock.candleHit`: the hit is above the middle of the block.
fn candle_hit(hit: Hit) -> bool {
    hit.location.y - f64::from(hit.pos.y) > 0.5
}

#[cfg(test)]
mod tests;
