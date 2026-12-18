//! `minecraft:pufferfish` (FI): the puff state, its timers, the scare goal and the sting.
//!
//! **Goals**: the fish goals ([`super::fish`], no flock follow), then the puff goal (1): it
//! runs while a living entity within 2 blocks of the box is scary (alive, not a spectator, not
//! a creative player, not of `#not_scary_for_pufferfish`; the fish itself never counts). Its
//! start sets `inflateCounter` to 1 and `deflateTimer` to 0; its stop sets `inflateCounter`
//! to 0.
//!
//! **Tick** (`Pufferfish.tick`, before the mob tick, for a live fish with AI): while
//! `inflateCounter > 0`, a small fish puffs to mid, and a mid fish past 40 to full; else a
//! puffed fish deflates, full to mid past a `deflateTimer` of 60 and mid to small past 100.
//! Each change asks Paper's `entity.puffer_fish_state_change` hook first: a cancel keeps the
//! state and holds the counter or timer; otherwise the blow up or blow out sound plays
//! (`makeSound`) and the state, its synched value and the box change. The counter or timer
//! then counts up.
//!
//! **Stings**: after `aiStep`, a puffed fish touches every live, scary mob whose box meets
//! its own grown by 0.3: `1 + puffState` `mob_attack` damage and, when that hurt, poison for
//! `60 × puffState` ticks and `entity.puffer_fish.sting` (volume and pitch 1). A player who
//! touches a puffed fish ([`player_touch`]) takes the same damage and poison, and unless the
//! fish is silent gets game event 9 (`PUFFER_FISH_STING`). Teams never prevent it (Plank has
//! no teams).
//!
//! `PuffState` is saved (clamped to at most 2 on load) and synched as `PUFF_STATE`; the box
//! is the type's × 0.5, 0.7 or 1 (states 0, 1, 2).

use plank_data::shapes::Aabb;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::fish::{FishGoal, make_sound};
use crate::entity::EntityRef;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::events::EntityEvent;
use crate::entity::players::{PlayerChange, PlayerPort};
use crate::hooks::{Decision, PufferFishStateChange};
use crate::living::damage::DamageSource;
use crate::living::effects::MobEffectInstance;
use crate::world::BlockWorld;

/// `ClientboundGameEventPacket.PUFFER_FISH_STING`.
pub const STING_GAME_EVENT: u8 = 9;

/// `registerGoals` of the pufferfish.
pub fn register_goals(ai: &mut MobAi) {
    super::fish::register_goals(ai, false);
    ai.goals.add(1, GoalKind::Fish(FishGoal::Puff(PuffGoal)));
}

/// `getScale(state)`: 0.5, 0.7, else 1.
pub const fn scale(state: i32) -> f32 {
    match state {
        0 => 0.5,
        1 => 0.7,
        _ => 1.0,
    }
}

/// `Pufferfish.PufferfishPuffGoal` (no flags).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PuffGoal;

impl PuffGoal {
    /// `canUse` (also `canContinueToUse`): a scary living entity within 2 blocks.
    pub fn can_use(cx: &mut AiCx<'_, '_>) -> bool {
        let id = cx.mob.id;
        let area = grow(&cx.mob.base().bounding_box(), 2.0);
        !cx.mob
            .living_in(&area, &mut |facts| is_scary(facts, id))
            .is_empty()
    }

    /// `start`: inflating.
    pub fn start(cx: &mut AiCx<'_, '_>) {
        if let Species::Pufferfish(puffer) = &mut cx.mob.mob_mut().species {
            puffer.inflate_counter = 1;
            puffer.deflate_timer = 0;
        }
    }

    /// `stop`: no longer inflating.
    pub fn stop(cx: &mut AiCx<'_, '_>) {
        if let Species::Pufferfish(puffer) = &mut cx.mob.mob_mut().species {
            puffer.inflate_counter = 0;
        }
    }
}

/// The `TARGETING_CONDITIONS` of the pufferfish `fish` (non-combat, no line of sight, no
/// invisibility test) with its `SCARY_MOB` selector.
fn is_scary(facts: &LivingFacts, fish: i32) -> bool {
    facts.entity != EntityRef::Stored(fish)
        && facts.alive
        && !facts.spectator
        && !(facts.is_player && facts.creative)
        && !super::super::tick::type_tagged(facts.type_id, "minecraft:not_scary_for_pufferfish")
}

fn grow(aabb: &Aabb, by: f64) -> Aabb {
    [
        aabb[0] - by,
        aabb[1] - by,
        aabb[2] - by,
        aabb[3] + by,
        aabb[4] + by,
        aabb[5] + by,
    ]
}

/// `Pufferfish.tick`'s own part, before the mob tick (see the module documentation).
pub fn pre_tick(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() || cx.mob().mob.no_ai {
        return;
    }
    let Species::Pufferfish(puffer) = cx.mob().species else {
        return;
    };
    if puffer.inflate_counter > 0 {
        let next = match puffer.puff_state {
            0 => Some(1),
            1 if puffer.inflate_counter > 40 => Some(2),
            _ => None,
        };
        let changed = next.is_none_or(|state| change_state(cx, state, true));
        if changed && let Species::Pufferfish(puffer) = &mut cx.mob_mut().species {
            puffer.inflate_counter += 1;
        }
    } else if puffer.puff_state != 0 {
        let next = match puffer.puff_state {
            2 if puffer.deflate_timer > 60 => Some(1),
            1 if puffer.deflate_timer > 100 => Some(0),
            _ => None,
        };
        let changed = next.is_none_or(|state| change_state(cx, state, false));
        if changed && let Species::Pufferfish(puffer) = &mut cx.mob_mut().species {
            puffer.deflate_timer += 1;
        }
    }
}

