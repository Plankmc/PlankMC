//! Crossbows (M10b design B34; X1 S10): the charge while the crossbow is used and the shot of
//! a charged crossbow.

use std::sync::Arc;

use plank_items::{ComponentType, ComponentValue, ItemStack, ItemStackTemplate};

use super::bow::{self, Shot, WeaponKind};
use super::{Archer, ammo, enchantment_level, sound_at, unfiltered_value};
use crate::interaction::item_use::{LONG_USE, is_charged};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, UseContext, UseOutcome, UseReply};
use crate::living::{LivingCtx, LivingState};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The charge time without Quick Charge, in seconds.
const BASE_CHARGE_TIME: f32 = 1.25;
/// The charge fraction of the start sound.
const START_AT: f32 = 0.2;
/// The charge fraction of the middle sound.
const MIDDLE_AT: f32 = 0.5;
/// The power of a charged crossbow's arrows.
const ARROW_POWER: f32 = 3.15;
/// The power when a firework is loaded.
const FIREWORK_POWER: f32 = 1.6;

/// `CrossbowItem.getChargeDuration(stack)`: `floor(max(0, 1.25 + crossbow_charge_time) ×
/// 20)` ticks: 25, then 20, 15 and 10 with Quick Charge I–III.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of the float charge time"
)]
pub fn charge_duration(stack: &ItemStack) -> i32 {
    let seconds = unfiltered_value(stack, "crossbow_charge_time", BASE_CHARGE_TIME).max(0.0);
    (seconds * 20.0).floor() as i32
}

/// `CrossbowItem.getChargingSounds` (the `crossbow_charging_sounds` component, which the
/// enchantment registry keeps opaque): Quick Charge's level picks
/// `item.crossbow.quick_charge_<n>` (capped at 3) as the start sound with no middle sound;
/// without it `loading_start` and `loading_middle`; the end is always `loading_end`.
fn charging_sounds(stack: &ItemStack) -> (String, Option<&'static str>, &'static str) {
    let quick = enchantment_level(stack, "minecraft:quick_charge");
    if quick > 0 {
        (
            format!("minecraft:item.crossbow.quick_charge_{}", quick.min(3)),
            None,
            "minecraft:item.crossbow.loading_end",
        )
    } else {
        (
            "minecraft:item.crossbow.loading_start".to_owned(),
            Some("minecraft:item.crossbow.loading_middle"),
            "minecraft:item.crossbow.loading_end",
        )
    }
}

/// `CrossbowItem.onUseTick` (see [`super::crossbow_use_tick`]): `percent = used / charge`;
/// below 0.2 the server's flags reset, at 0.2 the start sound, at 0.5 the middle sound
/// (PLAYERS, 0.5, 1.0 at the shooter, each once per pair of flags); at 1.0, not charged yet,
/// the ammunition is drawn into `charged_projectiles` (the crossbow stored back while still
/// in use) and the end sound plays (PLAYERS, 1.0, `1 / (r × 0.5 + 1) + 0.2`, level random).
#[allow(
    clippy::cast_precision_loss,
    reason = "vanilla's int to float of the use ticks"
)]
pub(super) fn use_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    let (start, middle, end) = charging_sounds(stack);
    let percent = (LONG_USE - remaining) as f32 / charge_duration(stack) as f32;
    let feet = ctx.position();
    let flags = &mut ctx.world().context().crossbow_sounds;
    if percent < START_AT {
        flags.start = false;
        flags.middle = false;
    }
    let play_start = percent >= START_AT && !flags.start;
    if play_start {
        flags.start = true;
    }
    let play_middle = percent >= MIDDLE_AT && middle.is_some() && !flags.middle;
    if play_middle {
        flags.middle = true;
    }
    if play_start {
        sound_at(ctx.world(), &start, SoundSource::Players, feet, 0.5, 1.0);
    }
    if play_middle && let Some(middle) = middle {
        sound_at(ctx.world(), middle, SoundSource::Players, feet, 0.5, 1.0);
    }
    if percent >= 1.0 && !is_charged(stack) && try_load(state, ctx, stack) {
        let pitch = {
            let random = &mut ctx.world().context().random;
            1.0 / (random.next_float() * 0.5 + 1.0) + 0.2
        };
        // The end sound is in the shooter's own source (HOSTILE for a monster).
        let source = if ctx.is_player() {
            SoundSource::Players
        } else {
            SoundSource::Hostile
        };
        sound_at(ctx.world(), end, source, feet, 1.0, pitch);
    }
}

