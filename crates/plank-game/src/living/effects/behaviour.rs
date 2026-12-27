//! The server behaviour of each effect (M10 design D27): the `base >> amplifier` intervals of
//! poison (25), wither (40) and regeneration (50), instant health and damage, absorption,
//! health boost, saturation, hunger, the attribute modifiers from the data scaled by
//! `amplifier + 1`, and the on-removal and on-hurt hooks (weaving, wind charged, oozing and
//! infested).
//!
//! Effects that only other rules read (resistance, fire resistance, water breathing, conduit
//! power, breath of the nautilus, slow falling, levitation, blindness, night vision, nausea,
//! darkness, dolphin's grace, invisibility, glowing) and the mob-only ones of M11 (bad omen,
//! raid omen, trial omen, hero of the village, oozing, infested) have no tick of their own
//! here: they exist, count down and sync like every other effect. Every living entity of M10 is
//! a player, so saturation and hunger always reach the food data.

use plank_data::physics::SupportType;
use plank_data::shapes::Face;
use plank_types::{BlockPos, Vec3};

use super::MobEffectInstance;
use crate::attribute::definitions::names;
use crate::attribute::map::AttributeMap;
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::EntityRef;
use crate::living::damage::{self, DamageSource};
use crate::living::{LivingCtx, LivingEvent, LivingState};
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::explosion::{self, BlockInteraction, ExplosionParams};
use crate::world::flags::UpdateFlags;

/// `minecraft:mob_effect` names of the effects with server behaviour.
pub mod names_of {
    #![allow(missing_docs)] // named after the vanilla effects
    pub const REGENERATION: &str = "minecraft:regeneration";
    pub const POISON: &str = "minecraft:poison";
    pub const WITHER: &str = "minecraft:wither";
    pub const HUNGER: &str = "minecraft:hunger";
    pub const SATURATION: &str = "minecraft:saturation";
    pub const INSTANT_HEALTH: &str = "minecraft:instant_health";
    pub const INSTANT_DAMAGE: &str = "minecraft:instant_damage";
    pub const ABSORPTION: &str = "minecraft:absorption";
    pub const HEALTH_BOOST: &str = "minecraft:health_boost";
    pub const INVISIBILITY: &str = "minecraft:invisibility";
    pub const GLOWING: &str = "minecraft:glowing";
    pub const BAD_OMEN: &str = "minecraft:bad_omen";
    pub const RAID_OMEN: &str = "minecraft:raid_omen";
    pub const WEAVING: &str = "minecraft:weaving";
    pub const WIND_CHARGED: &str = "minecraft:wind_charged";
    pub const OOZING: &str = "minecraft:oozing";
    pub const INFESTED: &str = "minecraft:infested";
    pub const FREEZING: &str = "minecraft:freezing";
    pub const WEAKNESS: &str = "minecraft:weakness";
    pub const WATER_BREATHING: &str = "minecraft:water_breathing";
    pub const CONDUIT_POWER: &str = "minecraft:conduit_power";
    pub const BREATH_OF_THE_NAUTILUS: &str = "minecraft:breath_of_the_nautilus";
}

/// `MobEffectUtil.hasWaterBreathing`: water breathing, conduit power or breath of the
/// nautilus lets the entity stay underwater without drowning.
pub fn has_water_breathing(effects: &super::Effects) -> bool {
    effects.has(effect_id(names_of::WATER_BREATHING))
        || effects.has(effect_id(names_of::CONDUIT_POWER))
        || effects.has(effect_id(names_of::BREATH_OF_THE_NAUTILUS))
}

/// `MobEffectUtil.shouldEffectsRefillAirsupply`: unless breath of the nautilus is the
/// only one of the three, the effects refill the air while underwater.
pub fn should_refill_air_supply(effects: &super::Effects) -> bool {
    !effects.has(effect_id(names_of::BREATH_OF_THE_NAUTILUS))
        || effects.has(effect_id(names_of::WATER_BREATHING))
        || effects.has(effect_id(names_of::CONDUIT_POWER))
}

/// The `minecraft:mob_effect` registry id of `name`.
///
/// # Panics
///
/// When `name` is not a mob effect of the generated data.
pub fn effect_id(name: &str) -> u32 {
    plank_data::effects::mob_effect_id(name).map_or_else(
        || panic!("{name} is a mob effect of the generated data"),
        u32::from,
    )
}

