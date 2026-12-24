//! Weapons and throwers (M10b design B33–B36; PJ §1.10; X1 S2, S5, S6, S10, S12, S14): the
//! instant throwers (snowball, egg, ender pearl, experience bottle, splash and lingering
//! potions, wind charge), a charged crossbow's shot, fireworks used on a block or while
//! gliding, the bow's and the trident's release, the crossbow's charge and the ammunition
//! search.
//!
//! The item-use dispatch ([`super::item_use`]) and `use_item_with` / `item_use_on`
//! ([`super::use_on`]) call in here. The parts live in `shoot/`:
//!
//! * `ammo`: `Player.getProjectile` ([`find_ammunition`]: off hand, main hand, the inventory
//!   in slot order, a creative player's arrow) and `ProjectileWeaponItem.draw` / `useAmmo`
//!   (Multishot's extra copies forced infinite; Infinity's `ammo_use` 0 for `minecraft:arrow`;
//!   an infinite draw is a one-item copy with `intangible_projectile`).
//! * `bow`: `BowItem.releaseUsing` ([`release_bow`]): power `(t² + 2t) / 3` with `t / 20`,
//!   capped at 1 and refused below 0.1, the arrows from the rotation at `power × 3` with
//!   uncertainty 1 (crit at full power), one durability per arrow, then `entity.arrow.shoot`
//!   (PLAYERS, 1, `1 / (r × 0.4 + 1.2) + power × 0.5`, the level random) after the arrows
//!   (X1 S5: `add_entity` then the sound).
//! * `crossbow`: the charge ([`crossbow_use_tick`]: `floor((1.25 + crossbow_charge_time) ×
//!   20)` ticks; the start and middle sounds behind the server's one pair of flags, X1 S10;
//!   at full charge the ammunition is drawn into `charged_projectiles` and the end sound
//!   plays) and the shot of a charged crossbow ([`use_item`]: 3.15 for arrows, 1.6 when a
//!   firework is loaded; `item.crossbow.shoot` **before** each projectile; Multishot's angles
//!   0, −10°, +10° around the shooter's up vector; arrows crit with the crossbow hit sound,
//!   fireworks at eye − 0.15 shot at an angle; durability 1 per arrow, 3 per firework).
//! * `trident`: the start refusal ([`trident_refused`]), the release ([`release_trident`]:
//!   at least 10 use ticks; the throw at 2.5 from the rotation, the stack leaving the hand,
//!   `sound_entity item.trident.throw` before the trident's bundle, X1 S14; Riptide in water
//!   or rain: living flag bit 4 for 20 ticks and `sound_entity item.trident.riptide_<n>` on
//!   the player, no entity) and the spin's hits ([`spin_attack_tick`]).
//! * `throwers`: the instant throwers, fireworks used on a block ([`use_on`]) and while
//!   gliding (B30).
//!
//! The thrown and shot projectiles start where vanilla's constructors put them: arrows,
//! tridents and thrown items at `(x, eye − 0.1f, z)` of the shooter, the wind charge at the
//! eye, a crossbow's firework at `eye − 0.15f`. Every sound goes to the entity outbox in
//! Paper's order relative to the `Spawned` events.
//!
//! The thrower's `use_cooldown` (pearl 20, wind charge 10) is not applied here: vanilla's
//! `ItemStack.use` applies it after a successful use of an item without use time
//! (`applyAfterUseComponentSideEffects`), which the application does after sending the use's
//! entity events (X1 S2: `add_entity`, the sound, the cooldown, the slot).

mod ammo;
mod bow;
mod crossbow;
mod fishing;
mod throwers;
mod trident;

#[cfg(test)]
mod tests;

use plank_items::ItemStack;
use plank_types::Vec3;

