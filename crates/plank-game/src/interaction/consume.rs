//! Eating and consumables (M10 design D30, DM §1.5): `consumable` + `food` components,
//! `can_eat`, the use duration, the particles and consume sound cadence, completion (the
//! consume sound, every consumable listener, `on_consume_effects`, shrink and
//! `use_remainder`). Honey bottles, milk, suspicious stew and potions are consumables too.
//!
//! The sounds and their audiences follow S15:
//! - during the use, from the first tick past `consume_ticks × 0.21875` and then whenever the
//!   remaining time is a multiple of 4, the consumable's sound with the player source, volume
//!   0.5 or 1.0 at random, to the others only (the eater never hears them); one more in the
//!   completion (`emitParticlesAndSounds`);
//! - at completion, the listeners in order (potion contents, suspicious stew effects, food):
//!   food plays the consumable's sound at volume 1 to everyone (26.3: neutral through the
//!   level; 26.4: through the user, silent mobs skipped), eats (Paper's hook: `set_health`
//!   at once, [`crate::living::LivingEvent::HealthSync`]) and burps (player source, volume
//!   0.5, to everyone); then `on_consume_effects`; the tick's own
//!   `set_health` follows, so a golden apple's effects land between the two;
//! - the stack shrinks by one (not for creative players), and `use_remainder` replaces an
//!   emptied stack or is handed to the inventory ([`AfterUse::Give`]); chorus fruit's teleport
//!   and the packet of the item's cooldown are the application's, in the same tick
//!   ([`AfterUse::Teleport`], [`AfterUse::Cooldown`]).
//!
//! The eating particles are client-side (no packet, S15) and draw nothing here.

use std::sync::Arc;

use plank_data::shapes::Aabb;
use plank_items::components::consume::{
    Consumable, ConsumeEffect, FoodProperties, ItemUseAnimation,
};
use plank_items::components::potion::{EffectDetails, PotionContents, StewEffect};
use plank_items::components::records::SoundHolder;
use plank_items::registry::{Holder, HolderSet};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::inventory::cooldowns;
use crate::inventory::use_state::AfterUse;
use crate::living::effects::{self, MobEffectInstance, behaviour};
use crate::living::food;
use crate::living::{LivingCtx, LivingEvent, LivingState};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// The share of the use time without sounds (`Consumable.shouldEmitParticlesAndSounds`).
const QUIET_SHARE: f32 = 0.21875;
/// `entity.player.burp`.
const BURP: &str = "minecraft:entity.player.burp";
/// `item.chorus_fruit.teleport`.
pub const CHORUS_TELEPORT_SOUND: &str = "minecraft:item.chorus_fruit.teleport";
/// `OminousBottleAmplifier.EFFECT_DURATION`: the bad omen a drink of an ominous bottle gives.
pub const OMINOUS_BOTTLE_DURATION: i32 = 120_000;
/// `teleport_randomly`'s attempts.
const TELEPORT_TRIES: usize = 16;

/// The `consumable` component of `stack`.
pub fn consumable(stack: &ItemStack) -> Option<&Arc<Consumable>> {
    match stack.get(ComponentType::CONSUMABLE) {
        Some(ComponentValue::Consumable(consumable)) => Some(consumable),
        _ => None,
    }
}

/// The `food` component of `stack`.
pub fn food(stack: &ItemStack) -> Option<&Arc<FoodProperties>> {
    match stack.get(ComponentType::FOOD) {
        Some(ComponentValue::Food(food)) => Some(food),
        _ => None,
    }
}

/// `Consumable.consumeTicks`: `consume_seconds × 20`, truncated.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla truncates the seconds to ticks"
)]
fn consume_ticks(consumable: &Consumable) -> i32 {
    (consumable.consume_seconds * 20.0) as i32
}

/// The use duration of `stack` in ticks (`consume_seconds × 20`), `None` when it is not a
/// consumable.
pub fn use_duration(stack: &ItemStack) -> Option<i32> {
    consumable(stack).map(|c| consume_ticks(c))
}

