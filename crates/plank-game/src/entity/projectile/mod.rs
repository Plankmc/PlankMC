//! Projectiles (M10b design B2–B30): the kinds in the store ([`Projectile`], B8), the shared
//! rules (movement, hits, deflections, shooting, the codecs) and each kind's tick.
//!
//! A projectile is an [`EntityKind::Projectile`] record: the shared [`ProjectileCommon`]
//! (`Projectile`'s owner, left-owner and has-been-shot fields and the stored `can_break`
//! predicate) and a [`ProjectileKind`] with the kind's own fields. The entity phase routes
//! every projectile to [`tick`], which dispatches on the kind, or, outside Paper's activation
//! range, to [`inactive_tick`]. Arrows, spectral arrows, llama spit, shulker bullets and
//! fishing hooks are throttled; the other kinds always tick
//! ([`super::activation::always_active`]).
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
//! This module also holds `Projectile`'s shared rules (PC, W1b; B10): the owner resolved by
//! UUID every time ([`owner`]), the left-owner latch ([`check_left_owner`], run by
//! [`begin_tick`]), `canHitEntity` ([`can_hit_entity`]), `mayInteract` ([`may_interact`]) and
//! `mayBreak` ([`may_break`]). A kind's tick calls [`begin_tick`] where vanilla's
//! `Projectile.tick` runs (before the entity base tick) and [`end_tick`] after it.

pub mod arrow;
pub mod deflect;
pub mod eye_of_ender;
pub mod firework;
pub mod fishing_hook;
pub mod hit;
pub mod hurting;
pub mod llama_spit;
pub mod mob_shot;
pub mod motion;
pub mod nbt;
pub mod pearl;
pub mod potion;
pub mod shoot;
pub mod shulker_bullet;
pub mod throwable;
pub mod trident;
pub mod wind_charge;
pub mod wither_skull;

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::codec::Codec;
use plank_items::components::predicate::AdventurePredicate;
use plank_items::ops::NbtOps;
use plank_nbt::Tag;
use plank_types::{BlockPos, GameMode};

use super::mob::species::Species;
use super::mount::root_vehicle;
use super::players::PlayerPort;
use super::static_entity::{StaticKind, armor_stand};
use super::{Entity, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::combat::harm::may_harm_player;
use crate::interaction::rules::{SpawnProtection, adventure_matches};
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, GameEventContext};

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
    /// `leftOwnerChecked`: the left-owner check ran this tick (not saved; [`begin_tick`]
    /// sets it, [`end_tick`] clears it, so an arrow's early check is not repeated).
    pub left_owner_checked: bool,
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
    /// `piercedAndKilledEntities`: `(entity id, entity type)` of the victims this
    /// piercing arrow killed (not saved).
    pub killed_victims: Vec<(i32, String)>,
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
            killed_victims: Vec::new(),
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
    /// Whether the trident was made from an item stack (a throw): only then the synched foil
    /// flag (index 12) follows the stack's glint; a trident loaded from NBT keeps it false.
    pub foil_from_item: bool,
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
    /// Paper's `isIncendiary`: the fire permission the creating constructor stored
    /// (`AbstractHurtingProjectile`'s field, true by default; a large fireball's constructors
    /// read `mob_griefing`, a small fireball's mob one does). The hit reads it, never the
    /// rule.
    pub is_incendiary: bool,
}

/// A hurting projectile's fields without an item (wind charges; B8, B27).
#[derive(Debug, Clone, PartialEq)]
pub struct HurtingState {
    /// `acceleration_power` (a summoned wind charge 0.1, a thrown one 0; X1 S1).
    pub acceleration_power: f64,
    /// A breeze wind charge (`minecraft:breeze_wind_charge`, M11c2 BR): its burst is wider
    /// (radius 3), uses the abstract wind charge calculator and the breeze visuals, and it is
    /// deflectable from its first tick.
    pub breeze: bool,
}