pub use self::ammo::find_ammunition;
pub use self::bow::power_for_time;
pub use self::crossbow::charge_duration;
pub use self::trident::{RIPTIDE_TICKS, SPIN_ATTACK_DAMAGE, SPIN_FLAG};
use super::place_context::{Hand, Hit, Placer};
use super::use_on::{ItemUse, UseContext, UseOutcome};
use crate::entity::events::EntityEvent;
use crate::entity::projectile::shoot::Shooter;
use crate::entity::projectile::{Projectile, ProjectileKind};
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef, types};
use crate::living::{LivingCtx, LivingState};
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// What a throw in the air reads about the thrower beyond the [`super::place_context::Placer`]
/// (`shootFromRotation` adds the known movement, B11; a firework attaches only while
/// gliding, B30). The application fills it in [`ItemUse::shooter`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShooterMotion {
    /// The known movement (the last accepted move delta).
    pub known_movement: Vec3,
    /// On the ground.
    pub on_ground: bool,
    /// Gliding (`isFallFlying`).
    pub fall_flying: bool,
    /// Half the thrower's bounding-box height (`getY(0.5)` of an ender-eye throw: the
    /// eye spawns at the thrower's feet plus half its height).
    pub half_height: f64,
}

/// A standing player's half height: the float 1.8 widened and halved (`getY(0.5)`).
pub const DEFAULT_HALF_HEIGHT: f64 = 0.899_999_976_158_142_1;

impl Default for ShooterMotion {
    fn default() -> Self {
        Self {
            known_movement: Vec3::ZERO,
            on_ground: false,
            fall_flying: false,
            half_height: DEFAULT_HALF_HEIGHT,
        }
    }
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

/// Whether the item's class overrides `Item.use` with one of the shooter uses: the instant
/// throwers, a charged crossbow's shot, a firework, a fishing rod. The default consumable
/// action never runs for them.
pub fn overrides_default_use(stack: &ItemStack) -> bool {
    matches!(
        stack.item().name(),
        "minecraft:crossbow" | "minecraft:fishing_rod" | "minecraft:firework_rocket"
    ) || throwers::is_thrower(stack.item().name())
}

/// `Item.use` of the shooter items used in the air (B35, B34, B30): the instant throwers, a
/// charged crossbow's shot and a firework while gliding; `stack` is the stack in `hand`,
/// changed in place. `None` when `stack` is none of them, or a firework while not gliding
/// (the other item rules go on).
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    item_use: &mut ItemUse,
) -> Option<UseOutcome> {
    let archer = Archer::of_placer(context.placer, &item_use.shooter);
    match stack.item().name() {
        "minecraft:crossbow" => crossbow::use_charged(world, &archer, context, hand, stack),
        "minecraft:ender_eye" => super::ender_eye::use_in_air(
            world,
            &archer,
            context,
            stack,
            item_use.range,
            item_use.shooter.half_height,
        ),
        "minecraft:fishing_rod" => Some(fishing::use_rod(world, context, hand, stack, item_use)),
        "minecraft:firework_rocket" => {
            throwers::firework_while_gliding(world, &archer, item_use.shooter.fall_flying, stack)
        }
        _ => throwers::throw(world, &archer, context, stack),
    }
}

/// `FireworkRocketItem.useOn` (B30): a rocket at the click + 0.15 × the face normal, owner the
/// player, consumed unless the player has infinite materials (Paper). `None` when `stack` is
/// not a firework rocket.
///
/// Vanilla passes (`PASS`) while the player glides ([`UseContext::fall_flying`]), so the
/// `use_item` that follows attaches the rocket.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    if context.fall_flying {
        return None;
    }
    throwers::firework_on_block(world, context.placer, stack, hit)
}

/// Whether a trident use is refused at its start (B36): about to break
/// (`isTooDamagedToUse`), or Riptide out of water and rain.
pub fn trident_refused(ctx: &mut dyn LivingCtx, stack: &ItemStack) -> bool {
    trident::refused(ctx, stack)
}

/// `BowItem.releaseUsing` (B33): the power from `72000 − remaining` use ticks (refused below
/// 0.1), the arrows (Multishot), durability, then `entity.arrow.shoot`.
pub fn release_bow(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    bow::release(state, ctx, stack, remaining);
}

