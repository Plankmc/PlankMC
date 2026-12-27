//! The projectile codecs (M10b design B14; PJ §1.5–§1.9): vanilla's keys in vanilla's order
//! per kind after the common keys (`crate::entity::nbt` writes those and routes the 13
//! projectile types here):
//!
//! * `Projectile`: `Owner` (int-array UUID), `LeftOwner` (only when true), `HasBeenShot`,
//!   `can_break` (kept as stored);
//! * arrows, spectral arrows and tridents (`AbstractArrow`, in its write order): `life`
//!   (short), `inBlockState` (the block state codec, only when stuck), `shake` (byte),
//!   `inGround`, `pickup` (byte 0/1/2), `damage` (double; a trident's default 8.0, Paper),
//!   `crit`, `PierceLevel` (byte), `SoundEvent`, `item`, `weapon` (only when shot from one);
//!   spectral arrows then `Duration`, tridents `DealtDamage`;
//! * thrown items (`ThrowableItemProjectile`): `Item`; the eye of ender (no `Projectile`
//!   common keys at all, its own `Item` only);
//! * hurting projectiles: `acceleration_power` (double); fireballs then `Item`, large fireballs
//!   then `ExplosionPower` (byte);
//! * firework rockets: `Life`, `LifeTime`, `FireworksItem`, `ShotAtAngle`, Paper's
//!   `SpawningEntity` (only when set).
//!
//! Unknown keys (`Paper.Origin`, `Paper.SpawnReason`, ...) are kept by the common codec. A
//! stack that cannot be written (empty) is left out, as vanilla's codec error leaves it.
//! Reading follows vanilla's defaults: a missing or unreadable stack is the kind's default item.
//! Synched data (the arrows' flags, the stacks' data values) is the trackers' view (PX), not
//! set here.

use plank_data::registry::full_name;
use plank_items::ItemStack;
use plank_nbt::Compound;

use super::{
    ArrowState, DragonFireballState, Fireball, FireworkState, HurtingState, ItemProjectile,
    PROJECTILE_TYPES, Pickup, Projectile, ProjectileCommon, ProjectileKind, SPECTRAL_DURATION,
    TRIDENT_DAMAGE, TridentState,
};
use crate::entity::item::uuid_tag;
use crate::entity::nbt::{read_state_tag, state_tag};
use crate::entity::{Entity, EntityKind};

/// `Projectile`'s keys.
const COMMON_KEYS: &[&str] = &["Owner", "LeftOwner", "HasBeenShot", "can_break"];
/// `AbstractArrow`'s keys.
const ARROW_KEYS: &[&str] = &[
    "life",
    "inBlockState",
    "shake",
    "inGround",
    "pickup",
    "damage",
    "crit",
    "PierceLevel",
    "SoundEvent",
    "item",
    "weapon",
];
/// The extra keys of the kinds.
const SPECTRAL_KEYS: &[&str] = &["Duration"];
const TRIDENT_KEYS: &[&str] = &["DealtDamage"];
const ITEM_KEYS: &[&str] = &["Item"];
const HURTING_KEYS: &[&str] = &["acceleration_power"];
const FIREBALL_KEYS: &[&str] = &["acceleration_power", "Item"];
const LARGE_FIREBALL_KEYS: &[&str] = &["acceleration_power", "Item", "ExplosionPower"];
const FIREWORK_KEYS: &[&str] = &[
    "Life",
    "LifeTime",
    "FireworksItem",
    "ShotAtAngle",
    "SpawningEntity",
];

/// The default hit-ground sound of arrows (`getDefaultHitGroundSoundEvent`).
pub const ARROW_HIT_SOUND: &str = "minecraft:entity.arrow.hit";
/// The default hit-ground sound of tridents.
pub const TRIDENT_HIT_GROUND_SOUND: &str = "minecraft:item.trident.hit_ground";

/// Whether `name` (a `minecraft:entity_type` key) is one of the 13 projectile types.
pub fn is_projectile_type(name: &str) -> bool {
    PROJECTILE_TYPES.contains(&name)
        || name == super::BREEZE_WIND_CHARGE_TYPE
        || (super::shulker_bullet::SIMULATED && name == "minecraft:shulker_bullet")
        || (super::wither_skull::SIMULATED && name == "minecraft:wither_skull")
}

