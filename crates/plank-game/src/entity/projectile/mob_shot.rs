//! Mob shots (M11a design §5 ZS, M3.3): the skeleton's arrow (`AbstractSkeleton
//! .performRangedAttack`), with Paper's `entity.shoot_bow` and then `projectile.launch`.
//!
//! In vanilla's order, every draw from the entity random `E`:
//!
//! 1. the weapon hand (the main hand when it holds a bow, else the off hand) and the ammunition
//!    (`Monster.getProjectile`: an arrow kind in the off hand, then the main hand, else a plain
//!    arrow);
//! 2. the arrow (`ProjectileUtil.getMobArrow`): a spectral arrow for spectral ammunition, else
//!    an arrow, at `(x, eyeY − 0.1f, z)`, its UUID drawn, owned by the mob (so its pickup stays
//!    `DISALLOWED`; an `intangible_projectile` stack makes it `CREATIVE_ONLY`), the weapon kept
//!    with Piercing's level; then `setBaseDamageFromMob`: `power × 2 + triangle(difficulty id ×
//!    0.11, 0.57425)`;
//! 3. the aim at one third of the target's height, raised by the horizontal distance × the
//!    trajectory correction (26.3: the hardcoded 0.2F; 26.4: the arrow's gravity × 4),
//!    shot at 1.6 with the inaccuracy `14 − 4 × difficulty id` (`Projectile.shoot`: three
//!    triangle draws);
//! 4. `entity.shoot_bow` (a cancel discards the arrow and plays no sound), then
//!    `projectile.launch` (a cancel discards the arrow), the add with the `projectile_spawned`
//!    enchantment effects;
//! 5. `entity.skeleton.shoot` at the mob (volume 1, pitch `1 / (nextFloat × 0.4 + 0.8)`).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_types::Vec3;

use super::arrow::potion_contents;
use super::shoot::{shoot, spawn_projectile};
use super::{Pickup, ProjectileKind};
use crate::enchant::condition::{EffectContext, requirements_met};
use crate::enchant::item_enchantments;
use crate::entity::mob::MobCtx;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, EntityShootBow, ItemRef, ProjectileLaunch};
use crate::interaction::shoot::fresh_projectile;
use crate::util::java_random::JavaRandom;

/// The arrow's start below the eyes (`getEyeY() - 0.1F`).
const EYE_OFFSET: f32 = 0.1;
/// The shot's speed.
const SHOT_POWER: f32 = 1.6;

/// `#minecraft:arrows`: the ammunition a bow takes from a hand.
fn is_arrow(stack: &ItemStack) -> bool {
    matches!(
        stack.item().name(),
        "minecraft:arrow" | "minecraft:tipped_arrow" | "minecraft:spectral_arrow"
    )
}

/// `RangedAttackMob.rangedAttackUncertainty`: `14 − 4 × difficulty id`.
#[allow(clippy::cast_precision_loss, reason = "a small int as vanilla's float")]
pub fn uncertainty(difficulty: i32) -> f32 {
    (14 - difficulty * 4) as f32
}

/// `EnchantmentHelper.getPiercingCount(weapon, ammunition)`: Piercing's level (the
/// `projectile_piercing` values of the weapon's enchantments), never below 0.
fn piercing(weapon: &ItemStack, ammunition: &ItemStack) -> i8 {
    let mut random = JavaRandom::new(0);
    let mut value = 0.0_f32;
    for (enchantment, level) in item_enchantments(weapon) {
        let ctx = EffectContext::item(level, ammunition);
        for effect in enchantment.values("projectile_piercing") {
            if requirements_met(effect.requirements.as_ref(), &ctx, &mut random) {
                value = effect.effect.process(level, &mut random, value);
            }
        }
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "MutableFloat.intValue, then the byte of the synched data"
    )]
    let level = value.max(0.0) as i32 as i8;
    level
}

/// The box height and feet of the living entity `target` (`getY(scale)` reads the
/// dimensions' height).
fn target_body(cx: &MobCtx<'_>, target: EntityRef) -> Option<(Vec3, f64)> {
    match target {
        EntityRef::Stored(id) => {
            let entity = cx.world.context_ref().entities.get(id)?;
            Some((entity.base.pos, f64::from(entity.base.height)))
        }
        EntityRef::Player(_) => {
            let facts = cx.living(target)?;
            let aabb = facts.bounding_box;
            Some((facts.pos, aabb[4] - aabb[1]))
        }
    }
}

/// What a skeleton variant's `getArrow` adds to the arrow it shoots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ArrowExtra {
    /// Nothing (a skeleton).
    None,
    /// `Arrow.addEffect(new MobEffectInstance(effect, duration))` on a plain or tipped arrow
    /// (a spectral arrow takes nothing): stray, bogged and parched.
    Effect(&'static str, i32),
    /// `igniteForSeconds(seconds)`: the wither skeleton's arrows.
    Ignite(f32),
}

/// `Arrow.addEffect`: the pickup stack's potion contents get one more custom effect.
fn add_effect(stack: &mut ItemStack, effect: &str, duration: i32) {
    let Some(effect) =
        plank_items::registry::Ref::<plank_items::registry::MobEffects>::from_name(effect)
    else {
        return;
    };
    let mut contents = potion_contents(stack);
    contents
        .custom_effects
        .push(plank_items::components::potion::MobEffectInstance {
            effect,
            details: plank_items::components::potion::EffectDetails {
                duration,
                ..plank_items::components::potion::EffectDetails::default()
            },
        });
    stack.set(
        ComponentType::POTION_CONTENTS,
        plank_items::ComponentValue::PotionContents(std::sync::Arc::new(contents)),
    );
}