/// `CrossbowItem.onUseTick` (B34): the charge's sounds with the server's shared flags
/// ([`crate::world::WorldContext::crossbow_sounds`]) and, at full charge, the loading of
/// `charged_projectiles` and the end sound.
pub fn crossbow_use_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    crossbow::use_tick(state, ctx, stack, remaining);
}

/// The Riptide spin after a player's travel (B36, `LivingEntity.checkAutoSpinAttack` in
/// `aiStep`): while [`LivingState::spin_attack_ticks`] runs, one tick is counted off and the
/// first living entity in `swept` (the box before and after the travel) is returned, which
/// ends the spin. The caller attacks it with the spin's trident still the weapon, then calls
/// [`finish_spin`]. A horizontal collision with nothing at all in the box ends the spin too,
/// and a spin that ends without a hit clears living flag bit 4 here.
pub fn spin_attack_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    swept: &plank_data::shapes::Aabb,
    horizontal_collision: bool,
) -> Option<crate::entity::EntityRef> {
    trident::spin_attack_tick(state, ctx, swept, horizontal_collision)
}

/// Clears a spin that has no ticks left (see [`spin_attack_tick`]).
pub fn finish_spin(state: &mut LivingState) {
    trident::finish_spin(state);
}

/// `TridentItem.releaseUsing` (B36): after at least 10 use ticks, the throw (or Riptide in
/// water or rain), `sound_entity` before the trident's bundle.
pub fn release_trident(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    trident::release(state, ctx, stack, remaining);
}

// =============================================================================================
// Shared parts
// =============================================================================================

/// The shooter as a shot reads it (a player: the [`LivingCtx`] of a release or a use tick, or
/// the [`Placer`] of a `use_item`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Archer {
    /// The entity id.
    pub entity_id: i32,
    /// The UUID (the projectiles' owner).
    pub uuid: u128,
    /// Feet position (sound positions; x and z of the spawn points).
    pub feet: Vec3,
    /// Eye position.
    pub eyes: Vec3,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// The known movement.
    pub known_movement: Vec3,
    /// On the ground.
    pub on_ground: bool,
    /// `hasInfiniteMaterials` (creative).
    pub infinite: bool,
    /// A mob shooting (M11c1 SK: `CrossbowAttackMob`): its arrows cannot be picked up and its
    /// shots aim at its target.
    pub mob: bool,
}

impl Archer {
    /// The player of a living context.
    pub(crate) fn of_ctx(ctx: &dyn LivingCtx) -> Self {
        Self {
            entity_id: ctx.entity_id(),
            uuid: ctx.uuid(),
            feet: ctx.position(),
            eyes: ctx.eye_position(),
            yaw: ctx.yaw(),
            pitch: ctx.pitch(),
            known_movement: ctx.known_movement(),
            on_ground: ctx.on_ground(),
            infinite: ctx.abilities().instabuild,
            mob: false,
        }
    }

    /// The player of a `use_item`.
    pub(crate) fn of_placer(placer: &Placer, motion: &ShooterMotion) -> Self {
        Self {
            entity_id: placer.entity_id,
            uuid: placer.uuid,
            feet: placer.feet,
            eyes: placer.eyes,
            yaw: placer.yaw,
            pitch: placer.pitch,
            known_movement: motion.known_movement,
            on_ground: motion.on_ground,
            infinite: placer.infinite_materials(),
            mob: false,
        }
    }

    /// What `shootFromRotation` reads.
    pub(crate) fn shooter(&self) -> Shooter {
        Shooter {
            entity: if self.mob {
                EntityRef::Stored(self.entity_id)
            } else {
                EntityRef::Player(self.entity_id)
            },
            uuid: self.uuid,
            eyes: self.eyes,
            yaw: self.yaw,
            pitch: self.pitch,
            known_movement: self.known_movement,
            on_ground: self.on_ground,
        }
    }

    /// `(x, eyeY − offset, z)`: where vanilla's constructors put a shot projectile (`offset`
    /// a float widened: 0.1f for arrows, tridents and thrown items, 0.15f for a crossbow's
    /// firework, 0 for the wind charge).
    pub(crate) fn spawn_point(&self, offset: f32) -> Vec3 {
        Vec3::new(self.feet.x, self.eyes.y - f64::from(offset), self.feet.z)
    }
}

