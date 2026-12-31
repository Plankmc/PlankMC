//! A water bottle on a mud-convertible block (`PotionItem.useOn`, both versions): the clicked
//! face must not be the bottom, the block must be in `#convertible_to_mud` and the bottle must
//! hold water. Then the generic splash sound plays at the block, the bottle is swapped for a
//! glass bottle, five splash particles are sent above it, the empty-bottle sound plays, the
//! fluid-place game event posts and the block becomes mud.
//!
//! The item swap differs between the versions: 26.3 runs `ItemUtils.createFilledResult` (a
//! creative player keeps the bottle and is handed a glass bottle unless the inventory holds
//! one; otherwise one bottle is used and the glass bottle takes its place or goes to the
//! inventory); 26.4 consumes one with `ItemStack.consume` and lets the stack's
//! `use_remainder` component (a glass bottle) do the swap, so a creative player gets nothing.

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};

use super::bottle::is_water_bottle;
use super::place_context::{Hand, Hit, Placer};
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome, UseReply};
use crate::blocks::families::state;
use crate::blocks::sign;
use crate::world::BlockWorld;
use crate::world::events::{Particle, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// `PotionItem.useOn`: `None` when the click is not a water bottle on a mud block.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    if stack.item().name() != "minecraft:potion"
        || hit.face == crate::world::Direction::Down
        || !is_water_bottle(stack)
        || !state::in_static_tag(world.state(hit.pos), "minecraft:convertible_to_mud")
    {
        return None;
    }
    let placer = context.placer;
    sign::play_block_sound(world, hit.pos, "minecraft:entity.generic.splash");
    let mut replies = Vec::new();
    swap_bottle(placer, stack, &mut replies);
    // Five splash particles at random points above the block (the draws happen either way).
    let random = &mut *context.random;
    let splash = plank_items::registry::id_of("minecraft:particle_type", "minecraft:splash");
    for _ in 0..5 {
        let pos = [
            f64::from(hit.pos.x) + random.next_double(),
            f64::from(hit.pos.y) + 1.0,
            f64::from(hit.pos.z) + random.next_double(),
        ];
        if let Some(splash) = splash {
            world.context().events.push(WorldEvent::Particles {
                particle: Particle::Simple(splash),
                override_limiter: false,
                always_show: false,
                pos,
                dist: [0.0; 3],
                max_speed: [1.0; 3],
                count: 1,
            });
        }
    }
    sign::play_block_sound(world, hit.pos, "minecraft:item.bottle.empty");
    world.post_game_event(
        GameEvent::FLUID_PLACE,
        block_center(hit.pos),
        &GameEventContext::default(),
    );
    if let Some(mud) = plank_data::default_state!("minecraft:mud") {
        world.set_block_default(hit.pos, mud, UpdateFlags::ALL);
    }
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// The hand swap of the two versions (see the module documentation).
fn swap_bottle(placer: &Placer, stack: &mut ItemStack, replies: &mut Vec<UseReply>) {
    let before = stack.clone();
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        if !placer.infinite_materials() {
            stack.shrink(1);
        }
        if stack.count() >= before.count() {
            return;
        }
        let Some(ComponentValue::UseRemainder(template)) = before.get(ComponentType::USE_REMAINDER)
        else {
            return;
        };
        let remainder = template.create();
        if stack.is_empty() {
            *stack = remainder;
        } else {
            replies.push(UseReply::GiveItem {
                stack: remainder,
                unless_present: false,
            });
        }
        return;
    }
    let bottle = bottle();
    if placer.infinite_materials() {
        replies.push(UseReply::GiveItem {
            stack: bottle,
            unless_present: true,
        });
        return;
    }
    stack.shrink(1);
    if stack.is_empty() {
        *stack = bottle;
    } else {
        replies.push(UseReply::GiveItem {
            stack: bottle,
            unless_present: false,
        });
    }
}

/// One glass bottle.
fn bottle() -> ItemStack {
    plank_items::ItemId::from_name("minecraft:glass_bottle")
        .map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1))
}