/// `FoodProperties`' `canEat` gate for `state` (food below 20, `can_always_eat`,
/// creative-invulnerable players).
pub fn can_consume(state: &LivingState, stack: &ItemStack, invulnerable: bool) -> bool {
    food(stack).is_none_or(|food| can_eat(state, food.can_always_eat, invulnerable))
}

/// `Player.canEat(canAlwaysEat)`.
pub fn can_eat(state: &LivingState, can_always_eat: bool, invulnerable: bool) -> bool {
    invulnerable || can_always_eat || state.food.needs_food()
}

/// How a `use_item` on a consumable starts (`Consumable.startConsuming`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumeStart {
    /// The stack is no consumable (the use goes on to the other item rules).
    NotConsumable,
    /// The player cannot eat it now (`FAIL`, nothing sent).
    Refused,
    /// The use starts for this many ticks (`CONSUME`).
    Started(i32),
    /// A consumable without use time is consumed at once.
    Instant,
}

/// `Consumable.startConsuming` for `stack` in `hand`: the use starts when the player can
/// consume it.
pub fn start_consuming(
    state: &mut LivingState,
    hand: crate::interaction::place_context::Hand,
    stack: &ItemStack,
    invulnerable: bool,
) -> ConsumeStart {
    let Some(consumable) = consumable(stack) else {
        return ConsumeStart::NotConsumable;
    };
    if !can_consume(state, stack, invulnerable) {
        return ConsumeStart::Refused;
    }
    let ticks = consume_ticks(consumable);
    if ticks > 0 {
        state.use_state.start(hand, stack.clone(), ticks);
        ConsumeStart::Started(ticks)
    } else {
        ConsumeStart::Instant
    }
}

/// `Consumable.shouldEmitParticlesAndSounds(remaining)`.
fn should_emit(consumable: &Consumable, remaining: i32) -> bool {
    let ticks = consume_ticks(consumable);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "vanilla's float share of an int, truncated"
    )]
    let quiet = (ticks as f32 * QUIET_SHARE) as i32;
    ticks - remaining > quiet && remaining % 4 == 0
}

/// `Consumable.emitParticlesAndSounds` during use (every 4 ticks after the first 7).
pub fn on_use_tick(state: &mut LivingState, ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    let Some(consumable) = consumable(stack).cloned() else {
        return;
    };
    if should_emit(&consumable, state.use_state.remaining) {
        emit_sound(ctx, &consumable, stack);
    }
}

/// The sound of `emitParticlesAndSounds` (`entity.playSound`): player source, to the others
/// only. The wandering trader's drink sounds override the consumable's in both versions.
/// 26.3 draws the eat volume, eat pitch and drink pitch before choosing; 26.4 draws only
/// the chosen branch, and nothing when the resolved sound is absent.
fn emit_sound(ctx: &mut dyn LivingCtx, consumable: &Consumable, stack: &ItemStack) {
    let override_id = (ctx.entity_type() == "minecraft:wandering_trader").then(|| {
        named_sound(if stack.item().name() == "minecraft:milk_bucket" {
            "minecraft:entity.wandering_trader.drink_milk"
        } else {
            "minecraft:entity.wandering_trader.drink_potion"
        })
    });
    let holder = consumable.sound.as_ref().map(held_sound);
    let drink = consumable.animation == ItemUseAnimation::Drink;
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    let (volume, pitch, sound) = if in_26_4 {
        let Some(sound) = override_id
            .flatten()
            .map(HeldSound::Registry)
            .or_else(|| holder.clone())
        else {
            return;
        };
        let random = &mut ctx.world().context().entity_random;
        if drink {
            (0.5, random.next_float() * 0.1 + 0.9, sound)
        } else {
            // `nextBoolean() ? 0.5 : 1.0`.
            let volume = if random.next_boolean() { 0.5 } else { 1.0 };
            let pitch = triangle(random, 1.0, 0.2);
            (volume, pitch, sound)
        }
    } else {
        let random = &mut ctx.world().context().entity_random;
        let eat_volume = if random.next_boolean() { 0.5 } else { 1.0 };
        let eat_pitch = triangle(random, 1.0, 0.2);
        let drink_pitch = random.next_float() * 0.1 + 0.9;
        let Some(sound) = override_id
            .flatten()
            .map(HeldSound::Registry)
            .or_else(|| holder.clone())
        else {
            return;
        };
        if drink {
            (0.5, drink_pitch, sound)
        } else {
            (eat_volume, eat_pitch, sound)
        }
    };
    match sound {
        HeldSound::Registry(sound) => ctx.events().push(LivingEvent::Sound {
            sound,
            volume,
            pitch,
            exclude_self: true,
        }),
        HeldSound::Direct(sound) => {
            let pos = ctx.position();
            let source = ctx.sound_source();
            ctx.events().push(LivingEvent::DirectSound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except_self: true,
                level_played: false,
            });
        }
    }
}

