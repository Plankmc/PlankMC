//! Shields and every `blocks_attacks` item (M10b design B40–B42; CB §1.11; X2 S5, S7, S14,
//! S15): blocking past the block delay, the damage pipeline's blocking hook (angle, damage
//! reductions, durability, Paper's outcome), disabling by axes, and blocked projectiles and
//! explosions.
//!
//! Paper splits vanilla's `applyItemBlocking` in two, and the pipeline
//! ([`crate::living::damage::hurt`]) follows it:
//! - [`blocked_damage`] is the side-effect-free part (`canBlockAttack` and
//!   `resolveBlockedDamage`): the pipeline runs it once on the raw amount (the "dry run" that
//!   decides Paper's outcome, `success = !blocked`) and again on the amount the damage
//!   cooldown leaves (the blocked share actually taken off);
//! - [`blocking_item_effects`] (`blockingItemEffects`) runs inside `actuallyHurt`, after the
//!   armor's durability and only when something was blocked: the blocking item's durability
//!   (players), then, for a living direct attacker within 200 blocks and a source that is not
//!   a projectile, `blockUsingItem`: the partial block's push of the defender and, for a
//!   player defender, the disable by the attacker's weapon ([`disable`]).
//!
//! Back in the pipeline, a hit that took full damage plays the item's block sound
//! ([`on_blocked`]) instead of the `damage_event` (unless the blocking item broke on the
//! block: then the `damage_event` goes out, X2 S14), is never marked hurt, gets no
//! `hurt_animation`, and gets the default knockback only when part of it went through. A
//! player hurt the item blocked in full fires its hurt triggers inside `actuallyHurt`
//! instead (Paper's duplicate trigger point, before that sound), with the awards flushed
//! at that point (the `FlushAwards` event).
//! [`apply_item_blocking`] is vanilla's combined form (block and effects at once).
//!
//! Randomness: durability (Unbreaking) and the block and break sounds' pitches use the level
//! random (`WorldContext.random`, as the armor's durability); the push's degenerate direction
//! uses the entity random, as every knockback.

use plank_items::components::deep::BlocksAttacks;
use plank_items::components::records::SoundHolder;
use plank_items::registry::{DamageTypes, Holder, HolderSet};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::Vec3;

use crate::attribute::definitions::names;
use crate::entity::EntityRef;
use crate::interaction::item_use;
use crate::inventory::cooldowns::group_of;
use crate::inventory::durability::{Durability, hurt_and_break};
use crate::living::damage::{DamageSource, break_event};
use crate::living::knockback::knockback;
use crate::living::{LivingCtx, LivingEvent, LivingState, SourceEntity};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// Paper's distance check on shield side effects: the attacker within 200 blocks
/// (`distanceToSqr <= 200²`).
pub const SIDE_EFFECT_DISTANCE: f64 = 200.0;

/// The knockback strength of a partial block's push of the defender (`blockedByItem`).
pub const PARTIAL_BLOCK_KNOCKBACK: f64 = 0.5;

/// The disabled sound's volume (`BlocksAttacks.disable`).
pub const DISABLED_SOUND_VOLUME: f32 = 0.8;

/// `minecraft:is_projectile`: projectiles never disable a shield nor push the defender.
const IS_PROJECTILE: &str = "minecraft:is_projectile";

/// The `blocks_attacks` component of `stack`, if it has one.
pub fn blocks_attacks(stack: &ItemStack) -> Option<&BlocksAttacks> {
    match stack.get(ComponentType::BLOCKS_ATTACKS) {
        Some(ComponentValue::BlocksAttacks(component)) => Some(component),
        _ => None,
    }
}

/// `Math.round(float)`: `⌊x + 0.5⌋` as an int (saturating).
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's float-to-int rounding saturates"
)]
fn java_round(value: f32) -> i32 {
    (value + 0.5).floor() as i32
}

/// `BlocksAttacks.blockDelayTicks`: `round(block_delay_seconds × 20)` (a shield 5).
pub fn block_delay_ticks(component: &BlocksAttacks) -> i32 {
    java_round(component.block_delay_seconds * 20.0)
}

