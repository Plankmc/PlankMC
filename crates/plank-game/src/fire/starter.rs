//! Fire starters (design D22; package FI): flint and steel and fire charges used on a block,
//! TNT clicked with either, and the dispenser's flint and steel.
//!
//! **Use on a block** ([`use_on`], `FlintAndSteelItem.useOn` and `FireChargeItem.useOn`): an
//! unlit campfire, candle or candle cake that is not waterlogged ([`can_light`]) becomes lit;
//! otherwise, where fire can be placed at the clicked position plus the face
//! ([`place::can_be_placed_at`], facing the player's horizontal direction), the placement state
//! ([`place::get_state`]) is written there; otherwise the use fails. Flint and steel plays
//! `item.flintandsteel.use` (pitch `0.8 + nextFloat() × 0.4`) to everyone but the user, writes
//! with flags 11 and takes one durability point (none in creative); a fire charge plays
//! `item.firecharge.use` (pitch `1 + (nextFloat() − nextFloat()) × 0.2`) to everyone, writes
//! with flags 3 and shrinks by one (creative keeps it, through the use dispatch). The pitches
//! come from the use's level random, drawn before the write.
//!
//! **TNT** clicked with either ([`tnt_use_item_on`]): the click is consumed and nothing
//! happens (lead decision, §5 "TNT and fire"; Paper primes it, removes the block and uses the
//! item).
//!
//! **The dispenser's flint and steel** ([`dispense_flint_and_steel`],
//! `FlintAndSteelDispenseItemBehavior`): fire where it can be placed in front (flags 3, facing
//! the dispenser's facing), else a campfire, candle or candle cake in front is lit (flags 3);
//! TNT in front fails (vanilla's path when priming is refused: level event 1001, no
//! durability). Anything else still counts as a success, as in vanilla (the behaviour starts
//! successful and only a refused priming fails it): the dispenser clicks (1000) and the item
//! takes its durability point. Sulfur cubes in front (entities) are M10.

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::place;
use crate::blocks::families::state::{get_bool, has, in_tag, name, with_bool};
use crate::blocks::families::tier2_tools::hurt_held_item;
use crate::blocks::sign::sound_id;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, relative};

/// The flint and steel's use sound.
pub const FLINT_AND_STEEL_SOUND: &str = "minecraft:item.flintandsteel.use";
/// The fire charge's use sound.
pub const FIRE_CHARGE_SOUND: &str = "minecraft:item.firecharge.use";

/// Whether `state` can be lit by flint and steel, a fire charge or a dispenser
/// (`CampfireBlock.canLight`, `CandleBlock.canLight`, `CandleCakeBlock.canLight`): a campfire
/// or candle that is neither lit nor waterlogged, or an unlit candle cake.
pub fn can_light(state: u16) -> bool {
    let unlit = has(state, "lit") && !get_bool(state, "lit");
    let dry = has(state, "waterlogged") && !get_bool(state, "waterlogged");
    if in_tag(state, "minecraft:campfires") || in_tag(state, "minecraft:candles") {
        unlit && dry
    } else {
        in_tag(state, "minecraft:candle_cakes") && unlit
    }
}

/// `level.playSound(except, pos, sound, BLOCKS, 1, pitch)` at the block's centre.
fn play_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    sound: &str,
    pitch: f32,
    except: Option<i32>,
) {
    if let Some(sound) = sound_id(sound) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch,
            except,
        });
    }
}

/// `FlintAndSteelItem.useOn` and `FireChargeItem.useOn` (the use dispatch asks only for those
/// two items); see the module documentation. Always `Some`: these items answer every click on
/// a block.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let flint_and_steel = stack.item().name() == "minecraft:flint_and_steel";
    let placer = context.placer;
    let clicked = world.state(hit.pos);
    let lights = can_light(clicked);
    let pos = if lights {
        hit.pos
    } else {
        let target = relative(hit.pos, hit.face);
        if !place::can_be_placed_at(world.as_dyn(), target, placer.direction(), context.random) {
            return Some(UseOutcome::of(InteractionResult::Fail));
        }
        target
    };
    if flint_and_steel {
        let pitch = context.random.next_float() * 0.4 + 0.8;
        play_sound(
            world,
            pos,
            FLINT_AND_STEEL_SOUND,
            pitch,
            Some(placer.entity_id),
        );
    } else {
        let random = &mut *context.random;
        let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
        play_sound(world, pos, FIRE_CHARGE_SOUND, pitch, None);
    }
    // The fire's state is computed after the sound, like vanilla's.
    let new_state = if lights {
        with_bool(clicked, "lit", true)
    } else {
        place::get_state(world.as_dyn(), pos)
    };
    let flags = if flint_and_steel {
        UpdateFlags::ALL_IMMEDIATE
    } else {
        UpdateFlags::ALL
    };
    world.set_block_default(pos, new_state, flags);
    let mut replies = Vec::new();
    if flint_and_steel {
        hurt_held_item(stack, 1, placer, hand, context.random, &mut replies);
    } else {
        stack.shrink(1);
    }
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// `TntBlock.useItemOn` with flint and steel or a fire charge (the use dispatch asks only for
/// TNT): the click is consumed and nothing happens (lead decision; Paper primes the TNT).
pub fn tnt_use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, hit);
    (name(state) == "minecraft:tnt")
        .then(|| UseOutcome::of(InteractionResult::Success(SwingSource::Client)))
}

/// `FlintAndSteelDispenseItemBehavior.execute` for a dispenser at the block behind `target`
/// facing `facing`: whether it succeeded (the caller then damages the item and clicks 1000,
/// else 1001); see the module documentation. The portal axis draw of a vertical facing comes
/// from the level random.
pub fn dispense_flint_and_steel(
    world: &mut dyn BlockWorld,
    target: BlockPos,
    facing: Direction,
) -> bool {
    let target_state = world.state(target);
    let mut random = world.context_ref().random.clone();
    let placeable = place::can_be_placed_at(world.as_dyn(), target, facing, &mut random);
    world.context().random = random;
    if placeable {
        let fire = place::get_state(world.as_dyn(), target);
        world.set_block_default(target, fire, UpdateFlags::ALL);
        true
    } else if can_light(target_state) {
        world.set_block_default(
            target,
            with_bool(target_state, "lit", true),
            UpdateFlags::ALL,
        );
        true
    } else {
        // TNT stays (lead; Paper primes it): vanilla's refused priming fails the behaviour.
        // Anything else leaves the behaviour's initial success.
        name(target_state) != "minecraft:tnt"
    }
}
