//! The item-use kinds (M10b design B32, M10 design D29 extended): what a used stack is
//! ([`kind`]), how long its use lasts ([`use_duration`]), whether its use starts ([`start`]),
//! its per-tick work ([`on_use_tick`]) and its release ([`release_using`]).
//!
//! The kinds follow vanilla's `Item.use` overrides, then the components: bows, crossbows and
//! tridents by item (their classes), spyglasses and goat horns by item, then a `consumable`,
//! a `blocks_attacks` item (shields) and a `kinetic_weapon` (spears). Bows, crossbows,
//! tridents, shields and spears are used for 72000 ticks.
//!
//! Starting (`Item.use` until `startUsingItem`): a consumable starts through
//! [`super::consume::start_consuming`] (the caller runs it first), so [`start`] leaves it; a
//! bow needs ammunition or infinite materials; a crossbow already charged is not *used* (its
//! shot is [`super::shoot::use_item`]), one with ammunition resets the shared charging-sound
//! flags and starts; a trident starts unless [`super::shoot::trident_refused`]; a shield always
//! starts; a spear starts and plays its use sound ([`crate::combat::spear::use_start`]). An item
//! on cooldown never reaches this (the caller refuses it silently, M10 D29). The spyglass and
//! the goat horn are classified but not started (no package of M10b owns them).
//!
//! The per-tick work and the release dispatch into the owners' modules: a consumable's sounds
//! ([`super::consume::on_use_tick`]), the crossbow's charge
//! ([`super::shoot::crossbow_use_tick`]), the spear's kinetic charge
//! ([`crate::combat::spear::kinetic_tick`]); the bow's and the trident's release
//! ([`super::shoot::release_bow`], [`super::shoot::release_trident`]); the crossbow only
//! reports on release (`useOnRelease`: the use ticks once more).

use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::bundle;
use super::consume;
use super::place_context::Hand;
use super::shoot;
use crate::living::{LivingCtx, LivingState};

/// The use duration of bows, crossbows, tridents, shields and spears (ticks).
pub const LONG_USE: i32 = 72000;

/// What kind of use a stack has (B32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseKind {
    /// A `consumable` (food, potions, ...; M10 D30).
    Consumable,
    /// `minecraft:bow`.
    Bow,
    /// `minecraft:crossbow`.
    Crossbow,
    /// `minecraft:trident`.
    Trident,
    /// A `blocks_attacks` item (shields).
    Shield,
    /// A `kinetic_weapon` (spears).
    Spear,
    /// `minecraft:spyglass`.
    Spyglass,
    /// `minecraft:goat_horn` (not started in M10b).
    GoatHorn,
    /// `minecraft:brush` (started by `useOn`, never by `use`).
    Brush,
    /// `minecraft:bundle` (its contents are thrown while it is used).
    Bundle,
    /// Nothing to use.
    None,
}

impl UseKind {
    /// `useOnRelease`: the use is meant to end with a release (the crossbow).
    pub const fn use_on_release(self) -> bool {
        matches!(self, Self::Crossbow)
    }
}

/// The use kind of `stack` (B32; see the module documentation for the order).
pub fn kind(stack: &ItemStack) -> UseKind {
    if stack.is_empty() {
        return UseKind::None;
    }
    match stack.item().name() {
        "minecraft:bow" => return UseKind::Bow,
        "minecraft:crossbow" => return UseKind::Crossbow,
        "minecraft:trident" => return UseKind::Trident,
        "minecraft:spyglass" => return UseKind::Spyglass,
        "minecraft:goat_horn" => return UseKind::GoatHorn,
        "minecraft:brush" => return UseKind::Brush,
        _ => {}
    }
    // Every bundle item has the bundle class, dyed ones included: its default
    // `bundle_contents` component says so, not the item name.
    if stack
        .defaults()
        .get(ComponentType::BUNDLE_CONTENTS)
        .is_some()
    {
        return UseKind::Bundle;
    }
    if consume::consumable(stack).is_some() {
        UseKind::Consumable
    } else if stack.has(ComponentType::BLOCKS_ATTACKS) {
        UseKind::Shield
    } else if stack.has(ComponentType::KINETIC_WEAPON) {
        UseKind::Spear
    } else {
        UseKind::None
    }
}

/// The use duration of `stack` in ticks (`getUseDuration`): 72000 for bows, crossbows,
/// tridents, shields and spears, a consumable's consume time, `None` for the rest (the
/// spyglass and the goat horn included: not started in M10b).
pub fn use_duration(stack: &ItemStack) -> Option<i32> {
    match kind(stack) {
        UseKind::Bow | UseKind::Crossbow | UseKind::Trident | UseKind::Shield | UseKind::Spear => {
            Some(LONG_USE)
        }
        UseKind::Consumable => consume::use_duration(stack),
        UseKind::Brush => Some(200),
        UseKind::Bundle => Some(bundle::USE_DURATION),
        UseKind::Spyglass | UseKind::GoatHorn | UseKind::None => None,
    }
}

/// Whether the item's class overrides `Item.use`, so the default consumable action never
/// runs for it: the items [`kind`] starts for their own use (a bow, a trident, a bundle, ...).
/// The instant classes (throwers, a fishing rod, a bucket, ...) are asked where they live.
pub fn overrides_default_use(stack: &ItemStack) -> bool {
    matches!(
        kind(stack),
        UseKind::Bow
            | UseKind::Crossbow
            | UseKind::Trident
            | UseKind::Spyglass
            | UseKind::GoatHorn
            | UseKind::Brush
            | UseKind::Bundle
    )
}