/// The registry name of `effect` (`""` for an unknown id).
pub fn effect_name(effect: u32) -> &'static str {
    data(effect).map_or("", |data| data.name)
}

/// The probe's data of `effect`.
pub fn data(effect: u32) -> Option<&'static plank_data::effects::MobEffect> {
    u16::try_from(effect)
        .ok()
        .and_then(plank_data::effects::mob_effect)
}

/// `MobEffect.isInstantenous` (instant health, instant damage, saturation).
pub fn is_instantaneous(effect: u32) -> bool {
    data(effect).is_some_and(|data| data.instantaneous)
}

/// Java's `base >> amplifier` (the shift distance masked to 5 bits), then vanilla's rule: a
/// positive interval applies when `duration` is a multiple of it, 0 applies every tick.
fn every(base: i32, duration: i32, amplifier: i32) -> bool {
    let interval = base >> (amplifier & 31);
    interval <= 0 || duration % interval == 0
}

/// `MobEffect.shouldApplyEffectTickThisTick(duration, amplifier)` of `effect` (`duration` is
/// the entity's tick count for an infinite effect).
pub fn should_apply_tick(effect: u32, duration: i32, amplifier: i32) -> bool {
    match effect_name(effect) {
        names_of::REGENERATION => every(50, duration, amplifier),
        names_of::POISON => every(25, duration, amplifier),
        names_of::WITHER => every(40, duration, amplifier),
        names_of::HUNGER | names_of::ABSORPTION | names_of::BAD_OMEN | names_of::FREEZING => true,
        names_of::INSTANT_HEALTH | names_of::INSTANT_DAMAGE | names_of::SATURATION => duration >= 1,
        names_of::RAID_OMEN => duration == 1,
        _ => false,
    }
}

/// What an effect's tick does to its entity (the decision part of `applyEffectTick`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TickAction {
    /// Nothing (an effect without a tick, poison at 1 health, regeneration at full health,
    /// hunger on an invulnerable player, the M11 hooks).
    Nothing,
    /// Hurt through the damage pipeline (`minecraft:magic` or `minecraft:wither`).
    Hurt {
        /// The damage type.
        kind: &'static str,
        /// The amount.
        amount: f32,
    },
    /// `heal(amount)`.
    Heal(f32),
    /// `FoodData.eat(nutrition, saturation modifier)` (saturation).
    Eat {
        /// Food points.
        nutrition: i32,
        /// The saturation modifier.
        saturation: f32,
    },
    /// `causeFoodExhaustion(amount)` (hunger).
    Exhaust(f32),
    /// The effect ends this tick (absorption with nothing left to absorb).
    End,
}

/// `minecraft:max_health` of the entity.
fn max_health(state: &LivingState) -> f32 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) getValue"
    )]
    let max = state.attributes.value(names::MAX_HEALTH) as f32;
    max
}

/// Java's `(int) value` for a double.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's saturating (int) cast"
)]
const fn java_int(value: f64) -> i32 {
    value as i32
}

/// The decision of `applyEffectTick` for `effect` at `amplifier` on the entity as it is now.
pub fn tick_action(
    state: &LivingState,
    invulnerable: bool,
    effect: u32,
    amplifier: i32,
) -> TickAction {
    let amp = amplifier & 31;
    #[allow(clippy::cast_precision_loss, reason = "small amplifiers")]
    let level = (amplifier + 1) as f32;
    match effect_name(effect) {
        names_of::REGENERATION if state.health < max_health(state) => TickAction::Heal(1.0),
        names_of::POISON if state.health > 1.0 => TickAction::Hurt {
            kind: "minecraft:magic",
            amount: 1.0,
        },
        names_of::WITHER => TickAction::Hurt {
            kind: "minecraft:wither",
            amount: 1.0,
        },
        names_of::HUNGER if !invulnerable => TickAction::Exhaust(0.005 * level),
        names_of::SATURATION => TickAction::Eat {
            nutrition: amplifier + 1,
            saturation: 1.0,
        },
        #[allow(clippy::cast_precision_loss, reason = "vanilla's float of an int")]
        names_of::INSTANT_HEALTH => {
            TickAction::Heal(4i32.wrapping_shl(amp.cast_unsigned()).max(0) as f32)
        }
        #[allow(clippy::cast_precision_loss, reason = "vanilla's float of an int")]
        names_of::INSTANT_DAMAGE => TickAction::Hurt {
            kind: "minecraft:magic",
            amount: 6i32.wrapping_shl(amp.cast_unsigned()) as f32,
        },
        names_of::ABSORPTION if state.absorption <= 0.0 => TickAction::End,
        _ => TickAction::Nothing,
    }
}