/// A held sound resolved for playback: a registry id or an inline event.
#[derive(Debug, Clone, PartialEq)]
enum HeldSound {
    /// A `minecraft:sound_event` registry id.
    Registry(u32),
    /// An inline event with its optional fixed range.
    Direct(crate::world::events::DirectSound),
}

/// Resolves a component's sound holder: a reference by its id, a direct event by its own
/// data (never by looking its name up in the registry).
fn held_sound(holder: &SoundHolder) -> HeldSound {
    match holder {
        Holder::Reference(sound) => HeldSound::Registry(sound.id()),
        Holder::Direct(direct) => HeldSound::Direct(crate::world::events::DirectSound {
            location: direct.sound_id.clone(),
            fixed_range: direct.range,
        }),
    }
}

/// `Consumable.onConsume`: the effects, then the shrunk stack and its remainder (bowls,
/// bottles): what stays in the hand.
pub fn finish_consuming(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: ItemStack,
) -> ItemStack {
    let Some(consumable) = consumable(&stack).cloned() else {
        return stack;
    };
    let before = stack.clone();
    emit_sound(ctx, &consumable, &before);
    // The listeners in the component order: potion contents, stew effects, food.
    if let Some(ComponentValue::PotionContents(contents)) =
        before.get(ComponentType::POTION_CONTENTS)
    {
        drink_potion(state, ctx, contents);
    }
    if let Some(ComponentValue::StewEffects(stew)) =
        before.get(ComponentType::SUSPICIOUS_STEW_EFFECTS)
    {
        eat_stew(state, ctx, stew);
    }
    if let Some(food) = food(&before).cloned() {
        eat_food(state, ctx, &consumable, &food);
    }
    // `OminousBottleAmplifier.onConsume` (a consumable listener): bad omen of the component's
    // amplifier, 120000 ticks, no particles but an icon.
    if let Some(ComponentValue::Int(amplifier)) =
        before.get(ComponentType::OMINOUS_BOTTLE_AMPLIFIER)
    {
        let mut instance = MobEffectInstance::with_flags(
            behaviour::effect_id(behaviour::names_of::BAD_OMEN),
            OMINOUS_BOTTLE_DURATION,
            *amplifier,
            false,
            false,
        );
        instance.show_icon = true;
        effects::add_effect(state, ctx, instance);
    }
    for effect in &consumable.on_consume_effects {
        apply_consume_effect(state, ctx, effect);
    }
    // `user.gameEvent(animation == DRINK ? DRINK : EAT)`.
    let reference = if ctx.is_player() {
        EntityRef::Player(ctx.entity_id())
    } else {
        EntityRef::Stored(ctx.entity_id())
    };
    let event = if consumable.animation == ItemUseAnimation::Drink {
        GameEvent::DRINK
    } else {
        GameEvent::EAT
    };
    crate::world::game_event::post_entity_game_event(
        ctx.world(),
        event,
        reference,
        GameEventContext::of(reference),
    );
    let infinite = ctx.abilities().instabuild;
    // `CriteriaTriggers.CONSUME_ITEM.trigger(player, stack)`.
    if ctx.is_player() {
        let player = ctx.entity_id();
        ctx.world().context().award.consume_item(player, &before);
    }
    let mut result = stack;
    if !infinite {
        result.shrink(1);
    }
    // `applyAfterUseComponentSideEffects`: the remainder, then the cooldown.
    if let Some(ComponentValue::UseRemainder(template)) = before.get(ComponentType::USE_REMAINDER)
        && !infinite
        && result.count() < before.count()
    {
        let remainder = template.create();
        if result.is_empty() {
            result = remainder;
        } else {
            state.use_state.after_use.push(AfterUse::Give(remainder));
        }
    }
    if let Some((group, ticks)) = cooldowns::use_cooldown(&before) {
        state.cooldowns.add(&group, ticks);
        state
            .use_state
            .after_use
            .push(AfterUse::Cooldown { group, ticks });
    }
    result
}