/// A dragon fireball's fields (`DragonFireball`: a hurting projectile with no item and no
/// explosion power; B26's family).
#[derive(Debug, Clone, PartialEq)]
pub struct DragonFireballState {
    /// `acceleration_power` (default 0.1).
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
    /// `minecraft:ice_ball` (26.4).
    IceBall(ItemProjectile),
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
    /// `minecraft:dragon_fireball`.
    DragonFireball(DragonFireballState),
    /// `minecraft:wind_charge`.
    WindCharge(HurtingState),
    /// `minecraft:firework_rocket`.
    FireworkRocket(FireworkState),
    /// `minecraft:shulker_bullet` (M11c1 SK seam; GS simulates it).
    ShulkerBullet(shulker_bullet::ShulkerBulletState),
    /// `minecraft:llama_spit` (M11d LL): no fields of its own.
    LlamaSpit,
    /// `minecraft:wither_skull` (M11c2 WS).
    WitherSkull(wither_skull::WitherSkullState),
    /// `minecraft:fishing_bobber`: the fishing hook (not saved, not summonable).
    FishingHook(fishing_hook::FishingHookState),
    /// `minecraft:eye_of_ender` (a plain `Entity` in vanilla, stored with the projectiles
    /// here: no owner, no hit test).
    EyeOfEnder(eye_of_ender::EyeOfEnderState),
}

pub use self::eye_of_ender::EyeOfEnderState;

/// The `minecraft:entity_type` keys of the 17 projectile kinds, in [`ProjectileKind`] order.
pub const PROJECTILE_TYPES: [&str; 17] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:trident",
    "minecraft:snowball",
    "minecraft:ice_ball",
    "minecraft:egg",
    "minecraft:ender_pearl",
    "minecraft:experience_bottle",
    "minecraft:splash_potion",
    "minecraft:lingering_potion",
    "minecraft:small_fireball",
    "minecraft:fireball",
    "minecraft:dragon_fireball",
    "minecraft:wind_charge",
    "minecraft:firework_rocket",
    "minecraft:llama_spit",
    "minecraft:eye_of_ender",
];

/// The breeze wind charge's entity type (a wind charge kind of its own, M11c2 BR).
pub const BREEZE_WIND_CHARGE_TYPE: &str = "minecraft:breeze_wind_charge";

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
            is_incendiary: true,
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
                foil_from_item: false,
            }),
            "minecraft:snowball" => Self::Snowball(thrown("minecraft:snowball")),
            "minecraft:ice_ball" => Self::IceBall(thrown("minecraft:ice_ball")),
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
            "minecraft:dragon_fireball" => Self::DragonFireball(DragonFireballState {
                acceleration_power: DEFAULT_ACCELERATION_POWER,
            }),
            "minecraft:wind_charge" => Self::WindCharge(HurtingState {
                acceleration_power: DEFAULT_ACCELERATION_POWER,
                breeze: false,
            }),
            "minecraft:breeze_wind_charge" => Self::WindCharge(HurtingState {
                acceleration_power: 0.0,
                breeze: true,
            }),
            "minecraft:firework_rocket" => Self::FireworkRocket(FireworkState {
                life: 0,
                lifetime: 0,
                stack: item("minecraft:firework_rocket"),
                shot_at_angle: false,
                attached_to: None,
                spawning_entity: None,
            }),
            "minecraft:shulker_bullet" => {
                Self::ShulkerBullet(shulker_bullet::ShulkerBulletState::default())
            }
            "minecraft:llama_spit" => Self::LlamaSpit,
            fishing_hook::TYPE => Self::FishingHook(fishing_hook::FishingHookState::default()),
            "minecraft:wither_skull" => {
                Self::WitherSkull(wither_skull::WitherSkullState::default())
            }
            "minecraft:eye_of_ender" => Self::EyeOfEnder(eye_of_ender::EyeOfEnderState::new(item(
                "minecraft:ender_eye",
            ))),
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

    /// Whether the type is in `#redirectable_projectile` (B48): large fireballs and wind
    /// charges. The tag (`minecraft:fireball`, `minecraft:wind_charge`,
    /// `minecraft:breeze_wind_charge`) does not hold small fireballs: they are not pickable,
    /// so projectiles pass through them and attacks do not redirect them.
    pub const fn is_redirectable(&self) -> bool {
        matches!(self, Self::LargeFireball(_) | Self::WindCharge(_))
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

    /// Paper's constructor-time fire permission of the generic `(EntityType, Level)`
    /// construction (summon, load from disk): a large fireball reads `mob_griefing` now, a
    /// small one keeps the abstract default true. `launch_from_mob` covers the mob
    /// constructors, where a small fireball reads it too.
    pub fn on_constructed(&mut self, mob_griefing: bool) {
        if let ProjectileKind::LargeFireball(fireball) = &mut self.kind {
            fireball.is_incendiary = mob_griefing;
        }
    }
}