/// Runs a [`TickAction`]; `false` when the effect ends.
fn run(state: &mut LivingState, ctx: &mut dyn LivingCtx, action: TickAction) -> bool {
    match action {
        TickAction::Nothing => {}
        TickAction::Hurt { kind, amount } => {
            damage::hurt(state, ctx, &DamageSource::of(kind), amount);
        }
        TickAction::Heal(amount) => damage::heal(state, ctx, amount),
        TickAction::Eat {
            nutrition,
            saturation,
        } => state.food.eat(nutrition, saturation),
        TickAction::Exhaust(amount) => state.food.add_exhaustion(amount),
        TickAction::End => return false,
    }
    true
}

/// `MobEffect.applyEffectTick`: `false` removes the effect (absorption with no absorption
/// left; poison at 1 health keeps it).
pub fn apply_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: &MobEffectInstance,
) -> bool {
    // 26.4: the freezing effect freezes its entity for one tick every tick.
    if effect_name(instance.effect) == names_of::FREEZING {
        if state.fire_ticks <= 0
            && !ctx.is_spectator()
            && !immune_to_freezing(ctx.entity_type())
            && !wearing_freeze_immune(ctx)
        {
            state.ticks_frozen =
                crate::living::tick::TICKS_REQUIRED_TO_FREEZE.min(state.ticks_frozen + 1);
        }
        return true;
    }
    // M11e: the omen effects start raids (the village rules of `Raids.createOrExtendRaid`).
    match effect_name(instance.effect) {
        names_of::BAD_OMEN => return crate::village::omen_live::bad_omen_tick(state, ctx),
        names_of::RAID_OMEN => return crate::village::omen_live::raid_omen_tick(state, ctx),
        _ => {}
    }
    let action = action_of(state, &*ctx, instance);
    run(state, ctx, action)
}

/// [`tick_action`] for an instance on this entity, the undead's inversion included.
fn action_of(state: &LivingState, ctx: &dyn LivingCtx, instance: &MobEffectInstance) -> TickAction {
    let inverted = is_inverted_heal_and_harm(ctx);
    match (inverted, effect_name(instance.effect)) {
        // `isInvertedHealAndHarm`: undead take harm from healing and heal from harm.
        (true, names_of::INSTANT_HEALTH) => TickAction::Hurt {
            kind: "minecraft:magic",
            amount: instant_amount(6, instance.amplifier),
        },
        (true, names_of::INSTANT_DAMAGE) => {
            TickAction::Heal(instant_amount(4, instance.amplifier).max(0.0))
        }
        _ => tick_action(
            state,
            ctx.abilities().invulnerable,
            instance.effect,
            instance.amplifier,
        ),
    }
}

/// The damage type and amount of `instance`'s tick on this entity, when it hurts.
pub(crate) fn tick_harm(
    state: &LivingState,
    ctx: &dyn LivingCtx,
    instance: &MobEffectInstance,
) -> Option<(&'static str, f32)> {
    match action_of(state, ctx, instance) {
        TickAction::Hurt { kind, amount } => Some((kind, amount)),
        _ => None,
    }
}

/// Whether the entity wears an item of `#minecraft:freeze_immune_wearables` (the armour slots).
fn wearing_freeze_immune(ctx: &dyn LivingCtx) -> bool {
    let Some(tag) =
        plank_data::tags::static_tag("minecraft:item", "minecraft:freeze_immune_wearables")
    else {
        return false;
    };
    [
        plank_items::components::equippable::EquipmentSlot::Head,
        plank_items::components::equippable::EquipmentSlot::Chest,
        plank_items::components::equippable::EquipmentSlot::Legs,
        plank_items::components::equippable::EquipmentSlot::Feet,
        plank_items::components::equippable::EquipmentSlot::Body,
    ]
    .iter()
    .filter_map(|slot| {
        plank_items::registry::id_of("minecraft:item", ctx.equipment(*slot).item().name())
    })
    .any(|id| tag.contains(id))
}

