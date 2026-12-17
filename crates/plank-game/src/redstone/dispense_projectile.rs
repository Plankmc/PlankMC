//! Dispensers shooting projectiles (M10b design B37; PJ §1.11; X1 S15):
//! `ProjectileDispenseBehavior` for the 13 projectile items (arrow, tipped and spectral arrows,
//! snowball, the three eggs, experience bottle, splash and lingering potions, firework
//! rocket, fire charge, wind charge).
//!
//! Each item has a dispense configuration (`ProjectileItem.DispenseConfig`): the position
//! (0.7 blocks out of the centre and 0.1 up by default; fireworks 0.50001 out; fire and wind
//! charges at the next block's centre), the power (1.1; bottles and potions 1.375; fireworks
//! 0.5; fire and wind charges 1.0), the uncertainty (6.0; bottles and potions 3.0; fireworks
//! 1.0; fire and wind charges 6.6666665) and the level event (1002; fireworks 1004, fire
//! charges 1018, wind charges 1051).
//!
//! A dispense (Paper's order): the projectile is made from a one-item copy of the stack
//! (`asProjectile`: no owner; arrows `pickup` ALLOWED; fireworks shot at an angle; fire and
//! wind charges first draw three `triangle(step, 0.11485)` from the **level** random for
//! their construction direction, which the shot then replaces), shot along the facing's step
//! (`Projectile.shoot`: the spread from the entity random), added with the ammunition's
//! `projectile_spawned` effects ([`shoot::spawn_projectile`]), the stack shrinks by one, then
//! the level event and level event 2000 with the facing. The two level events go to the entity
//! outbox after the spawn, so the wire order is `add_entity` → 1002 → 2000 (X1 S15).
//!
//! The projectile is a plain record of its kind ([`Projectile`]): its tick (PA, PT, PH) moves
//! it from the next entity phase on.

use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::step;
use crate::entity::events::EntityEvent;
use crate::entity::projectile::shoot::{self, spawn_projectile};
use crate::entity::projectile::{ArrowState, FireworkState, Pickup, Projectile, ProjectileKind};
use crate::entity::{Entity, EntityBase, EntityKind, types};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::{BlockWorld, Direction};

/// Level event of a projectile's dispense sound (`SOUND_DISPENSER_PROJECTILE_LAUNCH`).
pub const LAUNCH: i32 = 1002;
/// Level event of a firework's dispense sound.
pub const FIREWORK_LAUNCH: i32 = 1004;
/// Level event of a fire charge's dispense sound (`SOUND_BLAZE_FIREBALL`).
pub const FIRE_CHARGE_LAUNCH: i32 = 1018;
/// Level event of a wind charge's dispense sound.
pub const WIND_CHARGE_LAUNCH: i32 = 1051;
/// Level event of the dispenser smoke (`PARTICLES_SHOOT_SMOKE`), data = the facing.
pub const SMOKE: i32 = 2000;

/// The default dispense power (`DispenseConfig.DEFAULT`).
const DEFAULT_POWER: f32 = 1.1;
/// The default dispense uncertainty.
const DEFAULT_UNCERTAINTY: f32 = 6.0;
/// The construction spread of a dispensed fire or wind charge's direction (level random).
const CHARGE_SPREAD: f64 = 0.114_850_000_000_000_01;
/// How far out of the centre a firework is dispensed (`getEntityJustOutsideOfBlockPos`).
const FIREWORK_OFFSET: f64 = 0.500_009_999_999_747_4;

/// Where a projectile item is dispensed (`DispenseConfig.positionFunction`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DispensePosition {
    /// `getDispensePosition(source, scale, offset)`: the centre plus `scale` along the
    /// facing, plus `up` in y.
    Scaled {
        /// Blocks out of the centre along the facing.
        scale: f64,
        /// Added to y.
        up: f64,
    },
    /// Fireworks: the centre plus 0.50001 along the facing.
    JustOutside,
}