/// `FoodProperties.onConsume`: the consume sound (volume 1), the eat (Paper's immediate
/// `set_health`), the burp. 26.3 plays both sounds through the level (neutral and players,
/// even for a silent user, heard by everyone); 26.4 plays them through the user (its own
/// source, nothing when silent, and the user is the excepted entity the client of which plays
/// them locally), pitches drawn either way.
fn eat_food(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    consumable: &Consumable,
    food: &FoodProperties,
) {
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    if let Some(holder) = consumable.sound.as_ref() {
        let pitch = triangle(&mut ctx.world().context().entity_random, 1.0, 0.4);
        let pos = ctx.position();
        let source = ctx.sound_source();
        // `Player.playSound` does not read the flag; a mob's does.
        let silent = ctx.is_silent() && !ctx.is_player();
        match held_sound(holder) {
            HeldSound::Registry(sound) => {
                if in_26_4 {
                    if !silent {
                        ctx.events().push(LivingEvent::SourcedSound {
                            sound,
                            source,
                            volume: 1.0,
                            pitch,
                            // `Player.playSound`: the eater is the excepted entity.
                            exclude_self: true,
                        });
                    }
                } else {
                    ctx.events().push(LivingEvent::LevelSound {
                        sound,
                        source: SoundSource::Neutral,
                        pos,
                        volume: 1.0,
                        pitch,
                    });
                }
            }
            HeldSound::Direct(sound) => {
                if in_26_4 {
                    if !silent {
                        ctx.events().push(LivingEvent::DirectSound {
                            sound,
                            source,
                            pos,
                            volume: 1.0,
                            pitch,
                            except_self: true,
                            level_played: false,
                        });
                    }
                } else {
                    ctx.events().push(LivingEvent::DirectSound {
                        sound,
                        source: SoundSource::Neutral,
                        pos,
                        volume: 1.0,
                        pitch,
                        except_self: false,
                        level_played: true,
                    });
                }
            }
        }
    }
    if !ctx.is_player() {
        return;
    }
    state.food.add(food.nutrition, food.saturation);
    food::flush_syncs(state, ctx);
    let pitch = ctx.world().context().entity_random.next_float() * 0.1 + 0.9;
    if let Some(sound) = named_sound(BURP) {
        if in_26_4 {
            ctx.events().push(LivingEvent::Sound {
                sound,
                volume: 0.5,
                pitch,
                // `Player.playSound`: the eater is the excepted entity.
                exclude_self: true,
            });
        } else {
            let pos = ctx.position();
            ctx.events().push(LivingEvent::LevelSound {
                sound,
                source: SoundSource::Players,
                pos,
                volume: 0.5,
                pitch,
            });
        }
    }
}