/// Whether `entity_type` is in the entity type tag `tag`.
pub fn entity_type_tagged(entity_type: &str, tag: &str) -> bool {
    let (Some(tag), Some(id)) = (
        plank_data::tags::registry_tag("minecraft:entity_type", tag),
        plank_items::registry::id_of("minecraft:entity_type", entity_type),
    ) else {
        return false;
    };
    tag.contains(id)
}

/// Whether `entity_type` is in `#minecraft:immune_to_freezing` (26.4; the tag replaced
/// `#freeze_immune_entity_types`).
pub fn immune_to_freezing(entity_type: &str) -> bool {
    entity_type_tagged(entity_type, "minecraft:immune_to_freezing")
}

/// `LivingEntity.canBeAffected` in 26.4: one immunity tag per effect (it is final there, so
/// the per-mob overrides of 26.3 are gone). Other effects are always accepted here.
pub fn can_be_affected(entity_type: &str, effect: u32) -> bool {
    let tag = match effect_name(effect) {
        names_of::INFESTED => "minecraft:immune_to_infested",
        names_of::FREEZING => "minecraft:immune_to_freezing",
        names_of::OOZING => "minecraft:immune_to_oozing",
        names_of::REGENERATION => "minecraft:immune_to_regeneration",
        names_of::POISON => "minecraft:immune_to_poison",
        names_of::WITHER => "minecraft:immune_to_wither",
        names_of::WEAKNESS => "minecraft:immune_to_weakness",
        _ => return true,
    };
    !entity_type_tagged(entity_type, tag)
}

/// `LivingEntity.isInvertedHealAndHarm`: the entity type is in
/// `#minecraft:inverted_healing_and_harm` (the undead).
pub fn is_inverted_heal_and_harm(ctx: &dyn LivingCtx) -> bool {
    let (Some(tag), Some(id)) = (
        plank_data::tags::registry_tag(
            "minecraft:entity_type",
            "minecraft:inverted_healing_and_harm",
        ),
        plank_items::registry::id_of("minecraft:entity_type", ctx.entity_type()),
    ) else {
        return false;
    };
    tag.contains(id)
}

/// `(int) (multiplier × (base << amplifier) + 0.5)` as a float.
#[allow(clippy::cast_precision_loss, reason = "vanilla's float of an int")]
fn scaled_amount(base: i32, amp: u32, multiplier: f64) -> f32 {
    java_int(multiplier * f64::from(base.wrapping_shl(amp)) + 0.5) as f32
}

/// `base << amplifier` as a float (the shift distance masked to 5 bits).
#[allow(clippy::cast_precision_loss, reason = "vanilla's float of an int")]
fn instant_amount(base: i32, amplifier: i32) -> f32 {
    base.wrapping_shl((amplifier & 31).cast_unsigned()) as f32
}

/// `MobEffect.applyInstantenousEffect` (instant health and damage from a splash or lingering
/// potion, M10b): `(int) (health_multiplier × (4 << amplifier) + 0.5)` healed, or
/// `(int) (health_multiplier × (6 << amplifier) + 0.5)` of `magic` (undead take the inverse: [`is_inverted_heal_and_harm`]).
pub fn apply_instant(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    effect: u32,
    amplifier: i32,
    health_multiplier: f64,
) {
    apply_instant_from(state, ctx, effect, amplifier, health_multiplier, None);
}

