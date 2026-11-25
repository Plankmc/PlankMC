//! Weapons and throwers (M10b design B33–B36; PJ §1.10; X1 S2, S5, S6, S10, S12, S14): the
//! instant throwers (snowball, egg, ender pearl, experience bottle, splash and lingering
//! potions, wind charge), a charged crossbow's shot, fireworks used on a block or while
//! gliding, the bow's and the trident's release, the crossbow's charge and the ammunition
//! search.
//!
//! The item-use dispatch ([`super::item_use`]) and `use_item_with` / `item_use_on`
//! ([`super::use_on`]) call in here.
//!
//! **Stubs (W1a):** every entry point does nothing ([`use_item`] and [`use_on`] return `None`,
//! so the other item rules go on as in M10; [`find_ammunition`] finds nothing;
//! [`trident_refused`] refuses nothing; [`spin_attack_tick`] only counts down). PW (W3) fills
//! them (with `shoot/{bow,crossbow,trident,throwers,ammo}.rs`).

use plank_items::ItemStack;
use plank_types::Vec3;

use super::place_context::{Hand, Hit};
use super::use_on::{ItemUse, UseContext, UseOutcome};
use crate::living::{LivingCtx, LivingState};
use crate::world::BlockWorld;

/// What a throw in the air reads about the thrower beyond the [`super::place_context::Placer`]
/// (`shootFromRotation` adds the known movement, B11; a firework attaches only while
/// gliding, B30). The application fills it in [`ItemUse::shooter`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ShooterMotion {
    /// The known movement (the last accepted move delta).
    pub known_movement: Vec3,
    /// On the ground.
    pub on_ground: bool,
    /// Gliding (`isFallFlying`).
    pub fall_flying: bool,
}

/// Where the ammunition a weapon uses comes from (`Player.getProjectile`, B33): the off hand,
/// the main hand, an inventory slot (0–35, [`LivingCtx::inventory_item`]), or the arrow a
/// creative player gets when none is found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmmoSource {
    /// The off hand.
    OffHand,
    /// The main hand.
    MainHand,
    /// An inventory slot.
    Inventory(usize),
    /// A creative player's free arrow.
    Creative,
}

/// `Item.use` of the shooter items used in the air (B35, B34, B30): the instant throwers, a
/// charged crossbow's shot and a firework while gliding; `stack` is the stack in `hand`,
/// changed in place. `None` when `stack` is none of them (the other item rules go on).
///
/// Stub (W1a): `None`; PW fills it.
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    item_use: &mut ItemUse,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, item_use);
    None
}

/// `FireworkRocketItem.useOn` (B30): a rocket at the click + 0.15 × the face normal, owner the
/// player, consumed unless the player has infinite materials (Paper). `None` when `stack` is
/// not a firework rocket.
///
/// Stub (W1a): `None`; PW fills it.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, hit);
    None
}

/// `Player.getProjectile(weapon)` (B33): the first stack the weapon accepts in the off hand,
/// the main hand, then the inventory in slot order; a creative player's arrow when none.
///
/// Stub (W1a): `None`; PW fills it.
pub fn find_ammunition(ctx: &dyn LivingCtx, weapon: &ItemStack) -> Option<AmmoSource> {
    let _ = (ctx, weapon);
    None
}

/// Whether a trident use is refused at its start (B36): about to break
/// (`isTooDamagedToUse`), or Riptide out of water and rain.
///
/// Stub (W1a): `false`; PW fills it.
pub fn trident_refused(ctx: &mut dyn LivingCtx, stack: &ItemStack) -> bool {
    let _ = (ctx, stack);
    false
}

/// `BowItem.releaseUsing` (B33): the power from `72000 − remaining` use ticks (refused below
/// 0.1), the arrows (Multishot), durability, then `entity.arrow.shoot`.
///
/// Stub (W1a): nothing; PW fills it.
pub fn release_bow(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    let _ = (state, ctx, stack, remaining);
}

/// `CrossbowItem.onUseTick` (B34): the charge's sounds with the server's shared flags
/// ([`crate::world::WorldContext::crossbow_sounds`]) and, at full charge, the loading of
/// `charged_projectiles` and the end sound.
///
/// Stub (W1a): nothing; PW fills it.
pub fn crossbow_use_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    let _ = (state, ctx, stack, remaining);
}

/// The Riptide spin in the player living tick (B36, `LivingEntity.checkAutoSpinAttack` in
/// `aiStep`): while [`LivingState::spin_attack_ticks`] runs, the first player whose box the
/// spinning player's box touches is hurt with the trident's attack damage; the countdown, and
/// the end of the spin (living flag bit 4 and pose 4 cleared).
///
/// Stub (W1a): the countdown only; PW fills the hits and the flags.
pub fn spin_attack_tick(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    let _ = ctx;
    if state.spin_attack_ticks > 0 {
        state.spin_attack_ticks -= 1;
    }
}

/// `TridentItem.releaseUsing` (B36): after at least 10 use ticks, the throw (or Riptide in
/// water or rain), `sound_entity` before the trident's bundle.
///
/// Stub (W1a): nothing; PW fills it.
pub fn release_trident(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    let _ = (state, ctx, stack, remaining);
}
