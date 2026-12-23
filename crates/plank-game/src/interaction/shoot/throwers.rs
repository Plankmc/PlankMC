//! The instant throwers and fireworks used by a player (M10b design B35, B30; X1 S2, S12).
//!
//! A throw (Paper's order, X1 S12): the projectile made at `(x, eye − 0.1f, z)` (the wind
//! charge at the eye), shot from the player's rotation (`shootFromRotation`: power 1.5 for
//! snowballs, eggs, pearls and wind charges, 0.7 for experience bottles and 0.5 for potions,
//! those two with the −20° y offset; uncertainty 1; the known movement added) and spawned,
//! **then** the throw sound at the player's feet (volume 0.5, pitch `0.4 / (r × 0.4 + 0.8)`
//! from the level random; eggs and splash potions PLAYERS, the others NEUTRAL), then one item
//! consumed unless the player has infinite materials. The result is `SUCCESS`. The
//! `use_cooldown` (pearl 20, wind charge 10) follows in the application.

use plank_items::ItemStack;

use super::{Archer, EYE_OFFSET, fresh_projectile, kind_mut, sound_at};
use crate::entity::events::EntityEvent;
use crate::entity::projectile::ProjectileKind;
use crate::entity::projectile::firework;
use crate::entity::projectile::shoot::{shoot_from_rotation, spawn_projectile};
use crate::interaction::place_context::{Hit, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// One instant thrower's facts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Thrower {
    /// The entity type it throws.
    pub entity: &'static str,
    /// The throw sound.
    pub sound: &'static str,
    /// The throw sound's category.
    pub source: SoundSource,
    /// The shot's power.
    pub power: f32,
    /// The shot's pitch offset (`shootFromRotation`'s `z` argument).
    pub y_offset: f32,
    /// Spawned at the eye (the wind charge) instead of 0.1 below.
    pub at_eye: bool,
}

impl Thrower {
    /// The thrower of an item, `None` for every other item.
    pub(super) fn of(item: &str) -> Option<Self> {
        let thrower = |entity, sound, source, power, y_offset| Self {
            entity,
            sound,
            source,
            power,
            y_offset,
            at_eye: false,
        };
        Some(match item {
            "minecraft:snowball" => thrower(
                "minecraft:snowball",
                "minecraft:entity.snowball.throw",
                SoundSource::Neutral,
                1.5,
                0.0,
            ),
            "minecraft:ice_ball" => thrower(
                "minecraft:ice_ball",
                "minecraft:entity.ice_ball.throw",
                SoundSource::Players,
                1.5,
                0.0,
            ),
            "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => thrower(
                "minecraft:egg",
                "minecraft:entity.egg.throw",
                SoundSource::Players,
                1.5,
                0.0,
            ),
            "minecraft:ender_pearl" => thrower(
                "minecraft:ender_pearl",
                "minecraft:entity.ender_pearl.throw",
                SoundSource::Neutral,
                1.5,
                0.0,
            ),
            "minecraft:experience_bottle" => thrower(
                "minecraft:experience_bottle",
                "minecraft:entity.experience_bottle.throw",
                SoundSource::Neutral,
                0.7,
                -20.0,
            ),
            "minecraft:splash_potion" => thrower(
                "minecraft:splash_potion",
                "minecraft:entity.splash_potion.throw",
                SoundSource::Players,
                0.5,
                -20.0,
            ),
            "minecraft:lingering_potion" => thrower(
                "minecraft:lingering_potion",
                "minecraft:entity.lingering_potion.throw",
                SoundSource::Neutral,
                0.5,
                -20.0,
            ),
            "minecraft:wind_charge" => Self {
                at_eye: true,
                ..thrower(
                    "minecraft:wind_charge",
                    "minecraft:entity.wind_charge.throw",
                    SoundSource::Neutral,
                    1.5,
                    0.0,
                )
            },
            _ => return None,
        })
    }
}