/// [`apply_instant`] with the damage source of a harm: the potion or cloud and its owner
/// (`indirectMagic(direct, owner)`), so the player's pvp and team gates, the killer and the
/// death message see the owner. Without one the harm is plain `magic`.
pub fn apply_instant_from(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    effect: u32,
    amplifier: i32,
    health_multiplier: f64,
    source: Option<&DamageSource>,
) {
    let amp = (amplifier & 31).cast_unsigned();
    let inverted = is_inverted_heal_and_harm(&*ctx);
    let heal = |base: i32| TickAction::Heal(scaled_amount(base, amp, health_multiplier));
    let harm = |base: i32| TickAction::Hurt {
        kind: "minecraft:magic",
        amount: scaled_amount(base, amp, health_multiplier),
    };
    if let Some(source) = source
        && let Some(amount) = match effect_name(effect) {
            names_of::INSTANT_DAMAGE if !inverted => Some(scaled_amount(6, amp, health_multiplier)),
            names_of::INSTANT_HEALTH if inverted => Some(scaled_amount(6, amp, health_multiplier)),
            _ => None,
        }
    {
        damage::hurt(state, ctx, source, amount);
        return;
    }
    let action = match effect_name(effect) {
        names_of::INSTANT_HEALTH if inverted => harm(6),
        names_of::INSTANT_DAMAGE if inverted => heal(4),
        names_of::INSTANT_HEALTH => heal(4),
        names_of::INSTANT_DAMAGE => harm(6),
        _ => {
            let instance = MobEffectInstance::new(effect, 1, amplifier);
            apply_tick(state, ctx, &instance);
            return;
        }
    };
    run(state, ctx, action);
}

/// [`apply_instant`] for the stored mob `id`: harm goes through the full hurt of a stored mob
/// (`source` names the potion or cloud and its owner, so the owner gets the kill), healing and
/// the other instant effects through its living state.
pub fn apply_instant_stored(
    world: &mut dyn BlockWorld,
    id: i32,
    effect: u32,
    amplifier: i32,
    health_multiplier: f64,
    source: &DamageSource,
) {
    use crate::entity::mob::living::{hurt_stored, with_living};
    let name = effect_name(effect);
    if name != names_of::INSTANT_HEALTH && name != names_of::INSTANT_DAMAGE {
        with_living(world, id, |state, ctx| {
            apply_instant(state, ctx, effect, amplifier, health_multiplier);
        });
        return;
    }
    let Some(inverted) = with_living(world, id, |_, ctx| is_inverted_heal_and_harm(&*ctx)) else {
        return;
    };
    let amp = (amplifier & 31).cast_unsigned();
    if (name == names_of::INSTANT_DAMAGE) == inverted {
        with_living(world, id, |state, ctx| {
            damage::heal(state, ctx, scaled_amount(4, amp, health_multiplier));
        });
    } else {
        hurt_stored(world, id, source, scaled_amount(6, amp, health_multiplier));
    }
}

/// `MobEffect.onEffectStarted`: absorption raises the absorption to `4 × (amplifier + 1)`
/// (never lowers it), clamped to `max_absorption`.
pub(super) fn on_effect_started(state: &mut LivingState, effect: u32, amplifier: i32) {
    if effect_name(effect) == names_of::ABSORPTION {
        #[allow(clippy::cast_precision_loss, reason = "small amplifiers")]
        let wanted = state.absorption.max(4.0 * (amplifier + 1) as f32);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's (float) getValue"
        )]
        let max = state.attributes.value(names::MAX_ABSORPTION) as f32;
        state.absorption = wanted.clamp(0.0, max.max(0.0));
    }
}

/// The game's form of an attribute operation of the data.
const fn operation(op: plank_data::attributes::Operation) -> Operation {
    match op {
        plank_data::attributes::Operation::AddValue => Operation::AddValue,
        plank_data::attributes::Operation::AddMultipliedBase => Operation::AddMultipliedBase,
        plank_data::attributes::Operation::AddMultipliedTotal => Operation::AddMultipliedTotal,
    }
}

/// `MobEffect.addAttributeModifiers(map, amplifier)`: each modifier of the data, its amount
/// times `amplifier + 1`, replaces the one with its id as a permanent modifier.
pub fn add_attribute_modifiers(map: &mut AttributeMap, effect: u32, amplifier: i32) {
    for modifier in data(effect).map_or(&[][..], |data| data.modifiers) {
        let Some(attribute) = plank_data::attributes::attribute(modifier.attribute) else {
            continue;
        };
        map.remove_modifier(attribute.name, modifier.id);
        map.add_modifier(
            attribute.name,
            AttributeModifier::new(
                modifier.id,
                modifier.amount * f64::from(amplifier + 1),
                operation(modifier.operation),
            ),
            true,
        );
    }
}

/// `MobEffect.removeAttributeModifiers(map)`.
pub fn remove_attribute_modifiers(map: &mut AttributeMap, effect: u32) {
    for modifier in data(effect).map_or(&[][..], |data| data.modifiers) {
        if let Some(attribute) = plank_data::attributes::attribute(modifier.attribute) {
            map.remove_modifier(attribute.name, modifier.id);
        }
    }
}