/// `LivingEntity.getItemBlockingWith`: the item in use when it has `blocks_attacks` and has
/// been used for at least its block delay (use duration minus the remaining ticks).
pub fn blocking_item(state: &LivingState) -> Option<&ItemStack> {
    let usage = &state.use_state;
    if !usage.is_using() || usage.item.is_empty() {
        return None;
    }
    let component = blocks_attacks(&usage.item)?;
    let duration = item_use::use_duration(&usage.item).unwrap_or(0);
    (duration - usage.remaining >= block_delay_ticks(component)).then_some(&usage.item)
}

/// Whether the living entity is blocking (B40): the item in use has `blocks_attacks` and its
/// use ticks are at least `round(block_delay_seconds × 20)` (a shield 5).
pub fn is_blocking(state: &LivingState) -> bool {
    blocking_item(state).is_some()
}

/// Whether the damage type of `source` is in `set` (a tag or direct entries).
fn source_in(set: &HolderSet<DamageTypes>, source: &DamageSource) -> bool {
    match set {
        HolderSet::Tag(tag) => source.is_tagged(tag.as_str()),
        HolderSet::Direct(_) => plank_items::registry::id_of("minecraft:damage_type", &source.kind)
            .is_some_and(|id| set.contains_direct(id)),
    }
}

/// Whether the direct entity of `source` is an arrow (or trident) with a piercing level.
fn piercing_arrow(ctx: &mut dyn LivingCtx, source: &DamageSource) -> bool {
    let Some(EntityRef::Stored(id)) = source.direct else {
        return false;
    };
    crate::entity::projectile::get(&*ctx.world(), id)
        .and_then(|projectile| projectile.kind.arrow())
        .is_some_and(|arrow| arrow.pierce_level > 0)
}

/// The angle (radians) `applyItemBlocking` tests: between the view at pitch 0 from the yaw
/// (vanilla's sine table) and the lateral unit vector to `source_position`; `(float) π` when
/// the source has no position.
pub fn blocking_angle(ctx: &dyn LivingCtx, source_position: Option<Vec3>) -> f64 {
    let Some(from) = source_position else {
        return f64::from(std::f32::consts::PI);
    };
    let view = crate::interaction::clip::view_vector(0.0, ctx.yaw());
    let at = ctx.position();
    let (x, z) = (from.x - at.x, from.z - at.z);
    // `Vec3.normalize`: zero below a length of 1e-5 (float).
    let length = (x * x + z * z).sqrt();
    let (x, z) = if length < f64::from(1.0e-5_f32) {
        (0.0, 0.0)
    } else {
        (x / length, z / length)
    };
    (x * view.x + z * view.z).acos()
}

/// `DamageReduction.resolve` summed and clamped (`BlocksAttacks.resolveBlockedDamage`): each
/// reduction whose blocking angle (degrees, compared in radians through the float factor)
/// holds `angle` and whose types hold the source adds `clamp(base + factor × damage, 0,
/// damage)`; the sum is clamped to `[0, damage]`.
pub fn resolve_blocked_damage(
    component: &BlocksAttacks,
    source: &DamageSource,
    damage: f32,
    angle: f64,
) -> Option<f32> {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float factor")]
    const RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;
    let mut blocked = 0.0_f32;
    for reduction in &component.damage_reductions {
        if angle > f64::from(RADIANS * reduction.horizontal_blocking_angle) {
            continue;
        }
        if reduction
            .kind
            .as_ref()
            .is_some_and(|set| !source_in(set, source))
        {
            continue;
        }
        blocked += java_clamp(reduction.base + reduction.factor * damage, 0.0, damage);
    }
    let blocked = java_clamp(blocked, 0.0, damage);
    (blocked > 0.0).then_some(blocked.min(damage))
}

/// `Mth.clamp` for floats.
fn java_clamp(value: f32, min: f32, max: f32) -> f32 {
    if value < min { min } else { value.min(max) }
}

/// `ItemDamageFunction.apply(blocked)`: 0 below the threshold, else `⌊base + factor ×
/// blocked⌋` (a shield: from 3 on, `⌊1 + blocked⌋`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of a float to an int"
)]
pub fn item_damage(component: &BlocksAttacks, blocked: f32) -> i32 {
    let function = &component.item_damage;
    if blocked < function.threshold {
        0
    } else {
        (function.base + function.factor * blocked).floor() as i32
    }
}

