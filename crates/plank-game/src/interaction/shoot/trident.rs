//! Tridents (M10b design B36; X1 S14): the start refusal, the throw, Riptide and its spin.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::bow::store_weapon;
use super::{Archer, EYE_OFFSET, enchantment_level, fresh_projectile, kind_mut, sound_on_entity};
use crate::entity::index::IndexEntry;
use crate::entity::physics::collide::floor;
use crate::entity::projectile::shoot::{shoot_from_rotation, spawn_projectile};
use crate::entity::projectile::{Pickup, ProjectileKind};
use crate::entity::static_entity::armor_stand;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::item_use::LONG_USE;
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::inventory::durability::is_damageable;
use crate::living::{LivingCtx, LivingEvent, LivingState};
use crate::world::BlockWorld;

/// The fewest use ticks a trident is released after (`TridentItem.THROW_THRESHOLD_TIME`).
const THROW_THRESHOLD: i32 = 10;
/// The throw's power (`SHOOT_POWER`).
const THROW_POWER: f32 = 2.5;
/// The throw sound without Riptide.
const THROW_SOUND: &str = "minecraft:item.trident.throw";
/// The spin's length in ticks (`startAutoSpinAttack(20, …)`).
pub const RIPTIDE_TICKS: i32 = 20;
/// The spin's damage (`startAutoSpinAttack(…, 8.0F, …)`).
pub const SPIN_ATTACK_DAMAGE: f32 = 8.0;
/// Living flag bit 4: the auto spin attack (`LIVING_ENTITY_FLAG_SPIN_ATTACK`).
pub const SPIN_FLAG: u8 = 4;
/// A player's standing height (the top of the box `isInRain` also checks).
const PLAYER_HEIGHT: f64 = 1.8;

/// `TridentItem.isTooDamagedToUse`: one point from breaking.
fn too_damaged(stack: &ItemStack) -> bool {
    stack
        .max_damage()
        .is_some_and(|max| stack.damage() >= max - 1)
}

/// `EnchantmentHelper.getTridentSpinAttackStrength` (Riptide: 1.5 + 0.75 per level above
/// the first; 0 without it).
fn spin_strength(stack: &ItemStack) -> f32 {
    super::unfiltered_value(stack, "trident_spin_attack_strength", 0.0)
}

/// `Entity.isInWaterOrRain`: in water, or rain at the feet's block or the box top's block.
fn in_water_or_rain(ctx: &mut dyn LivingCtx) -> bool {
    if ctx.in_water() {
        return true;
    }
    let feet = ctx.position();
    let (x, z) = (floor(feet.x), floor(feet.z));
    let world = ctx.world().as_dyn();
    crate::world::weather::is_raining_at(world, BlockPos::new(x, floor(feet.y), z))
        || crate::world::weather::is_raining_at(
            world,
            BlockPos::new(x, floor(feet.y + PLAYER_HEIGHT), z),
        )
}

/// See [`super::trident_refused`].
pub(super) fn refused(ctx: &mut dyn LivingCtx, stack: &ItemStack) -> bool {
    too_damaged(stack) || (spin_strength(stack) > 0.0 && !in_water_or_rain(ctx))
}

/// The sound of a release (`pickHighestLevel(stack, trident_sound)`, which the enchantment
/// registry keeps opaque): Riptide `n` plays `item.trident.riptide_<n>` (capped at 3), a
/// trident without it `item.trident.throw`.
fn release_sound(stack: &ItemStack) -> String {
    let riptide = enchantment_level(stack, "minecraft:riptide");
    if riptide > 0 {
        format!("minecraft:item.trident.riptide_{}", riptide.min(3))
    } else {
        THROW_SOUND.to_owned()
    }
}

/// `ItemStack.hurtWithoutBreaking(1, player)`: one point through Unbreaking (the level
/// random), never past `max − 1`; spared with infinite materials.
fn hurt_without_breaking(stack: &mut ItemStack, infinite: bool, world: &mut dyn BlockWorld) {
    if !is_damageable(stack) || infinite {
        return;
    }
    let mut random = world.context().random.clone();
    let change = crate::enchant::process_item_value(
        "item_damage",
        stack,
        stack,
        1,
        &mut crate::enchant::value::SourceRandom(&mut random),
    );
    world.context().random = random;
    if change == 0 {
        return;
    }
    let max = stack.max_damage().unwrap_or(0);
    let damage = stack.damage().saturating_add(change).min(max - 1);
    stack.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(damage),
    );
}