/// `MobEffect.onMobHurt`: infested lets silverfish out ([`super::infested`], M11c1 SP);
/// oozing's slimes are the cubes' (CU).
pub fn on_mob_hurt(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: &MobEffectInstance,
    source: &DamageSource,
    amount: f32,
) {
    let _ = (state, source, amount);
    if effect_name(instance.effect) == names_of::INFESTED {
        super::infested::on_mob_hurt(ctx, instance);
    }
}

/// Where a removed body was: its feet and its height (wind charged bursts at half height).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    /// The feet.
    pub feet: Vec3,
    /// The bounding-box height.
    pub height: f64,
    /// A player (weaving places cobwebs for players regardless of `mob_griefing`).
    pub player: bool,
}

/// `MobEffect.onMobRemoved` for a body removed after its death (reason `KILLED`): weaving
/// places 2–3 cobwebs around the body, wind charged bursts (a `TRIGGER` explosion of radius
/// `3 + 2 × nextFloat()` at half height with `AbstractWindCharge`'s calculator: no damage,
/// knockback × 1, the wind-immune blocks; the gust particles, no block particles and
/// `entity.breeze.wind_burst`; the body is its source, so it sets no impulse), oozing's two
/// slimes ([`super::oozing`]).
pub fn on_mob_removed(ctx: &mut dyn LivingCtx, instance: &MobEffectInstance, body: Body) {
    match effect_name(instance.effect) {
        names_of::WEAVING if body.player || ctx.world().context_ref().rules.mob_griefing => {
            spawn_cobwebs(ctx, body.feet);
        }
        names_of::OOZING => {
            let feet = body.feet;
            let bounds = [
                feet.x - 0.3,
                feet.y,
                feet.z - 0.3,
                feet.x + 0.3,
                feet.y + body.height,
                feet.z + 0.3,
            ];
            let victim = ctx.entity_id();
            super::oozing::on_mob_removed(ctx.world(), victim, feet, bounds);
        }
        names_of::WIND_CHARGED => {
            let world = ctx.world();
            let radius = 3.0 + world.context().entity_random.next_float() * 2.0;
            let center = Vec3::new(body.feet.x, body.feet.y + body.height / 2.0, body.feet.z);
            // The body is the source: the player for a player's body, the stored
            // record for a mob's.
            let source = Some(if ctx.is_player() {
                EntityRef::Player(ctx.entity_id())
            } else {
                EntityRef::Stored(ctx.entity_id())
            });
            explosion::explode(
                ctx.world(),
                ExplosionParams {
                    center,
                    radius,
                    fire: false,
                    interaction: BlockInteraction::TriggerBlock,
                    source,
                    damage_source: None,
                    damage: crate::world::explosion::ExplosionDamage::WIND,
                    particles: crate::world::explosion::ExplosionVisuals::BREEZE,
                    sets_impulse: false,
                    indirect_source: None,
                },
            );
        }
        _ => {}
    }
}

/// `WeavingMobEffect.spawnCobwebsRandomlyAround`: up to `2..=3` distinct positions among 15
/// random ones in the 3×3×3 cube around the body's block, each replaceable and standing on a
/// sturdy top face; a cobweb is set at each (`UPDATE_ALL`) with level event 3018.
fn spawn_cobwebs(ctx: &mut dyn LivingCtx, feet: Vec3) {
    let world = ctx.world();
    let center = BlockPos::new(
        java_int(feet.x.floor()),
        java_int(feet.y.floor()),
        java_int(feet.z.floor()),
    );
    let random = &mut world.context().entity_random;
    let max = 2 + random.next_int(2);
    let mut candidates = Vec::with_capacity(15);
    for _ in 0..15 {
        let random = &mut world.context().entity_random;
        let x = center.x - 1 + random.next_int(3);
        let y = center.y - 1 + random.next_int(3);
        let z = center.z - 1 + random.next_int(3);
        candidates.push(BlockPos::new(x, y, z));
    }
    let mut chosen: Vec<BlockPos> = Vec::new();
    for pos in candidates {
        if chosen.contains(&pos) {
            continue;
        }
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        if crate::blocks::families::state::replaceable(world.state(pos))
            && crate::blocks::support::is_face_sturdy_at(world, below, Face::Up, SupportType::Full)
        {
            chosen.push(pos);
            if i32::try_from(chosen.len()).unwrap_or(i32::MAX) >= max {
                break;
            }
        }
    }
    let Some(cobweb) = plank_data::blocks::default_state("minecraft:cobweb") else {
        return;
    };
    for pos in chosen {
        world.set_block_default(pos, cobweb, UpdateFlags::NEIGHBORS | UpdateFlags::CLIENTS);
        world.context().events.push(WorldEvent::LevelEvent {
            event: 3018,
            pos,
            data: 0,
            global: false,
            except: None,
        });
    }
}