/// `Entity.getWeaponItem` of a stored entity in 26.4: a `ThrowableBallProjectile` (the
/// snowball and the ice ball) returns its item; every other entity has none. Empty in 26.3,
/// where the ball projectiles inherit `Entity`'s null.
pub fn weapon_of(entity: &Entity) -> ItemStack {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return ItemStack::EMPTY;
    }
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return ItemStack::EMPTY;
    };
    match &projectile.kind {
        ProjectileKind::Snowball(item) | ProjectileKind::IceBall(item) => item.stack.clone(),
        _ => ItemStack::EMPTY,
    }
}

/// The projectile of record `id`, if it is one.
pub fn get(world: &dyn BlockWorld, id: i32) -> Option<&Projectile> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Projectile(projectile) => Some(projectile),
        _ => None,
    }
}

/// The projectile of record `id`, mutable, if it is one.
pub fn get_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut Projectile> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Projectile(projectile) => Some(projectile),
        _ => None,
    }
}

// =============================================================================================
// Owners and the shared rules (B10)
// =============================================================================================

/// `EntityReference.getEntity` of a stored owner UUID (B10): a player of the level (by the
/// port's UUID, the players filed in the index), then a living record of the store; `None`
/// when neither has it (an owner who left the level reads as no owner).
pub fn resolve_uuid(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    uuid: u128,
) -> Option<EntityRef> {
    let entities = &world.context_ref().entities;
    for id in entities.player_ids() {
        if players.living(id).is_some_and(|living| living.uuid == uuid) {
            return Some(EntityRef::Player(id));
        }
    }
    entities
        .iter()
        .find(|entity| entity.base.uuid == uuid && entity.base.is_alive())
        .map(|entity| EntityRef::Stored(entity.id()))
}

/// `getOwner` of projectile `id`: its owner UUID resolved now ([`resolve_uuid`]); `None`
/// without an owner, an unresolved one, or when `id` is not a projectile.
pub fn owner(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> Option<EntityRef> {
    let uuid = get(world, id)?.common.owner?;
    resolve_uuid(world, players, uuid)
}

/// The box of an entity a projectile rule looks at: a player's from the level's facts
/// ([`BlockWorld::players`]), a record's from the store.
pub fn entity_box(world: &dyn BlockWorld, entity: EntityRef) -> Option<Aabb> {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.bounding_box),
        EntityRef::Stored(id) => {
            // M11c2 MP: a child hitbox has its own box (it is not a record).
            let store = &world.context_ref().entities;
            store
                .get(id)
                .map(Entity::bounding_box)
                .or_else(|| store.part(id).map(|part| part.bounds))
        }
    }
}

/// `Entity.isPickable` of `entity`. `Entity` answers false; true are: a player that does not
/// spectate, every living entity still in the level (mobs, and armor stands that are no
/// marker), boats and minecarts, end crystals, the block-attached entities (item frames,
/// paintings, leash knots, cushions), primed TNT, falling blocks, interactions, dragon parts
/// (not the dragon itself), shulker bullets and redirectable projectiles. Never items, orbs,
/// other projectiles, clouds, lightning, fangs, displays or markers. Runs for every
/// candidate of every ray: it must not allocate.
pub fn is_pickable(world: &dyn BlockWorld, players: &dyn PlayerPort, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(id) => players.living(id).is_some_and(|living| !living.spectator),
        EntityRef::Stored(id) => {
            if world.context_ref().entities.is_part(id) {
                // M11c2 MP: `EnderDragonPart.isPickable` is true (the parent's is not).
                return true;
            }
            world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(is_pickable_record)
        }
    }
}

/// [`is_pickable`] of a stored record (a child hitbox is not one, and is pickable).
pub fn is_pickable_record(entity: &Entity) -> bool {
    if !entity.base.is_alive() {
        return false;
    }
    match &entity.kind {
        // `EnderDragon.isPickable` is false: only its parts are hit.
        EntityKind::Mob(mob) => !matches!(mob.species, Species::EnderDragon(_)),
        EntityKind::PrimedTnt(_)
        | EntityKind::FallingBlock(_)
        | EntityKind::Vehicle(_)
        | EntityKind::Interaction(_) => true,
        EntityKind::Static(stored) => match StaticKind::of_type(entity.base.type_id) {
            Some(StaticKind::ArmorStand) => !armor_stand::is_marker(&stored.raw),
            Some(_) => true,
            None => false,
        },
        // M11c1 GS: shulker bullets are pickable too.
        EntityKind::Projectile(projectile) => {
            projectile.kind.is_redirectable()
                || matches!(projectile.kind, ProjectileKind::ShulkerBullet(_))
        }
        _ => false,
    }
}