/// `PotionContents.onConsume`: the potion's effects then the custom ones; instant effects
/// apply at once.
fn drink_potion(state: &mut LivingState, ctx: &mut dyn LivingCtx, contents: &PotionContents) {
    let mut instances = Vec::new();
    if let Some(potion) = contents
        .potion
        .and_then(|p| u16::try_from(p.id()).ok())
        .and_then(plank_data::effects::potion)
    {
        for effect in potion.effects {
            instances.push(MobEffectInstance {
                ambient: effect.ambient,
                visible: effect.visible,
                show_icon: effect.show_icon,
                ..MobEffectInstance::new(
                    u32::from(effect.effect),
                    effect.duration,
                    i32::from(effect.amplifier),
                )
            });
        }
    }
    for custom in &contents.custom_effects {
        instances.push(instance_of(custom.effect.id(), &custom.details));
    }
    // `PotionContents.applyToLivingEntity` passes the drinking player as source and
    // owner (a mob drinker has neither): an instant harm is theirs, pvp and team
    // gates, killer and death message included.
    let me = ctx.is_player().then(|| EntityRef::Player(ctx.entity_id()));
    let harm = me.map(|me| crate::entity::potion_targets::indirect_magic(me, Some(me)));
    for instance in instances {
        if behaviour::is_instantaneous(instance.effect) {
            behaviour::apply_instant_from(
                state,
                ctx,
                instance.effect,
                instance.amplifier,
                1.0,
                harm.as_ref(),
            );
        } else {
            effects::add_effect(state, ctx, instance);
        }
    }
}

/// `SuspiciousStewEffects.onConsume`: each effect for its duration.
fn eat_stew(state: &mut LivingState, ctx: &mut dyn LivingCtx, stew: &[StewEffect]) {
    for effect in stew {
        effects::add_effect(
            state,
            ctx,
            MobEffectInstance::new(effect.effect.id(), effect.duration, 0),
        );
    }
}

/// `ConsumeEffect.apply` (`on_consume_effects`).
fn apply_consume_effect(state: &mut LivingState, ctx: &mut dyn LivingCtx, effect: &ConsumeEffect) {
    match effect {
        ConsumeEffect::ApplyEffects {
            effects: list,
            probability,
        } => {
            if ctx.world().context().entity_random.next_float() >= *probability {
                return;
            }
            for effect in list {
                effects::add_effect(state, ctx, instance_of(effect.effect.id(), &effect.details));
            }
        }
        ConsumeEffect::RemoveEffects(set) => {
            let ids: Vec<u32> = match set {
                HolderSet::Direct(entries) => entries.iter().map(|e| e.id()).collect(),
                HolderSet::Tag(tag) => {
                    plank_data::tags::registry_tag("minecraft:mob_effect", tag.as_str())
                        .map_or_default(|t| t.ids.to_vec())
                }
            };
            for id in ids {
                effects::remove_effect(state, ctx, id);
            }
        }
        ConsumeEffect::ClearAllEffects => {
            effects::remove_all_effects(state, ctx);
        }
        ConsumeEffect::TeleportRandomly {
            diameter,
            directional_particles,
        } => {
            // 26.4 skips the teleport sound for a silent user; 26.3 plays it always.
            let silent = plank_data::game_data::current() == plank_data::GameVersion::V26_4
                && ctx.is_silent();
            state.use_state.after_use.push(AfterUse::Teleport {
                diameter: *diameter,
                directional_particles: *directional_particles,
                silent,
            });
        }
        ConsumeEffect::PlaySound(sound) => {
            // `level.playSound(null, entity.blockPosition(), sound, entity.getSoundSource())`:
            // at the centre of the entity's block, not at the entity.
            let block = crate::block_entity::spawner::containing(ctx.position());
            let pos = [
                f64::from(block.x) + 0.5,
                f64::from(block.y) + 0.5,
                f64::from(block.z) + 0.5,
            ];
            let event = match held_sound(sound) {
                HeldSound::Registry(sound) => crate::world::events::WorldEvent::Sound {
                    sound,
                    source: crate::world::events::SoundSource::Players,
                    pos,
                    volume: 1.0,
                    pitch: 1.0,
                    except: None,
                },
                HeldSound::Direct(sound) => crate::world::events::WorldEvent::DirectSound {
                    sound,
                    source: crate::world::events::SoundSource::Players,
                    pos,
                    volume: 1.0,
                    pitch: 1.0,
                    except: None,
                },
            };
            ctx.world().context().events.push(event);
        }
    }
}

/// An item component's effect as a living instance.
fn instance_of(effect: u32, details: &EffectDetails) -> MobEffectInstance {
    MobEffectInstance {
        effect,
        duration: details.duration,
        amplifier: details.amplifier,
        ambient: details.ambient,
        visible: details.show_particles,
        show_icon: details.show_icon,
        // The copy constructor keeps only the details: no hidden chain.
        hidden: None,
    }
}