/// `Player.getDestroySpeed`'s effect factors, applied one after the other in this order:
/// haste or conduit power multiply by `1 + (amplifier + 1) × 0.2` (the larger amplifier of
/// the two), then mining fatigue by `0.3` to the power `amplifier + 1` (0.3, 0.09, 0.027,
/// 0.0081, ... with no cap).
/// Digging (not an effect rule) applies them; the two multiplications stay separate so the
/// f32 rounding matches vanilla's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DigSpeedFactors {
    /// The haste or conduit power factor (1 without either).
    pub haste: f32,
    /// The mining fatigue factor (1 without it).
    pub fatigue: f32,
}

impl Default for DigSpeedFactors {
    fn default() -> Self {
        Self {
            haste: 1.0,
            fatigue: 1.0,
        }
    }
}

/// The two effect factors of `effects` (see [`DigSpeedFactors`]).
pub fn dig_speed_factors(effects: &super::Effects) -> DigSpeedFactors {
    let haste = effects.amplifier(effect_id("minecraft:haste"));
    let conduit = effects.amplifier(effect_id("minecraft:conduit_power"));
    let mut factors = DigSpeedFactors::default();
    if let Some(amplifier) = haste.max(conduit) {
        #[allow(clippy::cast_precision_loss, reason = "small amplifiers")]
        let level = (amplifier + 1) as f32;
        factors.haste = 1.0 + level * 0.2;
    }
    if let Some(amplifier) = effects.amplifier(effect_id("minecraft:mining_fatigue")) {
        // `(float) Math.pow(0.3, amplifier + 1)`: a double power cast to float.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the official value is a double cast to float"
        )]
        let factor = 0.3_f64.powf(f64::from(amplifier + 1)) as f32;
        factors.fatigue = factor;
    }
    factors
}