/// Decodes a stored projectile of type `name` (`type_id`, one of [`PROJECTILE_TYPES`]) into a
/// record (its id is assigned by the caller); `None` when it cannot be read (no valid `Pos`).
pub fn decode(stored: &Compound, name: &str, type_id: i32) -> Option<Box<Entity>> {
    let mut projectile = Projectile::for_type(name)?;
    // The eye of ender is no projectile in vanilla: its saved data carries none of
    // `Projectile`'s common keys, only `Item` beside the entity's own.
    let eye = matches!(projectile.kind, ProjectileKind::EyeOfEnder(_));
    let keys: Vec<&str> = if eye {
        kind_keys(&projectile.kind).copied().collect()
    } else {
        COMMON_KEYS
            .iter()
            .chain(kind_keys(&projectile.kind))
            .copied()
            .collect()
    };
    let base = crate::entity::nbt::decode_common(stored, type_id, &keys)?;
    if !eye {
        projectile.common = decode_common_keys(stored);
    }
    decode_kind(stored, &mut projectile.kind);
    let mut entity = Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    };
    super::wither_skull::sync_dangerous(&mut entity);
    Some(Box::new(entity))
}

/// Writes the projectile's own keys into `out` (after the common keys, before `Passengers`
/// and the unknown keys).
pub fn encode(out: &mut Compound, projectile: &Projectile) {
    // The eye of ender is no projectile in vanilla: only its `Item` key is written
    // beside the entity's common keys (no `Owner`/`HasBeenShot`/`can_break`).
    if let ProjectileKind::EyeOfEnder(state) = &projectile.kind {
        insert_stack(out, "Item", &state.stack);
        return;
    }
    let common = &projectile.common;
    if let Some(owner) = common.owner {
        out.insert("Owner", uuid_tag(owner));
    }
    if common.left_owner {
        out.insert("LeftOwner", true);
    }
    out.insert("HasBeenShot", common.has_been_shot);
    if let Some(can_break) = &common.can_break {
        out.insert("can_break", can_break.clone());
    }
    match &projectile.kind {
        ProjectileKind::Arrow(arrow) => encode_arrow(out, arrow, ARROW_HIT_SOUND),
        ProjectileKind::SpectralArrow(arrow) => {
            encode_arrow(out, arrow, ARROW_HIT_SOUND);
            out.insert("Duration", arrow.spectral_duration);
        }
        ProjectileKind::Trident(trident) => {
            encode_arrow(out, &trident.arrow, TRIDENT_HIT_GROUND_SOUND);
            out.insert("DealtDamage", trident.dealt_damage);
        }
        ProjectileKind::Snowball(item)
        | ProjectileKind::IceBall(item)
        | ProjectileKind::Egg(item)
        | ProjectileKind::EnderPearl(item)
        | ProjectileKind::ExperienceBottle(item)
        | ProjectileKind::SplashPotion(item)
        | ProjectileKind::LingeringPotion(item) => insert_stack(out, "Item", &item.stack),
        ProjectileKind::EyeOfEnder(state) => insert_stack(out, "Item", &state.stack),
        ProjectileKind::SmallFireball(fireball) => encode_fireball(out, fireball),
        ProjectileKind::LargeFireball(fireball) => {
            encode_fireball(out, fireball);
            out.insert("ExplosionPower", fireball.explosion_power);
        }
        ProjectileKind::WindCharge(charge) => {
            out.insert("acceleration_power", charge.acceleration_power);
        }
        ProjectileKind::DragonFireball(fireball) => {
            out.insert("acceleration_power", fireball.acceleration_power);
        }
        ProjectileKind::FireworkRocket(firework) => {
            out.insert("Life", firework.life);
            out.insert("LifeTime", firework.lifetime);
            insert_stack(out, "FireworksItem", &firework.stack);
            out.insert("ShotAtAngle", firework.shot_at_angle);
            if let Some(spawning) = firework.spawning_entity {
                out.insert("SpawningEntity", uuid_tag(spawning));
            }
        }
        ProjectileKind::ShulkerBullet(bullet) => super::shulker_bullet::encode(out, bullet),
        // `LlamaSpit` adds no keys of its own.
        ProjectileKind::LlamaSpit | ProjectileKind::FishingHook(_) => {}
        ProjectileKind::WitherSkull(skull) => super::wither_skull::encode(out, skull),
    }
}

