//! Projectiles (M10b design B2–B30): the kinds in the store ([`Projectile`], B8), the shared
//! rules (movement, hits, deflections, shooting, the codecs) and each kind's tick.
//!
//! A projectile is an [`EntityKind::Projectile`] record: the shared [`ProjectileCommon`]
//! (`Projectile`'s owner, left-owner and has-been-shot fields and the stored `can_break`
//! predicate) and a [`ProjectileKind`] with the kind's own fields. The entity phase routes
//! every projectile to [`tick`], which dispatches on the kind; projectiles are **never
//! throttled** by Paper's activation range (X1 S3; the others are always active in Paper).
//!
//! The modules and their owners (design §3):
//!
//! * [`motion`], [`hit`], [`deflect`], [`shoot`], [`nbt`] and this module (PC, W1b): the
//!   movement families (B2), hit detection (B3, B12), owners and left owners (B10), shoot
//!   math and rotation (B11), deflections (B13) and every kind's codec (B14);
//! * [`arrow`], [`trident`] (PA, W2): B15–B19;
//! * [`throwable`], [`pearl`], [`potion`] (PT, W2): B20–B25 (the cloud is
//!   [`super::cloud`]);
//! * [`hurting`], [`wind_charge`], [`firework`] (PH, W2): B26, B27, B30.
//!
//! W1a (the lead's seams) gives every type its fields and every entry point its final
//! signature with a stub body; M10's behaviour is unchanged (no projectile moves yet).

pub mod arrow;
pub mod deflect;
pub mod firework;
pub mod hit;
pub mod hurting;
pub mod motion;
pub mod nbt;
pub mod pearl;
pub mod potion;
pub mod shoot;
pub mod throwable;
pub mod trident;
pub mod wind_charge;

use plank_items::ItemStack;
use plank_nbt::Tag;

use super::players::PlayerPort;
use super::{Entity, EntityKind};
use crate::world::BlockWorld;

/// `AbstractArrow.Pickup` (saved as the `pickup` byte).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pickup {
    /// `DISALLOWED` (0): never picked up.
    #[default]
    Disallowed,
    /// `ALLOWED` (1): the pickup stack goes to the inventory.
    Allowed,
    /// `CREATIVE_ONLY` (2): only players with infinite materials, nothing added.
    CreativeOnly,
}

impl Pickup {
    /// `Pickup.byOrdinal`: out-of-range values read as [`Pickup::Disallowed`].
    pub const fn from_byte(value: i8) -> Self {
        match value {
            1 => Self::Allowed,
            2 => Self::CreativeOnly,
            _ => Self::Disallowed,
        }
    }

    /// The saved byte.
    pub const fn to_byte(self) -> i8 {
        match self {
            Self::Disallowed => 0,
            Self::Allowed => 1,
            Self::CreativeOnly => 2,
        }
    }
}

/// `Projectile`'s own fields (B8, B10, B14).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectileCommon {
    /// `Owner`: the owner's UUID, resolved every time (players by UUID, then the store; a
    /// missing owner reads as none, B10).
    pub owner: Option<u128>,
    /// `leftOwner` (saved as `LeftOwner` only when true).
    pub left_owner: bool,
    /// `hasBeenShot` (`HasBeenShot`).
    pub has_been_shot: bool,
    /// The adventure-mode `can_break` predicate the projectile was shot with, kept as stored
    /// (`can_break`).
    pub can_break: Option<Tag>,
}

/// `AbstractArrow`'s fields (arrows, spectral arrows and the arrow part of a trident; B8,
/// B14, B15–B18).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent arrow flags"
)]
pub struct ArrowState {
    /// `life` (short): ticks in ground (Paper: also flying ticks past 200, B15).
    pub life: i32,
    /// `shake` (byte): the hit wobble, counted down; no pickup before it is 0.
    pub shake: i32,
    /// `inGround`.
    pub in_ground: bool,
    /// `inBlockState`: the block the arrow is stuck in.
    pub in_block_state: Option<u16>,
    /// `pickup`.
    pub pickup: Pickup,
    /// `damage` (double; 2.0 for arrows, Paper's 8.0 default for tridents).
    pub base_damage: f64,
    /// `crit` (synched flags bit 1).
    pub crit: bool,
    /// `PierceLevel` (synched index 9).
    pub pierce_level: i8,
    /// `SoundEvent`: the hit sound (`entity.arrow.hit`, crossbow arrows `item.crossbow.hit`).
    pub sound_event: Option<String>,
    /// `item`: the pickup stack.
    pub item: ItemStack,
    /// `weapon`: the stack that shot it (`firedFromWeapon`), if any.
    pub weapon: Option<ItemStack>,
    /// `Duration` of a spectral arrow's Glowing (default 200; spectral arrows only).
    pub spectral_duration: i32,
    /// `noPhysics` (synched flags bit 2: a returning Loyalty trident).
    pub no_physics: bool,
    /// `inGroundTime` (not saved).
    pub in_ground_time: i32,
    /// `piercingIgnoreEntityIds` (not saved).
    pub pierced: Vec<i32>,
}