/// Paper's `canBlockAttack` and `resolveBlockedDamage` (B40), without side effects: the
/// damage the blocking item takes off `amount`. 0 for damage ≤ 0, when not blocking, for
/// `bypassed_by` types, an arrow with a piercing level, or a source outside every reduction's
/// angle (no position: the angle is π, never blocked by a 90° reduction).
pub fn blocked_damage(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    source_position: Option<Vec3>,
    amount: f32,
    weapon: Option<&ItemStack>,
) -> Option<f32> {
    let component = blocking_item(state).and_then(blocks_attacks)?;
    if component
        .bypassed_by
        .as_ref()
        .is_some_and(|set| source_in(set, source))
    {
        return None;
    }
    if piercing_arrow(ctx, source) {
        return None;
    }
    let angle = blocking_angle(ctx, source_position);
    if amount <= 0.0 {
        // 26.4: a zero-damage hit is still blocked (for 0) when the weapon is in
        // `#knocks_back_players_even_with_zero_damage`; 26.3 never blocks a non-positive hit.
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4
            || !weapon.is_some_and(|weapon| {
                crate::living::damage::item_tagged(
                    weapon.item(),
                    "minecraft:knocks_back_players_even_with_zero_damage",
                )
            })
        {
            return None;
        }
        return resolve_blocked_damage(component, source, 1.0, angle).map(|_| 0.0);
    }
    resolve_blocked_damage(component, source, amount, angle)
}

/// Paper's `blockingItemEffects` (B40, B41), run by `actuallyHurt` when `blocked > 0`:
/// `hurtBlockingItem` (players: the used hand's stack loses [`item_damage`] durability through
/// Unbreaking, spared in creative; a broken stack raises the hand's break entity event), then
/// `blockUsingItem` for a living direct attacker within [`SIDE_EFFECT_DISTANCE`] when the
/// source is not a projectile: a partial block pushes the defender
/// ([`PARTIAL_BLOCK_KNOCKBACK`]) and a player defender's item is disabled by the attacker's
/// main-hand `weapon.disable_blocking_for_seconds` ([`disable`]; not when the item broke).
/// `damage` is the hit's amount before the blocking; returns whether the item broke.
pub fn blocking_item_effects(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    direct: Option<&SourceEntity>,
    damage: f32,
    blocked: f32,
) -> bool {
    let Some(component) = blocking_item(state).and_then(blocks_attacks).cloned() else {
        return false;
    };
    let broke = hurt_blocking_item(state, ctx, &component, blocked);
    if blocked > 0.0
        && !source.is_tagged(IS_PROJECTILE)
        && let Some(attacker) = direct.filter(|d| d.living)
        && within_side_effect_distance(attacker.position, ctx.position())
    {
        // M11c1 IP: a ravager's own `blockedByItem` replaces the partial block's push.
        let ravager = match source.direct {
            Some(crate::entity::EntityRef::Stored(id))
                if crate::entity::mob::kinds::ravager::is_ravager(ctx.world().as_dyn(), id) =>
            {
                Some(id)
            }
            _ => None,
        };
        // `getSecondsToDisableBlocking`: the warden's 5 seconds (M11c2 WD), else the weapon's.
        let seconds = disable_seconds(ctx.world().as_dyn(), source, &attacker.weapon);
        block_using_item(
            state,
            ctx,
            attacker,
            (blocked >= damage, broke),
            ravager,
            seconds,
        );
    }
    broke
}

/// `distanceToSqr ≤ 200²`.
fn within_side_effect_distance(attacker: Vec3, defender: Vec3) -> bool {
    let offset = Vec3::new(
        attacker.x - defender.x,
        attacker.y - defender.y,
        attacker.z - defender.z,
    );
    offset.x * offset.x + offset.y * offset.y + offset.z * offset.z
        <= SIDE_EFFECT_DISTANCE * SIDE_EFFECT_DISTANCE
}