/// `Entity.canBeHitByProjectile` of `entity`: alive and pickable ([`is_pickable`]). A player
/// must be alive in the port's facts, a mob must have health left (`LivingEntity.isAlive`: a
/// dying one stays in the level for its death animation).
pub fn can_be_hit_by_projectile(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    entity: EntityRef,
) -> bool {
    let alive = match entity {
        EntityRef::Player(id) => players.living(id).is_some_and(|living| living.alive),
        // M11c2 MP: a child hitbox is alive with its parent.
        EntityRef::Stored(id) => {
            let store = &world.context_ref().entities;
            let part = store.is_part(id);
            store
                .resolve(id)
                .and_then(|record| store.get(record))
                .is_some_and(|entity| {
                    entity.base.is_alive()
                        && match &entity.kind {
                            // A ray picks an interaction, but nothing flying hits it.
                            EntityKind::Interaction(_) => false,
                            EntityKind::Mob(mob) => part || mob.living.health > 0.0,
                            _ => true,
                        }
                })
        }
    };
    alive && is_pickable(world, players, entity)
}

/// `canHitEntity` of projectile `id` towards `target` (B10): never itself; `target` can be
/// hit by a projectile ([`can_be_hit_by_projectile`]); not the owner while the projectile has
/// not left it, nor anything sharing the owner's root vehicle (26.3,
/// `isPassengerOfSameVehicle`) or entity graph (26.4, `isPartOfSameEntityGraph`: a dragon
/// part's graph root is its parent's); arrows and tridents also skip the entities they
/// already pierced, and a player's pass through a player that owner may not harm
/// ([`may_harm_player`], `AbstractArrow.canHitEntity`).
pub fn can_hit_entity(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    target: EntityRef,
) -> bool {
    if target == EntityRef::Stored(id) || !can_be_hit_by_projectile(world, players, target) {
        return false;
    }
    let Some(projectile) = get(world, id) else {
        return false;
    };
    if let Some(arrow) = projectile.kind.arrow() {
        if arrow.pierced.contains(&target.id()) {
            return false;
        }
        if let EntityRef::Player(hit) = target
            && let Some(EntityRef::Player(shooter)) = owner(world, players, id)
            && !may_harm_player(world, shooter, hit)
        {
            return false;
        }
    }
    projectile.common.left_owner
        || owner(world, players, id).is_none_or(|owner| {
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                graph_root(world, players, owner.id()) != graph_root(world, players, target.id())
            } else {
                root_vehicle(world, players, owner.id())
                    != root_vehicle(world, players, target.id())
            }
        })
}

/// `Entity.getGraphRoot` in 26.4: a multipart entity's graph root is its parent's (only
/// `EnderDragonPart` overrides it); every other entity's is its root vehicle. The part links
/// are a forest, so this walk ends like [`root_vehicle`]'s.
fn graph_root(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> i32 {
    let mut root = id;
    loop {
        match world.context_ref().entities.part(root) {
            Some(part) => root = part.parent,
            None => return root_vehicle(world, players, root),
        }
    }
}

/// `checkLeftOwner` of projectile `id` (B10; X1 B3): once per tick and until it latches,
/// `left_owner` becomes true when no entity of the owner's vehicle stack intersects the
/// projectile's box stretched by its motion and inflated by 1.0 (26.3: only a pickable one;
/// 26.4: any), or at once without a resolved owner.
pub fn check_left_owner(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return;
    };
    if projectile.common.left_owner || projectile.common.left_owner_checked {
        return;
    }
    let area = hit::search_box(&entity.bounding_box(), entity.base.motion);
    let left = match owner(world.as_dyn(), players, id) {
        None => true,
        Some(owner) => {
            let world = world.as_dyn();
            let root = root_vehicle(world, players, owner.id());
            !stack_touches(world, players, root, &area)
        }
    };
    if let Some(projectile) = get_mut(world, id) {
        projectile.common.left_owner = left;
        projectile.common.left_owner_checked = true;
    }
}