/// Whether `item` is an instant thrower (its class overrides `Item.use`).
pub(super) fn is_thrower(item: &str) -> bool {
    Thrower::of(item).is_some()
}

/// An instant thrower's `use` (see the module documentation); `None` for other items.
pub(super) fn throw(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
) -> Option<UseOutcome> {
    let thrower = Thrower::of(stack.item().name())?;
    let offset = if thrower.at_eye { 0.0 } else { EYE_OFFSET };
    let mut entity = fresh_projectile(
        world,
        thrower.entity,
        archer.spawn_point(offset),
        archer.uuid,
    )?;
    match kind_mut(&mut entity)? {
        ProjectileKind::Snowball(thrown)
        | ProjectileKind::IceBall(thrown)
        | ProjectileKind::Egg(thrown)
        | ProjectileKind::EnderPearl(thrown)
        | ProjectileKind::ExperienceBottle(thrown)
        | ProjectileKind::SplashPotion(thrown)
        | ProjectileKind::LingeringPotion(thrown) => thrown.stack = stack.copy_with_count(1),
        // `AbstractWindCharge`'s constructors: no acceleration (X1 S1).
        ProjectileKind::WindCharge(charge) => {
            charge.acceleration_power = 0.0;
        }
        _ => {}
    }
    shoot_from_rotation(
        &mut entity.base,
        &mut world.context().entity_random,
        &archer.shooter(),
        archer.pitch,
        archer.yaw,
        thrower.y_offset,
        thrower.power,
        1.0,
    );
    spawn_projectile(world, entity, None, Some(&*stack));
    let pitch = 0.4 / (context.random.next_float() * 0.4 + 0.8);
    sound_at(
        world,
        thrower.sound,
        thrower.source,
        archer.feet,
        0.5,
        pitch,
    );
    // The throwers' `use` awards the item's use.
    if !archer.mob {
        world.context().award.award(
            archer.entity_id,
            crate::stat::StatKind::Used,
            stack.item().name(),
            1,
        );
    }
    if !archer.infinite {
        stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `FireworkRocketItem.use` (B30): while the player glides, a rocket made from the stack at
/// the player's feet, attached to the player (Paper's `SpawningEntity` the player), spawned,
/// the stack consumed unless the player has infinite materials; `SUCCESS`. `None` (`PASS`)
/// when the player does not glide.
pub(super) fn firework_while_gliding(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    fall_flying: bool,
    stack: &mut ItemStack,
) -> Option<UseOutcome> {
    if !fall_flying || stack.is_empty() {
        return None;
    }
    let mut entity = firework::new_rocket(world, archer.feet, stack, Some(archer.uuid), false);
    if let Some(ProjectileKind::FireworkRocket(rocket)) = kind_mut(&mut entity) {
        rocket.attached_to = Some(archer.entity_id);
        rocket.spawning_entity = Some(archer.uuid);
    }
    spawn_projectile(world, entity, None, Some(&*stack));
    // Paper's order: the rocket, the statistic, then the leads the glider holds are cut.
    let cut = !archer.mob
        && crate::entity::mob::leash::drop_player_leash_connections(
            world,
            archer.entity_id,
            archer.uuid,
            archer.feet,
        );
    if cut && let Some(sound) = crate::blocks::sign::sound_id("minecraft:item.lead.break") {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source: SoundSource::Neutral,
                entity: archer.entity_id,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    // `FireworkRocketItem.use` awards the item's use.
    if !archer.mob {
        world.context().award.award(
            archer.entity_id,
            crate::stat::StatKind::Used,
            stack.item().name(),
            1,
        );
    }
    if !archer.infinite {
        stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `FireworkRocketItem.useOn` (B30) through [`firework::use_on_block`]; `SUCCESS`. `None`
/// for other items.
pub(super) fn firework_on_block(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    if stack.item().name() != "minecraft:firework_rocket" {
        return None;
    }
    firework::use_on_block(
        world,
        placer.uuid,
        hit.location,
        hit.face,
        stack,
        placer.infinite_materials(),
    )?;
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}