/// `CrossbowItem.getChargeDuration(stack)` (M11c1: the mob crossbow).
pub fn crossbow_charge_duration(stack: &ItemStack) -> i32 {
    crossbow::charge_duration(stack)
}

/// A mob's crossbow shot (M11c1 SK, [`crate::entity::mob::crossbow`]): see
/// `crossbow::perform_mob_shooting`. Whether the crossbow broke.
pub(crate) fn perform_mob_crossbow(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    weapon: &mut ItemStack,
    shot: (f32, f32),
    target: Option<Vec3>,
    source: crate::world::events::SoundSource,
) -> bool {
    crossbow::perform_mob_shooting(world, archer, weapon, shot, target, source)
}

/// The offset below the eyes of arrows, tridents and thrown items (`getEyeY() - 0.1F`).
pub(crate) const EYE_OFFSET: f32 = 0.1;

/// A fresh record of the projectile type `name` at `pos` owned by `owner` (not added yet): a
/// new id, the UUID from the entity random (`Mth.createInsecureUUID`), the type's box and
/// vanilla's field defaults. `None` for a type the data does not know.
pub(crate) fn fresh_projectile(
    world: &mut dyn BlockWorld,
    name: &str,
    pos: Vec3,
    owner: u128,
) -> Option<Entity> {
    let type_id = types::type_id(name)?;
    let info = types::info(type_id)?;
    let mut projectile = Projectile::for_type(name)?;
    projectile.common.owner = Some(owner);
    let id = world.context().entity_ids.next();
    let uuid = insecure_uuid(&mut world.context().entity_random);
    let base = EntityBase::new(id, uuid, type_id, pos, info.width, info.height);
    Some(Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    })
}

/// The kind fields of a fresh projectile record.
pub(crate) fn kind_mut(entity: &mut Entity) -> Option<&mut ProjectileKind> {
    match &mut entity.kind {
        EntityKind::Projectile(projectile) => Some(&mut projectile.kind),
        _ => None,
    }
}

/// `level.playSound(null, x, y, z, sound, source, volume, pitch)`: heard by every player in
/// range, the shooter included, at its place in the entity outbox.
pub(crate) fn sound_at(
    world: &mut dyn BlockWorld,
    name: &str,
    source: SoundSource,
    pos: Vec3,
    volume: f32,
    pitch: f32,
) {
    if let Some(sound) = crate::blocks::sign::sound_id(name) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source,
            pos,
            volume,
            pitch,
            except: None,
        });
    }
}

/// `level.playSound(null, entity, sound, PLAYERS, volume, pitch)`: `sound_entity` following
/// `entity` (a record or a player), heard by every player in range.
pub(crate) fn sound_on_entity(
    world: &mut dyn BlockWorld,
    name: &str,
    entity: i32,
    volume: f32,
    pitch: f32,
) {
    if let Some(sound) = crate::blocks::sign::sound_id(name) {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source: SoundSource::Players,
                entity,
                volume,
                pitch,
                except: None,
            });
    }
}

/// The level of the enchantment `key` on `stack` (0 without it).
pub(crate) fn enchantment_level(stack: &ItemStack, key: &str) -> i32 {
    crate::enchant::item_enchantments(stack)
        .iter()
        .find(|(enchantment, _)| enchantment.key == key)
        .map_or(0, |(_, level)| *level)
}

/// An unfiltered value component (`crossbow_charge_time`, `trident_spin_attack_strength`)
/// over every enchantment of `stack`, from `value` (`modifyUnfilteredValue`; these are plain
/// adds that draw nothing).
pub(crate) fn unfiltered_value(stack: &ItemStack, component: &str, value: f32) -> f32 {
    let mut random = JavaRandom::new(0);
    crate::enchant::item_enchantments(stack)
        .iter()
        .fold(value, |value, (enchantment, level)| {
            enchantment
                .unfiltered(component)
                .map_or(value, |effect| effect.process(*level, &mut random, value))
        })
}
