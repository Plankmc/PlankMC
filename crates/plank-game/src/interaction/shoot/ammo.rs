//! Ammunition (M10b design B33): `Player.getProjectile`, `ProjectileWeaponItem.draw` and
//! `useAmmo`, and the weapon's enchantment values (`projectile_count`, `projectile_spread`,
//! `ammo_use`, `projectile_piercing`).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

use super::AmmoSource;
use crate::enchant::condition::{EffectContext, requirements_met};
use crate::enchant::item_enchantments;
use crate::living::LivingCtx;
use crate::util::java_random::JavaRandom;

/// The main inventory's size (hotbar and storage, `Inventory.INVENTORY_SIZE`).
const INVENTORY_SIZE: usize = 36;

/// `#minecraft:arrows` (`ARROW_ONLY`): arrows, tipped and spectral arrows.
pub(crate) fn is_arrow(stack: &ItemStack) -> bool {
    matches!(
        stack.item().name(),
        "minecraft:arrow" | "minecraft:tipped_arrow" | "minecraft:spectral_arrow"
    )
}

/// `minecraft:firework_rocket`.
pub(crate) fn is_firework(stack: &ItemStack) -> bool {
    stack.item().name() == "minecraft:firework_rocket"
}

/// `getSupportedHeldProjectiles`: what the weapon takes from a hand (a crossbow also takes
/// fireworks).
fn held_supported(weapon: &ItemStack, stack: &ItemStack) -> bool {
    !stack.is_empty()
        && (is_arrow(stack) || (weapon.item().name() == "minecraft:crossbow" && is_firework(stack)))
}

/// `getAllSupportedProjectiles`: what the weapon takes from the inventory (arrows only).
fn all_supported(stack: &ItemStack) -> bool {
    !stack.is_empty() && is_arrow(stack)
}

/// `Player.getProjectile(weapon)` (B33): the first stack the weapon accepts in the off hand,
/// the main hand, then the inventory in slot order; a creative player's arrow when none. A
/// mob (`Monster.getProjectile`) takes a fresh arrow when its hands hold none.
/// `None` for a stack that is no projectile weapon (bows and crossbows) or when nothing is
/// found.
pub fn find_ammunition(ctx: &dyn LivingCtx, weapon: &ItemStack) -> Option<AmmoSource> {
    if !matches!(weapon.item().name(), "minecraft:bow" | "minecraft:crossbow") {
        return None;
    }
    if held_supported(weapon, ctx.equipment(EquipmentSlot::Offhand)) {
        return Some(AmmoSource::OffHand);
    }
    if held_supported(weapon, ctx.equipment(EquipmentSlot::Mainhand)) {
        return Some(AmmoSource::MainHand);
    }
    // M11c1 SK: `Monster.getProjectile`: a mob without held ammunition shoots a fresh arrow.
    if !ctx.is_player() {
        return Some(AmmoSource::Creative);
    }
    if let Some(slot) = (0..INVENTORY_SIZE).find(|slot| all_supported(ctx.inventory_item(*slot))) {
        return Some(AmmoSource::Inventory(slot));
    }
    ctx.abilities().instabuild.then_some(AmmoSource::Creative)
}

/// The stack at `source` (a fresh arrow for [`AmmoSource::Creative`]).
pub(crate) fn read(ctx: &dyn LivingCtx, source: AmmoSource) -> ItemStack {
    match source {
        AmmoSource::OffHand => ctx.equipment(EquipmentSlot::Offhand).clone(),
        AmmoSource::MainHand => ctx.equipment(EquipmentSlot::Mainhand).clone(),
        AmmoSource::Inventory(slot) => ctx.inventory_item(slot).clone(),
        AmmoSource::Creative => {
            ItemId::from_name("minecraft:arrow").map_or(ItemStack::EMPTY, |id| ItemStack::of(id, 1))
        }
    }
}