/// `CrossbowItem.tryLoadProjectiles`: the drawn ammunition (Multishot: three) into the used
/// crossbow's `charged_projectiles`; `false` when nothing was drawn.
fn try_load(state: &mut LivingState, ctx: &mut dyn LivingCtx, stack: &ItemStack) -> bool {
    let Some(source) = ammo::find_ammunition(ctx, stack) else {
        return false;
    };
    let drawn = ammo::draw(ctx, stack, source);
    if drawn.is_empty() {
        return false;
    }
    let slot = state.use_state.slot();
    let mut loaded = stack.clone();
    loaded.set(
        ComponentType::CHARGED_PROJECTILES,
        ComponentValue::ChargedProjectiles(Arc::new(drawn.iter().map(template).collect())),
    );
    state.use_state.item = loaded.clone();
    ctx.set_equipment(slot, loaded);
    true
}

/// The template of a stack (`ItemStackTemplate.fromNonEmptyStack`).
fn template(stack: &ItemStack) -> ItemStackTemplate {
    ItemStackTemplate {
        item: stack.item(),
        count: stack.count(),
        patch: stack.patch().clone(),
    }
}

/// The projectiles a crossbow holds.
pub(super) fn charged_projectiles(stack: &ItemStack) -> Vec<ItemStack> {
    match stack.get(ComponentType::CHARGED_PROJECTILES) {
        Some(ComponentValue::ChargedProjectiles(list)) => {
            list.iter().map(ItemStackTemplate::create).collect()
        }
        _ => Vec::new(),
    }
}

/// `CrossbowItem.getShootingPower`: 1.6 when a firework is loaded, else 3.15.
pub(super) fn shooting_power(projectiles: &[ItemStack]) -> f32 {
    if projectiles.iter().any(ammo::is_firework) {
        FIREWORK_POWER
    } else {
        ARROW_POWER
    }
}

/// `CrossbowItem.use` of a charged crossbow (`performShooting`): `charged_projectiles`
/// cleared, the projectiles shot ([`bow::shoot`]: crit arrows with the crossbow hit sound,
/// the shoot sound before each), the crossbow worn; `CONSUME`. `None` for a crossbow that is
/// not charged (its use starts in [`crate::interaction::item_use::start`]).
pub(super) fn use_charged(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
) -> Option<UseOutcome> {
    if !is_charged(stack) {
        return None;
    }
    let projectiles = charged_projectiles(stack);
    stack.set(
        ComponentType::CHARGED_PROJECTILES,
        ComponentValue::ChargedProjectiles(Arc::new(Vec::new())),
    );
    let shot = Shot {
        kind: WeaponKind::Crossbow,
        power: shooting_power(&projectiles),
        uncertainty: 1.0,
        crit: true,
        target: None,
        source: SoundSource::Players,
    };
    let broke = bow::shoot(
        world,
        archer,
        stack,
        &projectiles,
        &shot,
        &mut *context.random,
    );
    world.context().award.trigger_item(
        archer.entity_id,
        crate::award::trigger::SHOT_CROSSBOW,
        stack,
    );
    world.context().award.award(
        archer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    let replies = if broke {
        vec![UseReply::ItemBroke { hand }]
    } else {
        Vec::new()
    };
    Some(UseOutcome {
        result: InteractionResult::Consume,
        replies,
    })
}

/// `CrossbowItem.performShooting` for a mob (`CrossbowAttackMob.performCrossbowAttack`, M11c1
/// SK): the charged projectiles are cleared and shot ([`bow::shoot`], never crit) at `target`
/// (the point a third of the target's height up) with `power` and `uncertainty`, the shoot
/// sound in the mob's `source`; the durability from the level random. Whether the crossbow
/// broke. Nothing happens for a crossbow that is not charged.
pub(crate) fn perform_mob_shooting(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    weapon: &mut ItemStack,
    shot: (f32, f32),
    target: Option<plank_types::Vec3>,
    source: SoundSource,
) -> bool {
    if !is_charged(weapon) {
        return false;
    }
    let projectiles = charged_projectiles(weapon);
    weapon.set(
        ComponentType::CHARGED_PROJECTILES,
        ComponentValue::ChargedProjectiles(Arc::new(Vec::new())),
    );
    let (power, uncertainty) = shot;
    let shot = Shot {
        kind: WeaponKind::Crossbow,
        power,
        uncertainty,
        crit: false,
        target,
        source,
    };
    let mut random = world.context().random.clone();
    let broke = bow::shoot(world, archer, weapon, &projectiles, &shot, &mut random);
    world.context().random = random;
    broke
}