/// `BlocksAttacks.hurtBlockingItem` on the used hand (players only). Returns whether the
/// stack broke.
fn hurt_blocking_item(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    component: &BlocksAttacks,
    blocked: f32,
) -> bool {
    if !ctx.is_player() {
        return false;
    }
    let slot = state.use_state.slot();
    // `BlocksAttacks.hurtBlockingItem`: the used statistic for the blocking item,
    // awarded before the durability (even when no durability is taken).
    let blocking_name = ctx.equipment(slot).item().name().to_owned();
    let victim = ctx.entity_id();
    ctx.world()
        .context()
        .award
        .award(victim, crate::stat::StatKind::Used, &blocking_name, 1);
    let points = item_damage(component, blocked);
    if points <= 0 {
        return false;
    }
    let mut stack = ctx.equipment(slot).clone();
    let infinite = ctx.abilities().instabuild;
    let outcome = hurt_and_break(
        &mut stack,
        points,
        infinite,
        &mut ctx.world().context().random,
    );
    match outcome {
        Durability::Unchanged => false,
        Durability::Damaged => {
            ctx.set_equipment(slot, stack.clone());
            state.use_state.item = stack;
            false
        }
        Durability::Broke => {
            ctx.set_equipment(slot, stack);
            ctx.events()
                .push(LivingEvent::EntityEvent(break_event(slot)));
            true
        }
    }
}

/// `LivingEntity.blockUsingItem` (the attacker's `blockedByItem`: a partial block pushes the
/// defender with `knockback(0.5, defender − attacker)`, which the pipeline's default
/// knockback then turns into a push away from the attacker, X2 S7) and `Player`'s override:
/// the attacker's weapon disables the blocking item, unless the attacker is using another
/// item ([`SourceEntity::using_other_item`]).
fn block_using_item(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    attacker: &SourceEntity,
    (fully_blocked, broke): (bool, bool),
    ravager: Option<i32>,
    seconds: f32,
) {
    if let Some(ravager) = ravager {
        crate::entity::mob::kinds::ravager::blocked_by_item(ctx, ravager);
    } else if !fully_blocked {
        let at = ctx.position();
        let (x, z) = (at.x - attacker.position.x, at.z - attacker.position.z);
        let resistance = state.attributes.value(names::KNOCKBACK_RESISTANCE);
        let motion = ctx.motion();
        let on_ground = ctx.on_ground();
        let random = &mut ctx.world().context().entity_random;
        let pushed = knockback(
            motion,
            on_ground,
            PARTIAL_BLOCK_KNOCKBACK,
            x,
            z,
            resistance,
            random,
        );
        if pushed != motion {
            ctx.set_motion(pushed);
        }
    }
    if !ctx.is_player() || broke {
        return;
    }
    // `getSecondsToDisableBlocking`: only when the weapon is the attacker's active item (an
    // attacker using another item, such as its own shield, does not disable).
    if attacker.using_other_item {
        return;
    }
    if seconds > 0.0 {
        disable(state, ctx, seconds);
    }
}

/// `getSecondsToDisableBlocking`: the warden's 5 seconds (M11c2 WD), else the weapon's
/// `weapon.disable_blocking_for_seconds` (axes 5.0). The weapon is the attacker's main hand,
/// also for `/damage … by <player>` (X2 S7).
pub fn disable_seconds(world: &dyn BlockWorld, source: &DamageSource, weapon: &ItemStack) -> f32 {
    match source.direct {
        Some(EntityRef::Stored(id))
            if crate::entity::mob::kinds::warden::is_warden(world, EntityRef::Stored(id)) =>
        {
            crate::entity::mob::kinds::warden::SHIELD_DISABLE_SECONDS
        }
        _ => disable_blocking_seconds(weapon),
    }
}

/// `getSecondsToDisableBlocking`: the weapon's `weapon.disable_blocking_for_seconds` (axes
/// 5.0), 0 without the component. The weapon is the attacker's main hand, also for `/damage …
/// by <player>` (X2 S7).
pub fn disable_blocking_seconds(weapon: &ItemStack) -> f32 {
    match weapon.get(ComponentType::WEAPON) {
        Some(ComponentValue::Weapon(component)) => component.disable_blocking_for_seconds,
        _ => 0.0,
    }
}

