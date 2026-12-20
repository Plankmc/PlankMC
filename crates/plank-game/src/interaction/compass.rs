//! `CompassItem.useOn`: a compass binds to a lodestone.

use std::sync::Arc;

use plank_items::ItemStack;
use plank_items::components::records::{GlobalPos, LodestoneTracker, Pos};
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::Identifier;

use super::place_context::Hit;
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome, UseReply};
use crate::blocks::families::state::name;
use crate::redstone::interact::play_sound;
use crate::stat::StatKind;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The item's `useOn`: a compass clicked on a lodestone locks onto it. One compass is bound
/// in place; a larger stack (or a creative player's) keeps its stack and the bound compass
/// goes to the inventory. `None` for another item or another block.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    if stack.item().name() != "minecraft:compass"
        || name(world.state(hit.pos)) != "minecraft:lodestone"
    {
        return None;
    }
    let placer = context.placer;
    // 26.3 passes the volume and pitch explicitly, 26.4 leaves them to the defaults: both
    // play 1.0 at pitch 1.0.
    play_sound(
        world,
        hit.pos,
        "minecraft:item.lodestone_compass.lock",
        SoundSource::Players,
        1.0,
        1.0,
        None,
    );
    let target = LodestoneTracker {
        target: Some(GlobalPos {
            dimension: Identifier::parse(world.context_ref().environment.level_id)
                .unwrap_or_else(|_| unreachable!("a valid level dimension id")),
            pos: Pos {
                x: hit.pos.x,
                y: hit.pos.y,
                z: hit.pos.z,
            },
        }),
        tracked: true,
    };
    let mut replies = Vec::new();
    if !placer.infinite_materials() && stack.count() == 1 {
        stack.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(target)),
        );
    } else {
        // `transmuteCopy(Items.COMPASS, 1)`: the same component patch on a compass, then the
        // tracker; `consume` keeps a creative player's stack, and the copy goes to the
        // inventory (or is dropped when it does not fit).
        let mut bound = ItemStack::new(
            plank_items::ItemId::from_name("minecraft:compass")
                .unwrap_or_else(|| unreachable!("the compass item")),
            1,
            stack.patch().clone(),
        );
        bound.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(target)),
        );
        if !placer.infinite_materials() {
            stack.shrink(1);
        }
        replies.push(UseReply::GiveItem {
            stack: bound,
            unless_present: false,
        });
    }
    world
        .context()
        .award
        .award(placer.entity_id, StatKind::Used, "minecraft:compass", 1);
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}
