//! `FishingRodItem.use`: a cast, or the reel-in of the hook the player already has out.
//!
//! The reel-in ([`fishing_hook::retrieve`]) costs the rod its durability and plays the retrieve
//! sound; a cast plays the throw sound first (Paper's order), then adds the hook, counts the
//! use and posts the game events. Both swing the arm and neither starts a cooldown.

use plank_items::ItemStack;

use super::super::place_context::Hand;
use super::super::use_on::{
    InteractionResult, ItemUse, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::entity::EntityRef;
use crate::entity::projectile::fishing_hook::{self, Caster, Fisher, RETRIEVE_SOUND, THROW_SOUND};
use crate::inventory::durability::{Durability, hurt_and_break};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext, post_entity_game_event};

/// The sound pitch: `0.4 / (random.nextFloat() * 0.4 + 0.8)`.
fn pitch(context: &mut UseContext<'_, '_>) -> f32 {
    0.4 / (context.random.next_float() * 0.4 + 0.8)
}

/// `ItemStack.causeUseVibration`: whether the stack's `use_effects` lets a use post its
/// vibration (absent component: no vibration).
fn vibrates(stack: &ItemStack) -> bool {
    match stack.get(plank_items::ComponentType::USE_EFFECTS) {
        Some(plank_items::ComponentValue::UseEffects(effects)) => effects.interact_vibrations,
        _ => false,
    }
}

/// `FishingRodItem.use`.
pub(super) fn use_rod(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    item_use: &ItemUse,
) -> UseOutcome {
    let placer = context.placer;
    let player = EntityRef::Player(placer.entity_id);
    let mut outcome = UseOutcome::of(InteractionResult::Success(SwingSource::Client));
    if let Some(hook) = fishing_hook::hook_of(world.as_dyn(), placer.uuid) {
        let fisher = Fisher {
            entity_id: placer.entity_id,
            feet: placer.feet,
            luck: item_use.luck,
        };
        let damage = fishing_hook::retrieve(world, hook, &fisher, stack);
        if hurt_and_break(stack, damage, placer.infinite_materials(), context.random)
            == Durability::Broke
        {
            outcome.replies.push(UseReply::ItemBroke { hand });
        }
        let pitch = pitch(context);
        super::sound_at(
            world,
            RETRIEVE_SOUND,
            SoundSource::Neutral,
            placer.feet,
            1.0,
            pitch,
        );
        if vibrates(stack) {
            post_entity_game_event(
                world,
                GameEvent::ITEM_INTERACT_FINISH,
                player,
                GameEventContext::of(player),
            );
        }
    } else {
        let pitch = pitch(context);
        super::sound_at(
            world,
            THROW_SOUND,
            SoundSource::Neutral,
            placer.feet,
            0.5,
            pitch,
        );
        let caster = Caster {
            entity_id: placer.entity_id,
            uuid: placer.uuid,
            feet: placer.feet,
            eyes: placer.eyes,
            yaw: placer.yaw,
            pitch: placer.pitch,
        };
        let _: Option<i32> = fishing_hook::cast(world, &caster, stack);
        // `FishingRodItem.use`: `awardStat(Stats.ITEM_USED.get(this))`.
        world.context().award.award(
            placer.entity_id,
            crate::stat::StatKind::Used,
            stack.item().name(),
            1,
        );
        if vibrates(stack) {
            post_entity_game_event(
                world,
                GameEvent::ITEM_INTERACT_START,
                player,
                GameEventContext::of(player),
            );
        }
    }
    outcome
}