/// One puff change to `state` through Paper's hook: whether it happened.
fn change_state(cx: &mut MobCtx<'_>, state: i32, inflate: bool) -> bool {
    let event = PufferFishStateChange {
        entity: cx.id,
        new_state: state,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.puffer_fish_state_change(scope, &event)),
        Decision::Cancel
    ) {
        return false;
    }
    make_sound(
        cx,
        if inflate {
            "minecraft:entity.puffer_fish.blow_up"
        } else {
            "minecraft:entity.puffer_fish.blow_out"
        },
    );
    set_puff_state(cx, state);
    true
}

/// `setPuffState`: the state, its synched value and the box (`refreshDimensions`).
pub fn set_puff_state(cx: &mut MobCtx<'_>, state: i32) {
    if let Species::Pufferfish(puffer) = &mut cx.mob_mut().species {
        puffer.puff_state = state;
    }
    let type_id = cx.type_id();
    let (width, height, _) = super::super::scaled_dimensions(
        type_id,
        &cx.mob().species,
        false,
        super::super::scale_of(cx.mob()),
    );
    let base = cx.base_mut();
    base.width = width;
    base.height = height;
    if let Some(slot) = crate::entity::data::index(type_id, "PUFF_STATE") {
        base.data
            .set(slot, crate::entity::data::DataValue::Int(state));
    }
}

/// The puff state of the pufferfish in `cx` (0 for another mob).
fn puff_state(mob: &Mob) -> i32 {
    match &mob.species {
        Species::Pufferfish(puffer) => puffer.puff_state,
        _ => 0,
    }
}

/// `Pufferfish.aiStep`'s tail: the stings of a puffed fish (see the module documentation).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() || puff_state(cx.mob()) <= 0 {
        return;
    }
    let id = cx.id;
    let area = grow(&cx.base().bounding_box(), 0.3);
    let victims: Vec<i32> = cx
        .living_in(&area, &mut |facts| !facts.is_player && is_scary(facts, id))
        .into_iter()
        .filter_map(|facts| match facts.entity {
            EntityRef::Stored(victim) => Some(victim),
            EntityRef::Player(_) => None,
        })
        .collect();
    for victim in victims {
        let alive = cx
            .living(EntityRef::Stored(victim))
            .is_some_and(|facts| facts.alive);
        if !alive || !cx.is_alive() {
            continue;
        }
        let state = puff_state(cx.mob());
        let hurt = cx
            .hurt(
                EntityRef::Stored(victim),
                &sting_source(id),
                sting_damage(state),
            )
            .hurt;
        if !hurt {
            continue;
        }
        if let Some(effect) = poison(state) {
            super::super::living::with_living(&mut *cx.world, victim, |living, ctx| {
                crate::living::effects::add_effect(living, ctx, effect);
            });
        }
        if cx.entity().is_some()
            && let Some(sound) = sound_id("minecraft:entity.puffer_fish.sting")
        {
            cx.sound(sound, 1.0, 1.0);
        }
    }
}

/// `mobAttack(fish)`.
fn sting_source(fish: i32) -> DamageSource {
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(EntityRef::Stored(fish));
    source.causing = Some(EntityRef::Stored(fish));
    source
}

/// `1 + puffState`.
#[allow(clippy::cast_precision_loss, reason = "a small state")]
fn sting_damage(state: i32) -> f32 {
    (1 + state) as f32
}

/// Poison for `60 × puffState` ticks, amplifier 0.
fn poison(state: i32) -> Option<MobEffectInstance> {
    let id = plank_data::effects::mob_effect_id("minecraft:poison")?;
    Some(MobEffectInstance::new(u32::from(id), 60 * state, 0))
}

/// `Pufferfish.playerTouch` of the stored pufferfish `id` by the player `player` (the player's
/// touch, in the player's tick): a puffed fish hurts and poisons a player it may hurt, with
/// game event 9 to that player unless it is silent. Returns whether it hurt.
pub fn player_touch(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    player: i32,
) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let silent = entity.base.silent;
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let state = puff_state(mob);
    if state <= 0 {
        return false;
    }
    let hit = crate::entity::players::PlayerHit {
        source: sting_source(id),
        amount: sting_damage(state),
        knockback: crate::entity::players::HitKnockback::FromSource,
    };
    if !players.hurt(world, player, &hit).hurt {
        return false;
    }
    if !silent {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::GameEventTo {
                player,
                event: STING_GAME_EVENT,
                value: 0.0,
            });
    }
    if let Some(effect) = poison(state) {
        players.apply(
            world,
            player,
            PlayerChange::AddEffect {
                effect,
                source: Some(EntityRef::Stored(id)),
            },
        );
    }
    true
}

/// The pufferfish's sounds (no ambient sound).
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: None,
        hurt: sound_id("minecraft:entity.puffer_fish.hurt"),
        death: sound_id("minecraft:entity.puffer_fish.death"),
        step: None,
    }
}

#[cfg(test)]
mod tests;