/// Stores the used ammunition back at `source` when it changed.
fn write(ctx: &mut dyn LivingCtx, source: AmmoSource, before: &ItemStack, stack: ItemStack) {
    if &stack == before {
        return;
    }
    match source {
        AmmoSource::OffHand => ctx.set_equipment(EquipmentSlot::Offhand, stack),
        AmmoSource::MainHand => ctx.set_equipment(EquipmentSlot::Mainhand, stack),
        AmmoSource::Inventory(slot) => ctx.set_inventory_item(slot, stack),
        AmmoSource::Creative => {}
    }
}

/// `ProjectileWeaponItem.draw(weapon, projectile, shooter)` with the ammunition at `source`:
/// `projectile_count` stacks (Multishot: 3), the first from the ammunition (`useAmmo`), the
/// others from a copy forced infinite; the ammunition is stored back.
pub(crate) fn draw(
    ctx: &mut dyn LivingCtx,
    weapon: &ItemStack,
    source: AmmoSource,
) -> Vec<ItemStack> {
    let before = read(ctx, source);
    if before.is_empty() {
        return Vec::new();
    }
    let infinite = ctx.abilities().instabuild;
    let count = item_value(weapon, weapon, "projectile_count", 1.0).max(0.0);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "MutableFloat.intValue of the projectile count"
    )]
    let count = count as i32;
    let mut projectile = before.clone();
    let copy = before.clone();
    let mut drawn = Vec::new();
    for index in 0..count {
        let ammo = if index == 0 {
            use_ammo(weapon, &mut projectile, infinite, false)
        } else {
            use_ammo(weapon, &mut copy.clone(), infinite, true)
        };
        if !ammo.is_empty() {
            drawn.push(ammo);
        }
    }
    write(ctx, source, &before, projectile);
    drawn
}

/// `ProjectileWeaponItem.useAmmo(weapon, projectile, shooter, forceInfinite)`: the
/// ammunition a shot uses (`ammo_use`, 0 with Infinity on `minecraft:arrow`, for infinite
/// materials and for a forced copy); 0 gives a one-item copy marked `intangible_projectile`,
/// more than the stack holds gives nothing, else the stack is split.
pub(crate) fn use_ammo(
    weapon: &ItemStack,
    projectile: &mut ItemStack,
    infinite: bool,
    force_infinite: bool,
) -> ItemStack {
    let to_use = if force_infinite || infinite {
        0
    } else {
        crate::enchant::process_item_value(
            "ammo_use",
            weapon,
            projectile,
            1,
            &mut JavaRandom::new(0),
        )
    };
    if to_use > projectile.count() {
        ItemStack::EMPTY
    } else if to_use == 0 {
        let mut copy = projectile.copy_with_count(1);
        copy.set(ComponentType::INTANGIBLE_PROJECTILE, ComponentValue::Unit);
        copy
    } else {
        projectile.split(to_use)
    }
}

/// A value component of the item context (`projectile_count`, `projectile_spread`,
/// `projectile_piercing`) over the enchantments of `weapon` with `tool` as the context's
/// item, from `value`, as a float (`runIterationOnItem` then the caller's rounding).
pub(crate) fn item_value(weapon: &ItemStack, tool: &ItemStack, component: &str, value: f32) -> f32 {
    let mut random = JavaRandom::new(0);
    let mut value = value;
    for (enchantment, level) in item_enchantments(weapon) {
        let ctx = EffectContext::item(level, tool);
        for effect in enchantment.values(component) {
            if requirements_met(effect.requirements.as_ref(), &ctx, &mut random) {
                value = effect.effect.process(level, &mut random, value);
            }
        }
    }
    value
}

/// `EnchantmentHelper.getPiercingCount(weapon, ammunition)`: Piercing's level count, never
/// below 0.
pub(crate) fn piercing(weapon: &ItemStack, ammunition: &ItemStack) -> i8 {
    let value = item_value(weapon, ammunition, "projectile_piercing", 0.0).max(0.0);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "MutableFloat.intValue, then the byte of the synched data"
    )]
    let value = value as i32 as i8;
    value
}