/// The keys a kind owns after `Projectile`'s.
fn kind_keys(kind: &ProjectileKind) -> impl Iterator<Item = &'static &'static str> {
    let (first, second): (&[&str], &[&str]) = match kind {
        ProjectileKind::Arrow(_) => (ARROW_KEYS, &[]),
        ProjectileKind::SpectralArrow(_) => (ARROW_KEYS, SPECTRAL_KEYS),
        ProjectileKind::Trident(_) => (ARROW_KEYS, TRIDENT_KEYS),
        ProjectileKind::Snowball(_)
        | ProjectileKind::IceBall(_)
        | ProjectileKind::Egg(_)
        | ProjectileKind::EnderPearl(_)
        | ProjectileKind::ExperienceBottle(_)
        | ProjectileKind::SplashPotion(_)
        | ProjectileKind::LingeringPotion(_)
        | ProjectileKind::EyeOfEnder(_) => (ITEM_KEYS, &[]),
        ProjectileKind::SmallFireball(_) => (FIREBALL_KEYS, &[]),
        ProjectileKind::LargeFireball(_) => (LARGE_FIREBALL_KEYS, &[]),
        ProjectileKind::WindCharge(_) | ProjectileKind::DragonFireball(_) => (HURTING_KEYS, &[]),
        ProjectileKind::FireworkRocket(_) => (FIREWORK_KEYS, &[]),
        ProjectileKind::ShulkerBullet(_) => (super::shulker_bullet::KEYS, &[]),
        ProjectileKind::LlamaSpit | ProjectileKind::FishingHook(_) => (&[], &[]),
        ProjectileKind::WitherSkull(_) => (super::wither_skull::KEYS, &[]),
    };
    first.iter().chain(second.iter())
}

/// `Projectile.readAdditionalSaveData`.
fn decode_common_keys(stored: &Compound) -> ProjectileCommon {
    ProjectileCommon {
        owner: read_uuid(stored, "Owner"),
        left_owner: stored.boolean("LeftOwner").unwrap_or(false),
        has_been_shot: stored.boolean("HasBeenShot").unwrap_or(false),
        can_break: stored.get("can_break").cloned(),
        left_owner_checked: false,
    }
}

/// The kind's `readAdditionalSaveData` over the fresh kind's defaults.
fn decode_kind(stored: &Compound, kind: &mut ProjectileKind) {
    match kind {
        ProjectileKind::Arrow(arrow) => decode_arrow(stored, arrow, 2.0),
        ProjectileKind::SpectralArrow(arrow) => {
            decode_arrow(stored, arrow, 2.0);
            arrow.spectral_duration = stored.int("Duration").unwrap_or(SPECTRAL_DURATION);
        }
        ProjectileKind::Trident(TridentState {
            arrow,
            dealt_damage,
            ..
        }) => {
            decode_arrow(stored, arrow, TRIDENT_DAMAGE);
            *dealt_damage = stored.boolean("DealtDamage").unwrap_or(false);
        }
        ProjectileKind::Snowball(ItemProjectile { stack })
        | ProjectileKind::IceBall(ItemProjectile { stack })
        | ProjectileKind::Egg(ItemProjectile { stack })
        | ProjectileKind::EnderPearl(ItemProjectile { stack })
        | ProjectileKind::ExperienceBottle(ItemProjectile { stack })
        | ProjectileKind::SplashPotion(ItemProjectile { stack })
        | ProjectileKind::LingeringPotion(ItemProjectile { stack }) => {
            read_stack_into(stored, "Item", stack);
        }
        ProjectileKind::EyeOfEnder(state) => {
            read_stack_into(stored, "Item", &mut state.stack);
        }
        ProjectileKind::SmallFireball(fireball) => decode_fireball(stored, fireball),
        ProjectileKind::LargeFireball(fireball) => {
            decode_fireball(stored, fireball);
            fireball.explosion_power = stored.byte("ExplosionPower").unwrap_or(1);
        }
        ProjectileKind::WindCharge(HurtingState {
            acceleration_power, ..
        })
        | ProjectileKind::DragonFireball(DragonFireballState { acceleration_power }) => {
            *acceleration_power = read_acceleration(stored);
        }
        ProjectileKind::FireworkRocket(FireworkState {
            life,
            lifetime,
            stack,
            shot_at_angle,
            spawning_entity,
            ..
        }) => {
            *life = stored.int("Life").unwrap_or(0);
            *lifetime = stored.int("LifeTime").unwrap_or(0);
            read_stack_into(stored, "FireworksItem", stack);
            *shot_at_angle = stored.boolean("ShotAtAngle").unwrap_or(false);
            *spawning_entity = read_uuid(stored, "SpawningEntity");
        }
        ProjectileKind::ShulkerBullet(bullet) => super::shulker_bullet::decode(stored, bullet),
        ProjectileKind::LlamaSpit | ProjectileKind::FishingHook(_) => {}
        ProjectileKind::WitherSkull(skull) => super::wither_skull::decode(stored, skull),
    }
}