impl ArrowState {
    /// A fresh arrow's fields: base damage `base_damage`, the pickup stack `item`, nothing
    /// else set (spectral duration 200).
    pub fn new(base_damage: f64, item: ItemStack) -> Self {
        Self {
            life: 0,
            shake: 0,
            in_ground: false,
            in_block_state: None,
            pickup: Pickup::Disallowed,
            base_damage,
            crit: false,
            pierce_level: 0,
            sound_event: None,
            item,
            weapon: None,
            spectral_duration: SPECTRAL_DURATION,
            no_physics: false,
            in_ground_time: 0,
            pierced: Vec::new(),
        }
    }
}

/// A spectral arrow's default Glowing duration (`Duration`).
pub const SPECTRAL_DURATION: i32 = 200;
/// An arrow's base damage (`AbstractArrow.baseDamage` default).
pub const ARROW_DAMAGE: f64 = 2.0;
/// A trident's base damage (Paper's `damage` default, X1 S14).
pub const TRIDENT_DAMAGE: f64 = 8.0;

/// `ThrownTrident`'s fields (B19).
#[derive(Debug, Clone, PartialEq)]
pub struct TridentState {
    /// The arrow part.
    pub arrow: ArrowState,
    /// `dealtDamage` (`DealtDamage`).
    pub dealt_damage: bool,
    /// Ticks since the Loyalty return started (`clientSideReturnTridentTickCount`; the return
    /// sound plays at 0; not saved).
    pub return_ticks: i32,
}

/// A thrown item projectile's fields (`ThrowableItemProjectile`: snowballs, eggs, ender pearls,
/// experience bottles, splash and lingering potions; B8).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemProjectile {
    /// `Item`: the stack shown (synched index 8).
    pub stack: ItemStack,
}

/// A fireball's fields (`Fireball`: small and large fireballs; B8, B26).
#[derive(Debug, Clone, PartialEq)]
pub struct Fireball {
    /// `Item`: the stack shown (synched index 8).
    pub stack: ItemStack,
    /// `acceleration_power` (default 0.1).
    pub acceleration_power: f64,
    /// `ExplosionPower` (large fireballs, byte, default 1).
    pub explosion_power: i8,
}

/// A hurting projectile's fields without an item (wind charges; B8, B27).
#[derive(Debug, Clone, PartialEq)]
pub struct HurtingState {
    /// `acceleration_power` (a summoned wind charge 0.1, a thrown one 0; X1 S1).
    pub acceleration_power: f64,
}

/// The default `acceleration_power` of hurting projectiles.
pub const DEFAULT_ACCELERATION_POWER: f64 = 0.1;

/// `FireworkRocketEntity`'s fields (B30).
#[derive(Debug, Clone, PartialEq)]
pub struct FireworkState {
    /// `Life`: ticks flown.
    pub life: i32,
    /// `LifeTime`: the tick it explodes after.
    pub lifetime: i32,
    /// `FireworksItem` (synched index 8).
    pub stack: ItemStack,
    /// `ShotAtAngle` (synched index 10).
    pub shot_at_angle: bool,
    /// The gliding player it is attached to (synched index 9; not saved).
    pub attached_to: Option<i32>,
    /// Paper's `SpawningEntity`.
    pub spawning_entity: Option<u128>,
}