/// `TridentItem.releaseUsing` (see [`super::release_trident`]): a player after at least 10
/// use ticks, not refused (Riptide out of water and rain, about to break); one point of
/// durability; without Riptide the throw (one item leaves the hand unless the player has
/// infinite materials; the trident at `(x, eye − 0.1f, z)`, shot from the rotation at 2.5
/// with uncertainty 1, `CREATIVE_ONLY` for infinite materials, `ALLOWED` otherwise;
/// `sound_entity` of the throw sound on the trident **after** its bundle: vanilla spawns the
/// trident and then plays the sound, and the player-shot suite sees the same on Paper); with
/// Riptide the spin (20 ticks, living flag bit 4) and `sound_entity` of
/// `item.trident.riptide_<n>` on the player, no entity. The Riptide push and the lift off the
/// ground are the client's.
pub(super) fn release(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    if !ctx.is_player() || LONG_USE - remaining < THROW_THRESHOLD {
        return;
    }
    let spin = spin_strength(stack);
    if (spin > 0.0 && !in_water_or_rain(ctx)) || too_damaged(stack) {
        return;
    }
    let sound = release_sound(stack);
    let archer = Archer::of_ctx(ctx);
    // `TridentItem.releaseUsing`: the item's use, before the Riptide branch.
    ctx.world().context().award.award(
        archer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    let slot = state.use_state.slot();
    let mut weapon = stack.clone();
    hurt_without_breaking(&mut weapon, archer.infinite, ctx.world());
    if spin > 0.0 {
        state.spin_attack_ticks = RIPTIDE_TICKS;
        state.spin_attack_item = weapon.clone();
        // `startAutoSpinAttack` shakes the shoulders off.
        if ctx.has_shoulder_entities() {
            ctx.events().push(LivingEvent::ReleaseShoulders);
        }
        state.use_state.flags |= SPIN_FLAG;
        // `player.push(xd, yd, zd)`: the look scaled to the spin strength.
        let push = riptide_push(archer.yaw, archer.pitch, spin);
        let motion = ctx.motion();
        ctx.set_motion(Vec3::new(
            motion.x + push.x,
            motion.y + push.y,
            motion.z + push.z,
        ));
        sound_on_entity(ctx.world(), &sound, archer.entity_id, 1.0, 1.0);
        store_weapon(state, ctx, slot, weapon, false);
        return;
    }
    let thrown = if archer.infinite {
        weapon.copy_with_count(1)
    } else {
        weapon.split(1)
    };
    store_weapon(state, ctx, slot, weapon, false);
    let world = ctx.world();
    let Some(mut entity) = fresh_projectile(
        world,
        "minecraft:trident",
        archer.spawn_point(EYE_OFFSET),
        archer.uuid,
    ) else {
        return;
    };
    if let Some(ProjectileKind::Trident(trident)) = kind_mut(&mut entity) {
        // `AbstractArrow`'s constructor: the pickup stack loses `intangible_projectile`,
        // which makes the pickup creative-only.
        let mut item = thrown.clone();
        let intangible = item.has(plank_items::ComponentType::INTANGIBLE_PROJECTILE);
        item.remove(plank_items::ComponentType::INTANGIBLE_PROJECTILE);
        trident.arrow.item = item;
        trident.foil_from_item = true;
        // `setOwner`: a player owner turns the constructor's disallowed pickup into an
        // allowed one (a creative-only pickup stays).
        let mut pickup = if intangible {
            Pickup::CreativeOnly
        } else {
            Pickup::Allowed
        };
        // `TridentItem.releaseUsing`: a player with infinite materials overrides it again.
        if archer.infinite {
            pickup = Pickup::CreativeOnly;
        }
        trident.arrow.pickup = pickup;
    }
    shoot_from_rotation(
        &mut entity.base,
        &mut world.context().entity_random,
        &archer.shooter(),
        archer.pitch,
        archer.yaw,
        0.0,
        THROW_POWER,
        1.0,
    );
    let id = spawn_projectile(world, entity, None, Some(&thrown));
    sound_on_entity(world, &sound, id, 1.0, 1.0);
}

/// The Riptide push: the unit look (`Mth.sin`/`cos` of the rotation in floats) times
/// `strength / length`, each component a float product widened.
fn riptide_push(yaw: f32, pitch: f32, strength: f32) -> Vec3 {
    let radians = std::f32::consts::PI / 180.0;
    let (sin_yaw, cos_yaw) = (
        mth_sin(f64::from(yaw * radians)),
        mth_cos(f64::from(yaw * radians)),
    );
    let (sin_pitch, cos_pitch) = (
        mth_sin(f64::from(pitch * radians)),
        mth_cos(f64::from(pitch * radians)),
    );
    let x = -sin_yaw * cos_pitch;
    let y = -sin_pitch;
    let z = cos_yaw * cos_pitch;
    let length = (x * x + y * y + z * z).sqrt();
    Vec3::new(
        f64::from(x * (strength / length)),
        f64::from(y * (strength / length)),
        f64::from(z * (strength / length)),
    )
}

/// See [`super::spin_attack_tick`].
pub(super) fn spin_attack_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    swept: &Aabb,
    horizontal_collision: bool,
) -> Option<EntityRef> {
    if state.spin_attack_ticks <= 0 {
        return None;
    }
    state.spin_attack_ticks -= 1;
    let own = ctx.entity_id();
    let world = ctx.world();
    let players = world.players();
    // `getEntities(this, box)`: everything but the spinner and spectators, in query order.
    let found = world
        .context_ref()
        .entities
        .query(swept, |entry| match entry {
            IndexEntry::Player(id) => {
                id != own && !players.iter().any(|p| p.entity_id == id && p.spectator)
            }
            IndexEntry::Entity(_) => true,
        });
    let living = found.iter().find_map(|entry| match *entry {
        IndexEntry::Player(id) => Some(EntityRef::Player(id)),
        IndexEntry::Entity(id) => world
            .context_ref()
            .entities
            .get(id)
            .filter(|e| matches!(e.kind, EntityKind::Mob(_)) || armor_stand::is_armor_stand(e))
            .map(|_| EntityRef::Stored(id)),
    });
    if living.is_some() {
        state.spin_attack_ticks = 0;
        return living;
    }
    // A wall only ends a spin that met nothing at all.
    if found.is_empty() && horizontal_collision {
        state.spin_attack_ticks = 0;
    }
    finish_spin(state);
    None
}

/// The end of `checkAutoSpinAttack`: a spin with no ticks left clears living flag bit 4 and
/// gives the trident up as the weapon.
pub(super) fn finish_spin(state: &mut LivingState) {
    if state.spin_attack_ticks <= 0 {
        state.use_state.flags &= !SPIN_FLAG;
        state.spin_attack_item = ItemStack::EMPTY;
    }
}