/// Shoots an arrow from the mob in `cx` at `target` with draw `power` (see the module
/// documentation); the arrow's entity id, `None` when nothing was added (a hook cancelled it,
/// or the target is gone).
pub fn shoot_arrow(cx: &mut MobCtx<'_>, target: EntityRef, power: f32) -> Option<i32> {
    shoot_arrow_with(cx, target, power, ArrowExtra::None)
}

/// [`shoot_arrow`] with the `getArrow` override of a skeleton variant (`extra`).
#[allow(clippy::too_many_lines, reason = "one shot in vanilla's order")]
pub fn shoot_arrow_with(
    cx: &mut MobCtx<'_>,
    target: EntityRef,
    power: f32,
    extra: ArrowExtra,
) -> Option<i32> {
    let (target_pos, target_height) = target_body(cx, target)?;
    let bow = ItemId::from_name("minecraft:bow").unwrap_or(ItemId::AIR);
    let record = cx.mob();
    let hand = if record.item_id(EquipmentSlot::Mainhand) == bow {
        EquipmentSlot::Mainhand
    } else {
        EquipmentSlot::Offhand
    };
    let weapon = record.mob.equipment.get(hand).clone();
    let held = [EquipmentSlot::Offhand, EquipmentSlot::Mainhand]
        .into_iter()
        .map(|slot| record.mob.equipment.get(slot))
        .find(|stack| !stack.is_empty() && is_arrow(stack))
        .cloned();
    let ammunition = held.unwrap_or_else(|| {
        ItemId::from_name("minecraft:arrow")
            .map_or(ItemStack::EMPTY, |arrow| ItemStack::of(arrow, 1))
    });
    let name = if ammunition.item().name() == "minecraft:spectral_arrow" {
        "minecraft:spectral_arrow"
    } else {
        "minecraft:arrow"
    };
    let pos = cx.base().pos;
    let eye = cx.eye_pos();
    let start = Vec3::new(pos.x, eye.y - f64::from(EYE_OFFSET), pos.z);
    let owner = cx.base().uuid;
    let difficulty = cx.environment().difficulty;
    let mut entity = fresh_projectile(cx.world, name, start, owner)?;
    let damage_spread = cx.e().triangle(f64::from(difficulty) * 0.11, 0.57425);
    if let EntityKind::Projectile(projectile) = &mut entity.kind
        && let Some(arrow) = ProjectileKind::arrow_mut(&mut projectile.kind)
    {
        let mut item = ammunition.copy_with_count(1);
        let intangible = item.has(ComponentType::INTANGIBLE_PROJECTILE);
        item.remove(ComponentType::INTANGIBLE_PROJECTILE);
        arrow.item = item;
        arrow.pickup = if intangible {
            Pickup::CreativeOnly
        } else {
            Pickup::Disallowed
        };
        if !weapon.is_empty() {
            arrow.pierce_level = piercing(&weapon, &ammunition);
            arrow.weapon = Some(weapon.clone());
        }
        arrow.base_damage = f64::from(power * 2.0) + damage_spread;
        if let ArrowExtra::Effect(effect, duration) = extra
            && name == "minecraft:arrow"
        {
            add_effect(&mut arrow.item, effect, duration);
        }
    }
    if let ArrowExtra::Ignite(seconds) = extra {
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
        let ticks = (seconds * 20.0).floor() as i32;
        if entity.base.remaining_fire_ticks < ticks {
            entity.base.remaining_fire_ticks = ticks;
        }
    }
    let dx = target_pos.x - pos.x;
    let dy = target_pos.y + target_height * 0.333_333_333_333_333_3 - start.y;
    let dz = target_pos.z - pos.z;
    let distance = (dx * dx + dz * dz).sqrt();
    let direction = Vec3::new(
        dx,
        dy + distance * super::motion::trajectory_correction_factor(super::motion::ARROW_GRAVITY),
        dz,
    );
    shoot(
        &mut entity.base,
        &mut cx.world.context().entity_random,
        direction,
        SHOT_POWER,
        uncertainty(difficulty),
    );
    let me = cx.id;
    let arrow_id = entity.base.id;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let shoot_event = EntityShootBow {
        entity: me,
        projectile: arrow_id,
        bow: (!weapon.is_empty()).then(|| ItemRef::of(&weapon)),
        force: power,
    };
    if matches!(
        hooks.ask(|hooks| hooks.entity_shoot_bow(scope, &shoot_event)),
        Decision::Cancel
    ) {
        return None;
    }
    let launch = ProjectileLaunch {
        projectile: arrow_id,
        projectile_type: name,
        shooter: Some(EntityRef::Stored(me)),
    };
    let added = if matches!(
        hooks.ask(|hooks| hooks.projectile_launch(scope, &launch)),
        Decision::Cancel
    ) {
        None
    } else {
        Some(spawn_projectile(
            cx.world,
            entity,
            (!weapon.is_empty()).then_some(&weapon),
            Some(&ammunition),
        ))
    };
    let pitch = 1.0 / (cx.e().next_float() * 0.4 + 0.8);
    if let Some(sound) = crate::entity::mob::sounds::sound_id("minecraft:entity.skeleton.shoot") {
        cx.sound(sound, 1.0, pitch);
    }
    added
}

#[cfg(test)]
mod tests;