/// Whether an entity of the stack from `id` up (itself and whoever rides it, directly or
/// not) intersects `area`: any of them in 26.4, only a pickable one in 26.3
/// (`EntitySelector.CAN_BE_PICKED`, so a spectating owner does not keep a 26.4 projectile
/// back). `getSelfAndPassengers` has no depth bound and the passenger links are a forest
/// (mounting refuses a loop), so the walk ends.
fn stack_touches(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32, area: &Aabb) -> bool {
    let (entity, riders) = match world.context_ref().entities.get(id) {
        Some(stored) => (EntityRef::Stored(id), stored.base.passenger_ids.as_slice()),
        None => (EntityRef::Player(id), [].as_slice()),
    };
    let counts = plank_data::game_data::current() == plank_data::GameVersion::V26_4
        || is_pickable(world, players, entity);
    (counts && entity_box(world, entity).is_some_and(|b| intersects(area, &b)))
        || riders
            .iter()
            .any(|rider| stack_touches(world, players, *rider, area))
}

/// The start of `Projectile.tick` for projectile `id`: its first tick posts
/// `projectile_shoot` and latches `hasBeenShot`, then [`check_left_owner`]. The kind's tick
/// runs the entity base tick after it, then [`end_tick`].
pub fn begin_tick(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) {
    let first = get(world, id).is_some_and(|projectile| !projectile.common.has_been_shot);
    if first {
        let position = world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.pos);
        let owner = owner(world.as_dyn(), players, id);
        if let Some(position) = position {
            let context = owner.map_or_else(GameEventContext::default, GameEventContext::of);
            world.post_game_event(GameEvent::PROJECTILE_SHOOT, position, &context);
        }
    }
    if let Some(projectile) = get_mut(world, id) {
        projectile.common.has_been_shot = true;
    }
    check_left_owner(world, players, id);
}

/// The end of `Projectile.tick`: the left-owner check may run again next tick.
pub fn end_tick(world: &mut dyn BlockWorld, id: i32) {
    if let Some(projectile) = get_mut(world, id) {
        projectile.common.left_owner_checked = false;
    }
}

/// `Projectile.mayInteract(level, pos)` (B10) for a projectile whose resolved owner is
/// `owner`: a player owner may interact where they may (`protection` is that player's spawn
/// protection, `None` when none applies; and the world border); no owner always may; another
/// owner (a mob, M11) when `mob_griefing` is on.
pub fn may_interact(
    world: &dyn BlockWorld,
    owner: Option<EntityRef>,
    protection: Option<&SpawnProtection>,
    pos: BlockPos,
) -> bool {
    match owner {
        None => true,
        Some(EntityRef::Player(_)) => {
            crate::interaction::use_on::may_interact(protection, &world.world_border(), pos)
        }
        Some(EntityRef::Stored(_)) => world.context_ref().rules.mob_griefing,
    }
}

/// `Projectile.mayBreak(level, pos)` of projectile `id` (B10): its type is in
/// `#impact_projectiles`, `projectiles_can_break_blocks` is on, and the adventure check
/// passes (`canBreakBlockInAdventureMode`): with no owner on a server whose default game mode
/// (`default_game_mode`) is not adventure, or with a player owner who is not in adventure mode,
/// always; otherwise only when the stored `can_break` predicate matches the block.
pub fn may_break(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    default_game_mode: GameMode,
    pos: BlockPos,
) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return false;
    };
    let impact = plank_data::tags::registry_tag("minecraft:entity_type", IMPACT_PROJECTILES)
        .zip(u32::try_from(entity.base.type_id).ok())
        .is_some_and(|(tag, type_id)| tag.contains(type_id));
    if !impact || !world.context_ref().rules.projectiles_can_break_blocks {
        return false;
    }
    let owner = owner(world, players, id);
    let predicate_matches = projectile
        .common
        .can_break
        .as_ref()
        .and_then(|tag| AdventurePredicate::decode(&NbtOps, tag).ok())
        .is_some_and(|predicate| adventure_matches(&predicate, world, pos));
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        // `ownerCanBreakBlock`: the stored predicate first, then the owner's rule (a mob
        // obeys `mob_griefing`).
        if predicate_matches {
            return true;
        }
        return match owner {
            None => default_game_mode != GameMode::Adventure,
            Some(EntityRef::Player(player)) => world
                .players()
                .iter()
                .find(|facts| facts.entity_id == player)
                .is_none_or(|facts| facts.game_mode != GameMode::Adventure),
            Some(EntityRef::Stored(_)) => world.context_ref().rules.mob_griefing,
        };
    }
    let checks_predicate = match owner {
        None => default_game_mode == GameMode::Adventure,
        Some(EntityRef::Player(player)) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .is_none_or(|facts| facts.game_mode == GameMode::Adventure),
        Some(EntityRef::Stored(_)) => true,
    };
    if !checks_predicate {
        return true;
    }
    predicate_matches
}