/// `ProjectileItem.DispenseConfig` of a projectile item (B37).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DispenseConfig {
    /// Where the projectile spawns.
    pub position: DispensePosition,
    /// The shot's power.
    pub power: f32,
    /// The shot's uncertainty.
    pub uncertainty: f32,
    /// The level event of the dispense sound.
    pub event: i32,
    /// `overrideDispenseEvent`: fired by an ominous item spawner instead of the default.
    pub override_event: Option<i32>,
}

/// The projectile items' entity kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shot {
    Arrow,
    SpectralArrow,
    Snowball,
    IceBall,
    Egg,
    ExperienceBottle,
    SplashPotion,
    LingeringPotion,
    Firework,
    FireCharge,
    WindCharge,
}

impl Shot {
    /// The kind of an item, `None` for every other item.
    fn of(item: &str) -> Option<Self> {
        Some(match item {
            "minecraft:arrow" | "minecraft:tipped_arrow" => Self::Arrow,
            "minecraft:spectral_arrow" => Self::SpectralArrow,
            "minecraft:snowball" => Self::Snowball,
            "minecraft:ice_ball" => Self::IceBall,
            "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => Self::Egg,
            "minecraft:experience_bottle" => Self::ExperienceBottle,
            "minecraft:splash_potion" => Self::SplashPotion,
            "minecraft:lingering_potion" => Self::LingeringPotion,
            "minecraft:firework_rocket" => Self::Firework,
            "minecraft:fire_charge" => Self::FireCharge,
            "minecraft:wind_charge" => Self::WindCharge,
            _ => return None,
        })
    }

    /// The entity type it spawns.
    const fn entity_type(self) -> &'static str {
        match self {
            Self::Arrow => "minecraft:arrow",
            Self::SpectralArrow => "minecraft:spectral_arrow",
            Self::Snowball => "minecraft:snowball",
            Self::IceBall => "minecraft:ice_ball",
            Self::Egg => "minecraft:egg",
            Self::ExperienceBottle => "minecraft:experience_bottle",
            Self::SplashPotion => "minecraft:splash_potion",
            Self::LingeringPotion => "minecraft:lingering_potion",
            Self::Firework => "minecraft:firework_rocket",
            Self::FireCharge => "minecraft:small_fireball",
            Self::WindCharge => "minecraft:wind_charge",
        }
    }

    /// Its dispense configuration.
    fn config(self) -> DispenseConfig {
        let default = DispensePosition::Scaled {
            scale: 0.7,
            up: 0.1,
        };
        let next_centre = DispensePosition::Scaled {
            scale: 1.0,
            up: 0.0,
        };
        match self {
            Self::Arrow | Self::SpectralArrow | Self::Snowball | Self::IceBall | Self::Egg => {
                DispenseConfig {
                    position: default,
                    power: DEFAULT_POWER,
                    uncertainty: DEFAULT_UNCERTAINTY,
                    event: LAUNCH,
                    override_event: None,
                }
            }
            Self::ExperienceBottle | Self::SplashPotion | Self::LingeringPotion => DispenseConfig {
                position: default,
                power: DEFAULT_POWER * 1.25,
                uncertainty: DEFAULT_UNCERTAINTY * 0.5,
                event: LAUNCH,
                override_event: None,
            },
            Self::Firework => DispenseConfig {
                position: DispensePosition::JustOutside,
                power: 0.5,
                uncertainty: 1.0,
                event: FIREWORK_LAUNCH,
                override_event: Some(FIREWORK_LAUNCH),
            },
            Self::FireCharge => DispenseConfig {
                position: next_centre,
                power: 1.0,
                uncertainty: 6.666_666_5,
                event: FIRE_CHARGE_LAUNCH,
                override_event: Some(FIRE_CHARGE_LAUNCH),
            },
            Self::WindCharge => DispenseConfig {
                position: next_centre,
                power: 1.0,
                uncertainty: 6.666_666_5,
                event: WIND_CHARGE_LAUNCH,
                override_event: Some(WIND_CHARGE_LAUNCH),
            },
        }
    }
}