/// The blocking item is disabled for `seconds` (B41, `BlocksAttacks.disable`): when
/// `round(seconds × disable_cooldown_scale × 20)` (an axe on a shield: 100) is positive, its
/// cooldown group for that long ([`LivingEvent::ItemCooldown`], players), the use stopped
/// (at once and [`LivingEvent::StopUsingItem`] for the flags) and the `disabled_sound`
/// (`item.shield.break`, volume 0.8, pitch `0.8 + 0.4 r` from the level random) at the
/// entity, to everyone. Nothing when the entity is not blocking.
pub fn disable(state: &mut LivingState, ctx: &mut dyn LivingCtx, seconds: f32) {
    let Some(stack) = blocking_item(state).cloned() else {
        return;
    };
    let Some(component) = blocks_attacks(&stack) else {
        return;
    };
    let scaled = seconds * component.disable_cooldown_scale;
    let ticks = if scaled > 0.0 {
        java_round(scaled * 20.0)
    } else {
        0
    };
    if ticks <= 0 {
        return;
    }
    if ctx.is_player() {
        ctx.events().push(LivingEvent::ItemCooldown {
            group: group_of(&stack),
            ticks,
        });
    }
    state.use_state.stop();
    // `BlocksAttacks.disable`'s `stopUsingItem`: its finish vibration goes with the stop.
    crate::inventory::use_state::flush_use_vibrations_ctx(state, ctx);
    ctx.events().push(LivingEvent::StopUsingItem);
    if let Some(sound) = component.disabled_sound.as_ref() {
        play_at_entity(ctx, sound, DISABLED_SOUND_VOLUME);
    }
}

/// `BlocksAttacks.onBlocked`: the `block_sound` (`item.shield.block`, volume 1, pitch `0.8 +
/// 0.4 r` from the level random) at the entity, to everyone (the entity included). Nothing
/// when `stack` has no `blocks_attacks` or no block sound.
pub fn on_blocked(ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    if let Some(sound) = blocks_attacks(stack).and_then(|c| c.block_sound.as_ref()) {
        play_at_entity(ctx, sound, 1.0);
    }
}

/// A sound at the entity in its sound source (players: `players`), heard by everyone in range.
fn play_at_entity(ctx: &mut dyn LivingCtx, sound: &SoundHolder, volume: f32) {
    let source = if ctx.is_player() {
        SoundSource::Players
    } else {
        SoundSource::Neutral
    };
    let pos = ctx.position();
    let pitch = 0.8 + ctx.world().context().random.next_float() * 0.4;
    match sound {
        Holder::Reference(sound) => ctx.events().push(LivingEvent::OthersSound {
            sound: sound.id(),
            source,
            pos,
            volume,
            pitch,
            except_self: false,
        }),
        Holder::Direct(direct) => ctx.events().push(LivingEvent::DirectSound {
            sound: crate::world::events::DirectSound {
                location: direct.sound_id.clone(),
                fixed_range: direct.range,
            },
            source,
            pos,
            volume,
            pitch,
            except_self: false,
            level_played: false,
        }),
    }
}

/// `LivingEntity.applyItemBlocking(level, source, damage)` in vanilla's combined form (B40,
/// B42): the damage the blocking item takes off `amount` ([`blocked_damage`]) with its side
/// effects at once ([`blocking_item_effects`] when something was blocked). The damage
/// pipeline uses Paper's split instead (see the module documentation).
pub fn apply_item_blocking(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    amount: f32,
) -> Option<f32> {
    let direct = source.direct.and_then(|entity| ctx.source_entity(entity));
    let position = source
        .position
        .or_else(|| direct.as_ref().map(|d| d.position));
    let weapon = direct.as_ref().map(|d| &d.weapon);
    let blocked = blocked_damage(state, ctx, source, position, amount, weapon)?;
    if blocked > 0.0 {
        blocking_item_effects(state, ctx, source, direct.as_ref(), amount, blocked);
    }
    Some(blocked)
}

#[cfg(test)]
mod tests;