/// `RandomSource.triangle(float, float)`.
fn triangle(random: &mut crate::util::java_random::JavaRandom, mode: f32, deviation: f32) -> f32 {
    mode + deviation * (random.next_float() - random.next_float())
}

/// The `minecraft:sound_event` id of `name`.
pub fn named_sound(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

/// `TeleportRandomlyConsumeEffect.apply`'s search for an entity of `width` × `height` with its
/// feet at `feet` (`first` for the first try: where it sat before it got off): up to 16 tries at `(±diameter/2, ±diameter/2 clamped to the level,
/// ±diameter/2)`, each dropped onto the first block below that blocks motion
/// (`randomTeleport`) and kept when the box is free of collisions and liquids. Draws from the
/// entity random.
pub fn teleport_randomly(
    world: &mut dyn BlockWorld,
    first: Vec3,
    feet: Vec3,
    width: f64,
    height: f64,
    diameter: f32,
) -> Option<Vec3> {
    let diameter = f64::from(diameter);
    let min_y = f64::from(world.min_y());
    let max_y = f64::from(world.min_y() + world.height() - 1);
    for attempt in 0..TELEPORT_TRIES {
        let feet = if attempt == 0 { first } else { feet };
        let random = &mut world.context().entity_random;
        let x = feet.x + (random.next_double() - 0.5) * diameter;
        let y = (feet.y + (random.next_double() - 0.5) * diameter).clamp(min_y, max_y);
        let z = feet.z + (random.next_double() - 0.5) * diameter;
        if let Some(target) = random_teleport(world.as_dyn(), x, y, z, width, height) {
            return Some(target);
        }
    }
    None
}

/// `Entity.randomTeleport(x, y, z)`: down to the first block below that blocks motion, then
/// the box must be free.
fn random_teleport(
    world: &dyn BlockWorld,
    x: f64,
    y: f64,
    z: f64,
    width: f64,
    height: f64,
) -> Option<Vec3> {
    let mut pos = crate::living::tick::block_containing(Vec3::new(x, y, z));
    if !world.is_loaded(pos) {
        return None;
    }
    let mut new_y = y;
    let mut found = false;
    while !found && pos.y > world.min_y() {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        if blocks_motion(world.state(below)) {
            found = true;
        } else {
            new_y -= 1.0;
            pos = below;
        }
    }
    if !found {
        return None;
    }
    let half = width / 2.0;
    let aabb: Aabb = [
        x - half,
        new_y,
        z - half,
        x + half,
        new_y + height,
        z + half,
    ];
    (no_collision(world, &aabb, &CollisionContext::empty()) && !contains_any_liquid(world, &aabb))
        .then(|| Vec3::new(x, new_y, z))
}

/// `BlockState.blocksMotion`: legacy solid, except cobwebs and bamboo saplings.
fn blocks_motion(state: u16) -> bool {
    let name = crate::blocks::families::state::name(state);
    name != "minecraft:cobweb"
        && name != "minecraft:bamboo_sapling"
        && crate::blocks::families::state::is_solid(state)
}

/// `Level.containsAnyLiquid(box)`: a fluid in any block the box touches.
#[allow(
    clippy::cast_possible_truncation,
    reason = "block coordinates of a small box"
)]
fn contains_any_liquid(world: &dyn BlockWorld, aabb: &Aabb) -> bool {
    let (x0, y0, z0) = (
        aabb[0].floor() as i32,
        aabb[1].floor() as i32,
        aabb[2].floor() as i32,
    );
    let (x1, y1, z1) = (
        aabb[3].ceil() as i32,
        aabb[4].ceil() as i32,
        aabb[5].ceil() as i32,
    );
    for x in x0..x1 {
        for y in y0..y1 {
            for z in z0..z1 {
                let state = world.state(BlockPos::new(x, y, z));
                if !crate::fluids::state::fluid_state(state).is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests;