/// The dispense configuration of `stack`'s item, `None` when it is not one of the 13
/// projectile items.
pub fn config(stack: &ItemStack) -> Option<DispenseConfig> {
    let mut config = Shot::of(stack.item().name()).map(Shot::config)?;
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        // 26.4 removed the launch level events (1002, 1004, 1051 and the fire charge's
        // 1018): the behaviour plays the projectile's sound instead. 0 sends nothing.
        config.event = 0;
        config.override_event = None;
    }
    Some(config)
}

/// The spawn position of a projectile dispensed from `pos` facing `facing` with `position`.
pub fn dispense_position(pos: BlockPos, facing: Direction, position: DispensePosition) -> Vec3 {
    let [sx, sy, sz] = step(facing).map(f64::from);
    let centre = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    match position {
        DispensePosition::Scaled { scale, up } => Vec3::new(
            centre.x + scale * sx,
            centre.y + (scale * sy + up),
            centre.z + scale * sz,
        ),
        DispensePosition::JustOutside => Vec3::new(
            centre.x + sx * FIREWORK_OFFSET,
            centre.y + sy * FIREWORK_OFFSET,
            centre.z + sz * FIREWORK_OFFSET,
        ),
    }
}

/// `ProjectileDispenseBehavior.dispense` from the dispenser at `pos` facing `facing` with
/// `stack` (the chosen slot's stack, shrunk in place): the projectile, the item used, the level
/// events. Returns whether it dispensed (the caller then stores `stack` back into the slot);
/// `false` leaves everything as it was, with no level event (not a projectile item, or an
/// empty stack).
pub fn dispense(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    stack: &mut ItemStack,
) -> bool {
    if stack.is_empty() {
        return false;
    }
    let Some(shot) = Shot::of(stack.item().name()) else {
        return false;
    };
    let config = shot.config();
    let single = stack.copy_with_count(1);
    let position = dispense_position(pos, facing, config.position);
    let Some(mut entity) = as_projectile(world, shot, position, &single, facing) else {
        return false;
    };
    let [sx, sy, sz] = step(facing).map(f64::from);
    let direction = Vec3::new(sx, sy, sz);
    shoot::shoot(
        &mut entity.base,
        &mut world.context().entity_random,
        direction,
        config.power,
        config.uncertainty,
    );
    spawn_projectile(world, entity, None, Some(&single));
    stack.shrink(1);
    let outbox = &mut world.context().events.entities;
    if config.event != 0 {
        outbox.push(EntityEvent::LevelEvent {
            event: config.event,
            pos,
            data: 0,
        });
    }
    outbox.push(EntityEvent::LevelEvent {
        event: SMOKE,
        pos,
        data: facing as i32,
    });
    true
}