/// What kind of projectile a record is, with its own fields (B8).
#[derive(Debug, Clone, PartialEq)]
pub enum ProjectileKind {
    /// `minecraft:arrow` (tipped arrows included).
    Arrow(ArrowState),
    /// `minecraft:spectral_arrow`.
    SpectralArrow(ArrowState),
    /// `minecraft:trident`.
    Trident(TridentState),
    /// `minecraft:snowball`.
    Snowball(ItemProjectile),
    /// `minecraft:egg`.
    Egg(ItemProjectile),
    /// `minecraft:ender_pearl`.
    EnderPearl(ItemProjectile),
    /// `minecraft:experience_bottle`.
    ExperienceBottle(ItemProjectile),
    /// `minecraft:splash_potion`.
    SplashPotion(ItemProjectile),
    /// `minecraft:lingering_potion`.
    LingeringPotion(ItemProjectile),
    /// `minecraft:small_fireball`.
    SmallFireball(Fireball),
    /// `minecraft:fireball` (large; `/summon` only in M10b).
    LargeFireball(Fireball),
    /// `minecraft:wind_charge`.
    WindCharge(HurtingState),
    /// `minecraft:firework_rocket`.
    FireworkRocket(FireworkState),
}

/// The `minecraft:entity_type` keys of the 13 projectile kinds, in [`ProjectileKind`] order.
pub const PROJECTILE_TYPES: [&str; 13] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:trident",
    "minecraft:snowball",
    "minecraft:egg",
    "minecraft:ender_pearl",
    "minecraft:experience_bottle",
    "minecraft:splash_potion",
    "minecraft:lingering_potion",
    "minecraft:small_fireball",
    "minecraft:fireball",
    "minecraft:wind_charge",
    "minecraft:firework_rocket",
];

impl ProjectileKind {
    /// A fresh kind for the entity type `name` with vanilla's field defaults (the stack is
    /// the type's default item), `None` for a type that is not one of the 13 projectiles.
    pub fn for_type(name: &str) -> Option<Self> {
        let item = |id: &str| {
            plank_items::ItemId::from_name(id).map_or(ItemStack::EMPTY, |id| ItemStack::of(id, 1))
        };
        let thrown = |id: &str| ItemProjectile { stack: item(id) };
        let fireball = |id: &str| Fireball {
            stack: item(id),
            acceleration_power: DEFAULT_ACCELERATION_POWER,
            explosion_power: 1,
        };
        Some(match name {
            "minecraft:arrow" => {
                Self::Arrow(ArrowState::new(ARROW_DAMAGE, item("minecraft:arrow")))
            }
            "minecraft:spectral_arrow" => Self::SpectralArrow(ArrowState::new(
                ARROW_DAMAGE,
                item("minecraft:spectral_arrow"),
            )),
            "minecraft:trident" => Self::Trident(TridentState {
                arrow: ArrowState::new(TRIDENT_DAMAGE, item("minecraft:trident")),
                dealt_damage: false,
                return_ticks: 0,
            }),
            "minecraft:snowball" => Self::Snowball(thrown("minecraft:snowball")),
            "minecraft:egg" => Self::Egg(thrown("minecraft:egg")),
            "minecraft:ender_pearl" => Self::EnderPearl(thrown("minecraft:ender_pearl")),
            "minecraft:experience_bottle" => {
                Self::ExperienceBottle(thrown("minecraft:experience_bottle"))
            }
            "minecraft:splash_potion" => Self::SplashPotion(thrown("minecraft:splash_potion")),
            "minecraft:lingering_potion" => {
                Self::LingeringPotion(thrown("minecraft:lingering_potion"))
            }
            "minecraft:small_fireball" => Self::SmallFireball(fireball("minecraft:fire_charge")),
            "minecraft:fireball" => Self::LargeFireball(fireball("minecraft:fire_charge")),
            "minecraft:wind_charge" => Self::WindCharge(HurtingState {
                acceleration_power: DEFAULT_ACCELERATION_POWER,
            }),
            "minecraft:firework_rocket" => Self::FireworkRocket(FireworkState {
                life: 0,
                lifetime: 0,
                stack: item("minecraft:firework_rocket"),
                shot_at_angle: false,
                attached_to: None,
                spawning_entity: None,
            }),
            _ => return None,
        })
    }

    /// The arrow part of an arrow, a spectral arrow or a trident.
    pub const fn arrow(&self) -> Option<&ArrowState> {
        match self {
            Self::Arrow(arrow) | Self::SpectralArrow(arrow) => Some(arrow),
            Self::Trident(trident) => Some(&trident.arrow),
            _ => None,
        }
    }