/// The sound `effect` plays when added (`MobEffect.onEffectAdded`: bad, raid and trial
/// omen), as a living event heard by everyone around, the entity included. 26.3 plays it
/// through the level even for a silent entity; 26.4 skips it for a silent entity.
pub(super) fn sound_on_added(ctx: &mut dyn LivingCtx, effect: u32) {
    let Some(sound) = data(effect).and_then(|data| data.sound_on_added) else {
        return;
    };
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 && ctx.is_silent() {
        return;
    }
    let Some(id) = plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|registry| registry.id_of(sound))
    else {
        return;
    };
    let (source, pos) = (ctx.sound_source(), ctx.position());
    ctx.events().push(LivingEvent::LevelSound {
        sound: id,
        source,
        pos,
        volume: 1.0,
        pitch: 1.0,
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod wind_charged_tests {
    use std::sync::OnceLock;

    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ItemId, ItemStack};
    use plank_types::{BlockPos, Vec3};

    use super::{Body, on_mob_removed};
    use crate::entity::events::EntityEvent;
    use crate::entity::item::SpawnSpec;
    use crate::living::effects::{MobEffectInstance, effect_id};
    use crate::living::{Abilities, LivingCtx, LivingEvents};
    use crate::world::explosion::{ExplosionDamage, ExplosionVisuals};
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, PlayerFacts};

    struct Ctx {
        world: MemoryWorld,
        events: LivingEvents,
    }

    impl LivingCtx for Ctx {
        fn entity_id(&self) -> i32 {
            1
        }

        fn world(&mut self) -> &mut dyn BlockWorld {
            &mut self.world
        }

        fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
            static EMPTY: OnceLock<ItemStack> = OnceLock::new();
            let _ = slot;
            EMPTY.get_or_init(|| ItemStack::EMPTY)
        }

        fn abilities(&self) -> Abilities {
            Abilities::default()
        }

        fn events(&mut self) -> &mut LivingEvents {
            &mut self.events
        }
    }

    /// The wind charged effect's death burst (M10D D27, M10b B28): a TRIGGER explosion of radius
    /// 3–5 at half height with `AbstractWindCharge`'s calculator (nobody hurt, a lit candle out)
    /// and the breeze visuals; the body is the source and no impulse is set.
    #[test]
    fn wind_charged_death_burst() {
        let mut ctx = Ctx {
            world: MemoryWorld::new(),
            events: LivingEvents::new(),
        };
        let candle = BlockPos::new(1, 0, 0);
        let lit = plank_data::blocks::block("minecraft:candle")
            .unwrap()
            .state_with(&[("lit", "true")])
            .unwrap();
        ctx.world.put(candle, lit);
        let near = Vec3::new(2.5, 0.0, 0.5);
        ctx.world.add_player(PlayerFacts::standing(900, near));
        ctx.world
            .add_player(PlayerFacts::standing(1, Vec3::new(0.5, 0.0, 0.5)));
        let effect = MobEffectInstance::new(effect_id("minecraft:wind_charged"), 100, 0);
        on_mob_removed(
            &mut ctx,
            &effect,
            Body {
                feet: Vec3::new(0.5, 0.0, 0.5),
                height: 1.8,
                player: true,
            },
        );
        let events = ctx.world.context().events.entities.take();
        let outcome = events
            .iter()
            .find_map(|e| match e {
                EntityEvent::Explode(outcome) => Some(outcome.clone()),
                _ => None,
            })
            .unwrap();
        assert!((3.0..5.0).contains(&outcome.radius), "{}", outcome.radius);
        assert!((outcome.center.y - 0.9).abs() < 1e-9);
        assert_eq!(outcome.visuals, ExplosionVisuals::BREEZE);
        assert_eq!(outcome.visuals.sound, "minecraft:entity.breeze.wind_burst");
        assert!(!outcome.sets_impulse);
        // Nobody hurt; the other player pushed and reached; the body (the source) is not.
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, EntityEvent::PlayerHurt { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, EntityEvent::PlayerPush { target: 900, .. }))
        );
        assert_eq!(outcome.hit_players, vec![(900, near)]);
        // The candle is out.
        assert_eq!(
            ctx.world.state(candle),
            plank_data::blocks::default_state("minecraft:candle").unwrap()
        );
        assert_eq!(ExplosionDamage::WIND.knockback_multiplier, 1.0);
    }

    /// `ServerExplosion.shouldAffectBlocklikeEntities`: the body is not a wind charge, so
    /// with `mob_griefing` on its burst pushes a dropped item; with the rule off it does not.
    #[test]
    fn wind_charged_death_burst_moves_items() {
        fn burst(mob_griefing: bool) -> Vec3 {
            let mut ctx = Ctx {
                world: MemoryWorld::new(),
                events: LivingEvents::new(),
            };
            ctx.world.context().rules.mob_griefing = mob_griefing;
            let stack = ItemStack::of(ItemId::from_name("minecraft:dirt").unwrap(), 1);
            let spec = |pos: [f64; 3]| SpawnSpec {
                pos,
                motion: [0.0; 3],
                pickup_delay: 10,
                thrower: None,
            };
            // The body's id is 1: a far entity made first keeps the item's id different
            // from the source's.
            crate::entity::item::spawn(&mut ctx.world, stack.clone(), &spec([1000.0; 3])).unwrap();
            let item =
                crate::entity::item::spawn(&mut ctx.world, stack, &spec([2.0, 0.0, 0.5])).unwrap();
            let effect = MobEffectInstance::new(effect_id("minecraft:wind_charged"), 100, 0);
            on_mob_removed(
                &mut ctx,
                &effect,
                Body {
                    feet: Vec3::new(0.5, 0.0, 0.5),
                    height: 1.8,
                    player: true,
                },
            );
            ctx.world
                .context_ref()
                .entities
                .get(item)
                .unwrap()
                .base
                .motion
        }
        let pushed = burst(true);
        assert!(pushed.distance_squared(Vec3::ZERO) > 0.0, "{pushed:?}");
        assert_eq!(burst(false), Vec3::ZERO);
    }
}