/// `ProjectileItem.asProjectile(level, position, stack, facing)`: the record of `shot` at
/// `position` made from `single` (a one-item copy), with no owner; not added yet. `None` only
/// when the entity type is unknown to the data.
fn as_projectile(
    world: &mut dyn BlockWorld,
    shot: Shot,
    position: Vec3,
    single: &ItemStack,
    facing: Direction,
) -> Option<Entity> {
    // Fire and wind charges draw their construction direction from the level random first.
    if matches!(shot, Shot::FireCharge | Shot::WindCharge) {
        let [sx, sy, sz] = step(facing).map(f64::from);
        let random = &mut world.context().random;
        for mean in [sx, sy, sz] {
            random.triangle(mean, CHARGE_SPREAD);
        }
    }
    let name = shot.entity_type();
    let type_id = types::type_id(name)?;
    let info = types::info(type_id)?;
    let mut projectile = Projectile::for_type(name)?;
    let id = world.context().entity_ids.next();
    let random = &mut world.context().entity_random;
    let uuid = insecure_uuid(random);
    let base = EntityBase::new(id, uuid, type_id, position, info.width, info.height);
    match &mut projectile.kind {
        ProjectileKind::Arrow(arrow) | ProjectileKind::SpectralArrow(arrow) => {
            dispensed_arrow(arrow, single);
        }
        ProjectileKind::Snowball(thrown)
        | ProjectileKind::IceBall(thrown)
        | ProjectileKind::Egg(thrown)
        | ProjectileKind::ExperienceBottle(thrown)
        | ProjectileKind::SplashPotion(thrown)
        | ProjectileKind::LingeringPotion(thrown) => thrown.stack = single.clone(),
        ProjectileKind::SmallFireball(fireball) => fireball.stack = single.clone(),
        ProjectileKind::WindCharge(charge) => {
            // `AbstractWindCharge`'s constructors: no acceleration.
            charge.acceleration_power = 0.0;
        }
        ProjectileKind::FireworkRocket(firework) => {
            *firework = new_firework(random, single);
        }
        _ => {}
    }
    Some(Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    })
}

/// `new Arrow(level, x, y, z, stack, null)` then `pickup = ALLOWED` (`ArrowItem` and
/// `SpectralArrowItem.asProjectile`): the pickup stack is the one-item copy.
fn dispensed_arrow(arrow: &mut ArrowState, single: &ItemStack) {
    arrow.item = single.clone();
    arrow.pickup = Pickup::Allowed;
}

/// `new FireworkRocketEntity(level, stack, x, y, z, true)`: life 0, motion drawn
/// (`triangle(0, 0.002297)`, 0.05, `triangle(0, 0.002297)`, replaced by the shot), lifetime
/// `10 × (1 + flight_duration) + nextInt(6) + nextInt(7)`, shot at an angle.
fn new_firework(random: &mut JavaRandom, single: &ItemStack) -> FireworkState {
    let flight = 1 + match single.get(ComponentType::FIREWORKS) {
        Some(ComponentValue::Fireworks(fireworks)) => fireworks.flight_duration,
        _ => 0,
    };
    random.triangle(0.0, 0.002_297);
    random.triangle(0.0, 0.002_297);
    let lifetime = 10 * flight + random.next_int(6) + random.next_int(7);
    FireworkState {
        life: 0,
        lifetime,
        stack: single.clone(),
        shot_at_angle: true,
        attached_to: None,
        spawning_entity: None,
    }
}

/// `OminousItemSpawner.spawnProjectile`: shoots `stack` as a projectile straight down from
/// `position`, owned by `owner`, with its dispense configuration's power and uncertainty. The
/// item's override dispense event (fire charge, wind charge, firework), if any, goes out first
/// at the position's block. Returns the projectile's entity id.
pub fn shoot_ominous(
    world: &mut dyn BlockWorld,
    position: Vec3,
    stack: &ItemStack,
    owner: u128,
) -> Option<i32> {
    let shot = Shot::of(stack.item().name())?;
    let config = shot.config();
    #[allow(clippy::cast_possible_truncation)] // saturating, like Java's `Mth.floor`
    let block = BlockPos::new(
        position.x.floor() as i32,
        position.y.floor() as i32,
        position.z.floor() as i32,
    );
    if let Some(event) = config.override_event {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::LevelEvent {
                event,
                pos: block,
                data: 0,
            });
    }
    let mut entity = as_projectile(world, shot, position, stack, Direction::Down)?;
    if let EntityKind::Projectile(projectile) = &mut entity.kind {
        projectile.common.owner = Some(owner);
    }
    shoot::shoot(
        &mut entity.base,
        &mut world.context().entity_random,
        Vec3::new(0.0, -1.0, 0.0),
        config.power,
        config.uncertainty,
    );
    Some(spawn_projectile(world, entity, None, Some(stack)))
}

#[cfg(test)]
mod tests;
