//! Pumpkin carving (`PumpkinBlock.useItemOn`): shears turn a pumpkin into a carved
//! pumpkin facing the clicked side (from a top or bottom click, the opposite of the
//! player's facing), drop the carve loot (four pumpkin seeds) just outside that face,
//! play the carve sound, wear the shears by one, post the `shear` game event and count
//! the shears used.

use plank_items::ItemStack;

use crate::blocks::families::state::{Axis, axis, name, step, with_dir};
use crate::blocks::families::tier2_tools;
use crate::blocks::sign::play_block_sound;
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::stat::StatKind;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The carved pumpkin the clicked pumpkin becomes.
const CARVED: &str = "minecraft:carved_pumpkin";
/// The table of what carving drops (four pumpkin seeds).
const CARVE_TABLE: &str = "minecraft:carve/pumpkin";
/// `SoundEvents.PUMPKIN_CARVE`.
const CARVE_SOUND: &str = "minecraft:block.pumpkin.carve";

/// `PumpkinBlock.useItemOn`: shears on a pumpkin carve it; `None` for another item or
/// block (the click goes on to the empty hand and the item).
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if name(state) != "minecraft:pumpkin" || stack.item().name() != "minecraft:shears" {
        return None;
    }
    // `Stats.ITEM_USED.get(Items.SHEARS)`, read before the shears may break.
    let used = stack.item().name().to_owned();
    let pos = hit.pos;
    let clicked = hit.face;
    // `getDirection`: from a top or bottom click the player's opposite facing.
    let direction = if axis(clicked) == Axis::Y {
        context.placer.direction().opposite()
    } else {
        clicked
    };
    let [sx, _, sz] = step(direction);
    // The table is rolled first, then each stack appears at the block corner facing
    // that way with its own two motion draws.
    let drops =
        crate::loot::interact::roll_block_interact(world, CARVE_TABLE, pos, state, Some(stack));
    for drop in drops {
        let random = &mut *context.random;
        let motion = [
            0.05 * f64::from(sx) + random.next_double_between(0.0, 0.02),
            0.05,
            0.05 * f64::from(sz) + random.next_double_between(0.0, 0.02),
        ];
        world.context().events.push(WorldEvent::SpawnItem {
            pos: [
                f64::from(pos.x) + 0.5 + f64::from(sx) * 0.65,
                f64::from(pos.y) + 0.1,
                f64::from(pos.z) + 0.5 + f64::from(sz) * 0.65,
            ],
            stack: drop,
            motion: Some(motion),
            // A plain new item entity: no pickup delay.
            pickup_delay: 0,
            thrower: None,
            owner: None,
            motion_drawn: false,
        });
    }
    play_block_sound(world, pos, CARVE_SOUND);
    let carved = plank_data::default_state!(CARVED)
        .map_or(0, |carved| with_dir(carved, "facing", direction));
    // Flags 11: `UPDATE_ALL_IMMEDIATE`.
    world.set_block_default(pos, carved, UpdateFlags::ALL_IMMEDIATE);
    let placer = context.placer;
    let mut replies = Vec::new();
    tier2_tools::hurt_held_item(stack, 1, placer, hand, context.random, &mut replies);
    world.post_game_event(
        GameEvent::SHEAR,
        block_center(pos),
        &GameEventContext::of(EntityRef::Player(placer.entity_id)),
    );
    world
        .context()
        .award
        .award(placer.entity_id, StatKind::Used, &used, 1);
    // `InteractionResult.SUCCESS` is client-predicted: the server does not swing for the user.
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}