/// A block's `onProjectileHit` for a projectile of the entity phase. Paper sends what the
/// reaction does in entity order, so the block's break event (`level_event` 2001) joins the
/// entity outbox at this point instead of the world outbox, which the application drains before
/// every entity event of the tick.
pub(super) fn block_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    hit: &crate::interaction::place_context::Hit,
    facts: &crate::blocks::ProjectileFacts,
) {
    let mark = world.context_ref().events.events().len();
    world
        .behaviour()
        .on_projectile_hit(world, state, hit, facts);
    let moved = world.context().events.take_level_events_from(mark);
    for (event, pos, data) in moved {
        world
            .context()
            .events
            .entities
            .push(super::events::EntityEvent::LevelEvent { event, pos, data });
    }
}

/// The entity type tag of the projectiles that may break blocks.
const IMPACT_PROJECTILES: &str = "minecraft:impact_projectiles";

/// `AABB.intersects`: strict overlap on every axis.
fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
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
    DragonFireball,
    WindCharge,
    Firework,
    ShulkerBullet,
    LlamaSpit,
    WitherSkull,
    FishingHook,
    EyeOfEnder,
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
            | ProjectileKind::IceBall(_)
            | ProjectileKind::Egg(_)
            | ProjectileKind::ExperienceBottle(_) => Family::Throwable,
            ProjectileKind::EnderPearl(_) => Family::Pearl,
            ProjectileKind::SplashPotion(_) | ProjectileKind::LingeringPotion(_) => Family::Potion,
            ProjectileKind::SmallFireball(_) | ProjectileKind::LargeFireball(_) => Family::Fireball,
            ProjectileKind::DragonFireball(_) => Family::DragonFireball,
            ProjectileKind::WindCharge(_) => Family::WindCharge,
            ProjectileKind::FireworkRocket(_) => Family::Firework,
            ProjectileKind::ShulkerBullet(_) => Family::ShulkerBullet,
            ProjectileKind::LlamaSpit => Family::LlamaSpit,
            ProjectileKind::WitherSkull(_) => Family::WitherSkull,
            ProjectileKind::FishingHook(_) => Family::FishingHook,
            ProjectileKind::EyeOfEnder(_) => Family::EyeOfEnder,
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
        Family::DragonFireball => hurting::dragon_fireball_tick(world, players, id),
        Family::WindCharge => wind_charge::tick(world, players, id),
        Family::Firework => firework::tick(world, players, id),
        Family::ShulkerBullet => shulker_bullet::tick(world, players, id),
        Family::LlamaSpit => llama_spit::tick(world, players, id),
        Family::WitherSkull => wither_skull::tick(world, players, id),
        Family::FishingHook => fishing_hook::tick(world, players, id),
        Family::EyeOfEnder => eye_of_ender::tick(world, players, id),
    }
}

/// The tick of a projectile outside the activation range: a stuck `minecraft:arrow` counts
/// its despawn `life` without despawning (Paper's `Arrow.inactiveTick`; a spectral arrow does
/// not), a firework rocket ages and explodes when its life is over (reached only by a rider of
/// an inactive vehicle), and every other kind does nothing. A shulker bullet still goes in
/// peaceful: `checkDespawn` runs before the activation check.
pub fn inactive_tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let peaceful = world.context_ref().environment.difficulty == 0;
    if peaceful && shulker_bullet::is_bullet(world.as_dyn(), id) {
        remove_entity(world, id, RemovalReason::Despawn);
        return;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Projectile(projectile) = &mut entity.kind else {
        return;
    };
    match &mut projectile.kind {
        ProjectileKind::Arrow(arrow) if arrow.in_ground => {
            arrow.life = arrow.life.saturating_add(1);
        }
        ProjectileKind::FireworkRocket(rocket) => {
            rocket.life += 1;
            if rocket.life > rocket.lifetime {
                firework::explode(world, players, id);
            }
        }
        _ => {}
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

#[cfg(test)]
#[path = "target_tests.rs"]
mod target_tests;
#[cfg(test)]
mod tests;