/// Whether a crossbow holds charged projectiles (`CrossbowItem.isCharged`).
pub fn is_charged(stack: &ItemStack) -> bool {
    matches!(
        stack.get(ComponentType::CHARGED_PROJECTILES),
        Some(ComponentValue::ChargedProjectiles(list)) if !list.is_empty()
    )
}

/// How a `use_item` on a used-over-time item went (B32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseStart {
    /// Not an item [`start`] starts (consumables, a charged crossbow, the rest): the other
    /// item rules go on.
    NotUsed,
    /// The use cannot start (`FAIL`: no ammunition, a trident about to break, Riptide out of
    /// water): nothing is sent.
    Refused,
    /// The use started (`startUsingItem`): the living flags with the next tracker pass and
    /// the used stack's `set_equipment` to the trackers.
    Started,
}

/// `Item.use` up to `startUsingItem` for `stack` in `hand` (B32; see the module
/// documentation).
pub fn start(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    hand: Hand,
    stack: &ItemStack,
) -> UseStart {
    let infinite = ctx.abilities().instabuild;
    let kind = kind(stack);
    let starts = match kind {
        UseKind::Bow => infinite || shoot::find_ammunition(ctx, stack).is_some(),
        UseKind::Crossbow => {
            if is_charged(stack) {
                return UseStart::NotUsed;
            }
            let loadable = infinite || shoot::find_ammunition(ctx, stack).is_some();
            if loadable {
                ctx.world().context().crossbow_sounds = crate::world::CrossbowSoundFlags::default();
            }
            loadable
        }
        UseKind::Trident => !shoot::trident_refused(ctx, stack),
        UseKind::Shield | UseKind::Spear | UseKind::Spyglass | UseKind::Bundle => true,
        UseKind::Consumable | UseKind::GoatHorn | UseKind::Brush | UseKind::None => {
            return UseStart::NotUsed;
        }
    };
    if !starts {
        return UseStart::Refused;
    }
    state
        .use_state
        .start(hand, stack.clone(), use_duration(stack).unwrap_or(LONG_USE));
    if kind == UseKind::Spear {
        crate::combat::spear::use_start(ctx, stack);
    }
    UseStart::Started
}

/// `ItemStack.onUseTick` of the stack in use, `remaining` ticks before the countdown (B32):
/// the consumable's sounds for any stack carrying one, then the kinetic weapon's hits when
/// the stack has one, else the item's own per-tick work (the crossbow's charge, the brush,
/// the bundle's throws).
pub fn on_use_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    // `Consumable.shouldEmitParticlesAndSounds` runs before the item's own tick and is not
    // exclusive with it.
    consume::on_use_tick(state, ctx, stack);
    // `if (kineticWeapon != null && !level.isClientSide()) ... else getItem().onUseTick(...)`.
    if stack.has(ComponentType::KINETIC_WEAPON) {
        crate::combat::spear::kinetic_tick(state, ctx, stack, remaining);
        return;
    }
    match kind(stack) {
        UseKind::Consumable => {}
        UseKind::Crossbow => shoot::crossbow_use_tick(state, ctx, stack, remaining),
        UseKind::Brush => crate::block_entity::brushable::on_use_tick(state, ctx, stack, remaining),
        UseKind::Bundle => bundle::on_use_tick(state, ctx, stack, remaining),
        _ => {}
    }
}

/// `Item.releaseUsing` of the stack in use with `remaining` ticks left (B32): the bow shoots,
/// the trident is thrown; the others do nothing.
pub fn release_using(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    match kind(stack) {
        UseKind::Bow => shoot::release_bow(state, ctx, stack, remaining),
        UseKind::Trident => shoot::release_trident(state, ctx, stack, remaining),
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::ItemId;

    use super::*;

    fn stack(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    /// B32: the classification and the durations.
    #[test]
    fn use_kinds_and_durations() {
        let cases = [
            ("minecraft:bow", UseKind::Bow, Some(LONG_USE)),
            ("minecraft:crossbow", UseKind::Crossbow, Some(LONG_USE)),
            ("minecraft:trident", UseKind::Trident, Some(LONG_USE)),
            ("minecraft:shield", UseKind::Shield, Some(LONG_USE)),
            ("minecraft:iron_spear", UseKind::Spear, Some(LONG_USE)),
            ("minecraft:spyglass", UseKind::Spyglass, None),
            ("minecraft:goat_horn", UseKind::GoatHorn, None),
            ("minecraft:bread", UseKind::Consumable, Some(32)),
            ("minecraft:stone", UseKind::None, None),
        ];
        for (name, expected, duration) in cases {
            let item = stack(name);
            assert_eq!(kind(&item), expected, "{name}");
            assert_eq!(use_duration(&item), duration, "{name}");
        }
        // A dyed bundle is a bundle item too: its default components say so, not its name.
        let red = stack("minecraft:red_bundle");
        assert_eq!(kind(&red), UseKind::Bundle);
        assert_eq!(
            use_duration(&red),
            Some(crate::interaction::bundle::USE_DURATION)
        );
        assert_eq!(kind(&ItemStack::EMPTY), UseKind::None);
        assert!(!is_charged(&stack("minecraft:crossbow")));
        assert!(UseKind::Crossbow.use_on_release());
        assert!(!UseKind::Bow.use_on_release());
    }
}