    /// The arrow part, mutable.
    pub const fn arrow_mut(&mut self) -> Option<&mut ArrowState> {
        match self {
            Self::Arrow(arrow) | Self::SpectralArrow(arrow) => Some(arrow),
            Self::Trident(trident) => Some(&mut trident.arrow),
            _ => None,
        }
    }

    /// Whether this is an `AbstractArrow` (arrows, spectral arrows, tridents).
    pub const fn is_arrow(&self) -> bool {
        matches!(
            self,
            Self::Arrow(_) | Self::SpectralArrow(_) | Self::Trident(_)
        )
    }

    /// Whether the type is in `#redirectable_projectile` (fireballs and wind charges, B48).
    pub const fn is_redirectable(&self) -> bool {
        matches!(
            self,
            Self::SmallFireball(_) | Self::LargeFireball(_) | Self::WindCharge(_)
        )
    }
}

/// A projectile record's fields beyond the [`super::EntityBase`] (B8).
#[derive(Debug, Clone, PartialEq)]
pub struct Projectile {
    /// The shared fields.
    pub common: ProjectileCommon,
    /// The kind and its fields.
    pub kind: ProjectileKind,
}

impl Projectile {
    /// A fresh projectile of the entity type `name` (no owner), `None` for another type.
    pub fn for_type(name: &str) -> Option<Self> {
        Some(Self {
            common: ProjectileCommon::default(),
            kind: ProjectileKind::for_type(name)?,
        })
    }
}

/// The projectile of record `id`, if it is one.
pub fn get(world: &dyn BlockWorld, id: i32) -> Option<&Projectile> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Projectile(projectile) => Some(projectile),
        _ => None,
    }
}

/// The kinds, without their fields (the dispatch of [`tick`]).
#[derive(Clone, Copy)]
enum Family {
    Arrow,
    Trident,
    Throwable,
    Pearl,
    Potion,
    Fireball,
    WindCharge,
    Firework,
}

/// One projectile's tick in the entity phase (B8): dispatches on the kind to
/// [`arrow::tick`] (arrows and spectral arrows), [`trident::tick`], [`throwable::tick`]
/// (snowballs, eggs, experience bottles), [`pearl::tick`], [`potion::tick`] (splash and
/// lingering potions), [`hurting::tick`] (small and large fireballs), [`wind_charge::tick`]
/// and [`firework::tick`]. The common tick already ran ([`super::tick_entities`]); a removed
/// record or another kind does nothing.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let family = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Projectile(projectile)) => match projectile.kind {
            ProjectileKind::Arrow(_) | ProjectileKind::SpectralArrow(_) => Family::Arrow,
            ProjectileKind::Trident(_) => Family::Trident,
            ProjectileKind::Snowball(_)
            | ProjectileKind::Egg(_)
            | ProjectileKind::ExperienceBottle(_) => Family::Throwable,
            ProjectileKind::EnderPearl(_) => Family::Pearl,
            ProjectileKind::SplashPotion(_) | ProjectileKind::LingeringPotion(_) => Family::Potion,
            ProjectileKind::SmallFireball(_) | ProjectileKind::LargeFireball(_) => Family::Fireball,
            ProjectileKind::WindCharge(_) => Family::WindCharge,
            ProjectileKind::FireworkRocket(_) => Family::Firework,
        },
        _ => return,
    };
    match family {
        Family::Arrow => arrow::tick(world, players, id),
        Family::Trident => trident::tick(world, players, id),
        Family::Throwable => throwable::tick(world, players, id),
        Family::Pearl => pearl::tick(world, players, id),
        Family::Potion => potion::tick(world, players, id),
        Family::Fireball => hurting::tick(world, players, id),
        Family::WindCharge => wind_charge::tick(world, players, id),
        Family::Firework => firework::tick(world, players, id),
    }
}

/// The knockback direction a hurt by `entity` as the direct entity uses (B16;
/// the projectile's own hurt knockback direction negated, the `(x, z)` handed to
/// `LivingEntity.knockback`): minus the lateral motion for every projectile but potions and
/// fireworks; `None` (the pipeline's default, the source's position) for those and for every
/// entity that is not a projectile.
pub fn hurt_knockback(entity: &Entity) -> Option<(f64, f64)> {
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return None;
    };
    match projectile.kind {
        ProjectileKind::SplashPotion(_)
        | ProjectileKind::LingeringPotion(_)
        | ProjectileKind::FireworkRocket(_) => None,
        _ => Some((-entity.base.motion.x, -entity.base.motion.z)),
    }
}