/// `AbstractArrow.readAdditionalSaveData` (`default_damage`: 2.0, a trident's 8.0, Paper).
fn decode_arrow(stored: &Compound, arrow: &mut ArrowState, default_damage: f64) {
    arrow.life = i32::from(stored.short("life").unwrap_or(0));
    arrow.in_block_state = stored.get("inBlockState").and_then(read_state_tag);
    arrow.shake = i32::from(stored.byte("shake").unwrap_or(0).cast_unsigned());
    arrow.in_ground = stored.boolean("inGround").unwrap_or(false);
    arrow.base_damage = stored.double("damage").unwrap_or(default_damage);
    arrow.pickup = stored
        .byte("pickup")
        .map_or(Pickup::Disallowed, Pickup::from_byte);
    arrow.crit = stored.boolean("crit").unwrap_or(false);
    arrow.pierce_level = stored.byte("PierceLevel").unwrap_or(0);
    arrow.sound_event = stored
        .string("SoundEvent")
        .map(|name| full_name(name).into_owned());
    read_stack_into(stored, "item", &mut arrow.item);
    arrow.weapon = stored
        .compound("weapon")
        .and_then(|weapon| ItemStack::from_nbt(weapon).ok())
        .filter(|weapon| !weapon.is_empty());
}

/// `AbstractArrow.addAdditionalSaveData` (`default_sound`: the kind's hit-ground sound when
/// none is set).
fn encode_arrow(out: &mut Compound, arrow: &ArrowState, default_sound: &str) {
    // Saved as a short and a byte, like vanilla's `(short)` and `(byte)` casts.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (short) and (byte) casts"
    )]
    let (life, shake) = (arrow.life as i16, arrow.shake as i8);
    out.insert("life", life);
    if let Some(state) = arrow.in_block_state {
        out.insert("inBlockState", state_tag(state));
    }
    out.insert("shake", shake);
    out.insert("inGround", arrow.in_ground);
    out.insert("pickup", arrow.pickup.to_byte());
    out.insert("damage", arrow.base_damage);
    out.insert("crit", arrow.crit);
    out.insert("PierceLevel", arrow.pierce_level);
    out.insert(
        "SoundEvent",
        arrow.sound_event.as_deref().unwrap_or(default_sound),
    );
    insert_stack(out, "item", &arrow.item);
    if let Some(weapon) = &arrow.weapon {
        insert_stack(out, "weapon", weapon);
    }
}

/// `AbstractHurtingProjectile` then `Fireball.readAdditionalSaveData`.
fn decode_fireball(stored: &Compound, fireball: &mut Fireball) {
    fireball.acceleration_power = read_acceleration(stored);
    read_stack_into(stored, "Item", &mut fireball.stack);
}

/// `AbstractHurtingProjectile` then `Fireball.addAdditionalSaveData`.
fn encode_fireball(out: &mut Compound, fireball: &Fireball) {
    out.insert("acceleration_power", fireball.acceleration_power);
    insert_stack(out, "Item", &fireball.stack);
}

/// `acceleration_power`, 0.1 when absent.
fn read_acceleration(stored: &Compound) -> f64 {
    stored
        .double("acceleration_power")
        .unwrap_or(super::DEFAULT_ACCELERATION_POWER)
}

/// Replaces `stack` (the kind's default item) with the stored stack under `key` when it reads
/// and is not empty.
fn read_stack_into(stored: &Compound, key: &str, stack: &mut ItemStack) {
    if let Some(read) = stored
        .compound(key)
        .and_then(|compound| ItemStack::from_nbt(compound).ok())
        .filter(|read| !read.is_empty())
    {
        *stack = read;
    }
}

/// Writes `stack` under `key` (`ItemStack.CODEC`); an empty or unwritable stack is left out.
fn insert_stack(out: &mut Compound, key: &str, stack: &ItemStack) {
    if !stack.is_empty()
        && let Ok(compound) = stack.to_nbt()
    {
        out.insert(key, compound);
    }
}

/// An int-array UUID.
fn read_uuid(stored: &Compound, key: &str) -> Option<u128> {
    match stored.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}
