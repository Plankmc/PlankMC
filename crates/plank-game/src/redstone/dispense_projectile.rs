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
//!
//! 26.4 (`ShootProjectileDispenseBehavior`): the launch level events are gone; the behaviour
//! plays a sound instead at the dispenser block's centre moved 0.5 towards its facing, with
//! source BLOCKS, after the smoke 2000: the item's configured sound (fire charge
//! `entity.blaze.shoot` 2.0 with a trapezoid pitch, firework `entity.firework_rocket.shoot`
//! 1.0/1.2, wind charge `entity.wind_charge.throw` 0.5 with a uniform pitch) or the default
//! `block.dispenser.launch` 1.0/1.2. The volume is sampled first, then the pitch, from the
//! level random (a constant provider draws nothing). The ominous item spawner plays only an
//! explicitly configured sound, sampled the same way from the entity random, at the item's
//! exact position with source NEUTRAL, before the projectile is made.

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
use crate::world::events::SoundSource;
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
/// 26.4's default launch sound (`ShootProjectileDispenseBehavior.DEFAULT_SOUND`).
pub const DISPENSER_LAUNCH: &str = "minecraft:block.dispenser.launch";
/// The fire charge's launch sound.
pub const BLAZE_SHOOT: &str = "minecraft:entity.blaze.shoot";
/// The firework rocket's launch sound.
pub const FIREWORK_ROCKET_SHOOT: &str = "minecraft:entity.firework_rocket.shoot";
/// The wind charge's launch sound.
pub const WIND_CHARGE_THROW: &str = "minecraft:entity.wind_charge.throw";

/// A `FloatProvider` of a dispense sound's volume or pitch: a constant, a uniform range or a
/// trapezoid (`min + nextFloat × plateauEnd + nextFloat × plateauStart`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FloatProvider {
    /// `ConstantFloat`: no draw.
    Constant(f32),
    /// `UniformFloat` (`Mth.randomBetween`): one `nextFloat`.
    Uniform {
        /// Inclusive minimum.
        min: f32,
        /// Exclusive maximum.
        max: f32,
    },
    /// `TrapezoidFloat`: two `nextFloat` draws.
    Trapezoid {
        /// Minimum.
        min: f32,
        /// Maximum.
        max: f32,
        /// The flat middle.
        plateau: f32,
    },
    /// `ClampedNormalFloat`: `clamp(mean + nextGaussian × deviation, min, max)`.
    ClampedNormal {
        /// The mean.
        mean: f32,
        /// The standard deviation.
        deviation: f32,
        /// The clamp minimum.
        min: f32,
        /// The clamp maximum.
        max: f32,
    },
}

impl FloatProvider {
    /// `sample(random)`.
    pub fn sample(self, random: &mut dyn RandomSource) -> f32 {
        match self {
            Self::Constant(value) => value,
            Self::Uniform { min, max } => random.next_float_between(min, max),
            Self::Trapezoid { min, max, plateau } => {
                let range = max - min;
                let plateau_start = (range - plateau) / 2.0;
                let plateau_end = range - plateau_start;
                min + random.next_float() * plateau_end + random.next_float() * plateau_start
            }
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => {
                #[allow(clippy::cast_possible_truncation)]
                let value = mean + random.next_gaussian() as f32 * deviation;
                value.clamp(min, max)
            }
        }
    }

    /// This provider as the component codec carries it (`FloatProviders.CODEC`).
    pub fn from_component(provider: &plank_items::components::dispense::FloatProvider) -> Self {
        use plank_items::components::dispense::FloatProvider as Component;
        match provider {
            Component::Constant(value) => Self::Constant(*value),
            Component::Uniform {
                min_inclusive,
                max_exclusive,
            } => Self::Uniform {
                min: *min_inclusive,
                max: *max_exclusive,
            },
            Component::Trapezoid { min, max, plateau } => Self::Trapezoid {
                min: *min,
                max: *max,
                plateau: *plateau,
            },
            Component::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => Self::ClampedNormal {
                mean: *mean,
                deviation: *deviation,
                min: *min,
                max: *max,
            },
        }
    }
}

/// `ShootProjectileDispenseBehavior.DispenseSound`: the sound of a launch and the providers of
/// its volume and pitch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DispenseSound {
    /// The sound event's name.
    pub sound: &'static str,
    /// Volume provider (sampled first).
    pub volume: FloatProvider,
    /// Pitch provider (sampled second).
    pub pitch: FloatProvider,
}

/// `ShootProjectileDispenseBehavior.DEFAULT_SOUND`: the launch sound when the item configures
/// none.
pub const DEFAULT_SOUND: DispenseSound = DispenseSound {
    sound: DISPENSER_LAUNCH,
    volume: FloatProvider::Constant(1.0),
    pitch: FloatProvider::Constant(1.2),
};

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
    /// The launch level event of 26.3 (`None` in 26.4: the sound replaces it).
    pub event: Option<i32>,
    /// `overrideDispenseEvent`: fired by an ominous item spawner instead of the default
    /// (26.3; `None` in 26.4).
    pub override_event: Option<i32>,
    /// The launch sound data of 26.4 (`DispenseSound`; `None` when the item configures none,
    /// so the dispenser falls back to [`DEFAULT_SOUND`] and the ominous spawner is silent).
    pub sound: Option<DispenseSound>,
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
                    event: Some(LAUNCH),
                    override_event: None,
                    sound: None,
                }
            }
            Self::ExperienceBottle | Self::SplashPotion | Self::LingeringPotion => DispenseConfig {
                position: default,
                power: DEFAULT_POWER * 1.25,
                uncertainty: DEFAULT_UNCERTAINTY * 0.5,
                event: Some(LAUNCH),
                override_event: None,
                sound: None,
            },
            Self::Firework => DispenseConfig {
                position: DispensePosition::JustOutside,
                power: 0.5,
                uncertainty: 1.0,
                event: Some(FIREWORK_LAUNCH),
                override_event: Some(FIREWORK_LAUNCH),
                sound: Some(DispenseSound {
                    sound: FIREWORK_ROCKET_SHOOT,
                    volume: FloatProvider::Constant(1.0),
                    pitch: FloatProvider::Constant(1.2),
                }),
            },
            Self::FireCharge => DispenseConfig {
                position: next_centre,
                power: 1.0,
                uncertainty: 6.666_666_5,
                event: Some(FIRE_CHARGE_LAUNCH),
                override_event: Some(FIRE_CHARGE_LAUNCH),
                sound: Some(DispenseSound {
                    sound: BLAZE_SHOOT,
                    volume: FloatProvider::Constant(2.0),
                    pitch: FloatProvider::Trapezoid {
                        min: 0.8,
                        max: 1.2,
                        plateau: 0.0,
                    },
                }),
            },
            Self::WindCharge => DispenseConfig {
                position: next_centre,
                power: 1.0,
                uncertainty: 6.666_666_5,
                event: Some(WIND_CHARGE_LAUNCH),
                override_event: Some(WIND_CHARGE_LAUNCH),
                sound: Some(DispenseSound {
                    sound: WIND_CHARGE_THROW,
                    volume: FloatProvider::Constant(0.5),
                    pitch: FloatProvider::Uniform {
                        min: 0.333_333_34,
                        max: 0.5,
                    },
                }),
            },
        }
    }
}

/// The dispense configuration of `stack`'s item, `None` when it is not one of the 13
/// projectile items.
pub fn config(stack: &ItemStack) -> Option<DispenseConfig> {
    let mut config = Shot::of(stack.item().name()).map(Shot::config)?;
    if in_26_4() {
        // 26.4 removed the launch level events (1002, 1004, 1051 and the fire charge's
        // 1018): the behaviour plays the projectile's sound instead.
        config.event = None;
        config.override_event = None;
    }
    Some(config)
}

/// Whether the running version is 26.4.
fn in_26_4() -> bool {
    plank_data::game_data::current() == plank_data::GameVersion::V26_4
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
    if !spawn_shot(
        world,
        shot,
        position,
        &single,
        facing,
        config.power,
        config.uncertainty,
    ) {
        return false;
    }
    stack.shrink(1);
    let smoke = EntityEvent::LevelEvent {
        event: SMOKE,
        pos,
        data: facing as i32,
    };
    if in_26_4() {
        // 26.4: the smoke (playAnimation) first, then the behaviour's launch sound
        // (playSuccessSound): volume sampled before pitch from the level random.
        world.context().events.entities.push(smoke);
        play_launch_sound(world, pos, facing, config.sound.unwrap_or(DEFAULT_SOUND));
    } else {
        let outbox = &mut world.context().events.entities;
        if let Some(event) = config.event {
            outbox.push(EntityEvent::LevelEvent {
                event,
                pos,
                data: 0,
            });
        }
        outbox.push(smoke);
    }
    true
}

/// Makes the projectile of `shot` at `position` from the one-item `single`, shoots it along
/// `facing` with `power` and `uncertainty` and adds it spawned. The caller shrinks the
/// dispensed stack. `false` when the entity type is unknown to the data.
fn spawn_shot(
    world: &mut dyn BlockWorld,
    shot: Shot,
    position: Vec3,
    single: &ItemStack,
    facing: Direction,
    power: f32,
    uncertainty: f32,
) -> bool {
    let Some(mut entity) = as_projectile(world, shot, position, single, facing) else {
        return false;
    };
    let [sx, sy, sz] = step(facing).map(f64::from);
    let direction = Vec3::new(sx, sy, sz);
    shoot::shoot(
        &mut entity.base,
        &mut world.context().entity_random,
        direction,
        power,
        uncertainty,
    );
    spawn_projectile(world, entity, None, Some(single));
    true
}

/// `ShootProjectileDispenseBehavior.execute` with the behaviour's own numbers (26.4): the
/// projectile spawns at the dispenser centre moved `scale` along `facing` plus `offset`,
/// shot with `power` and `uncertainty`, and the stack shrinks by one. No level event or
/// sound here: the chain plays the smoke and the launch sound ([`play_shoot_sound`]) on
/// success. `false` when the item is no projectile item (the non-stopping failure).
#[allow(
    clippy::too_many_arguments,
    reason = "the behaviour's numbers travel with the shot"
)]
pub fn dispense_custom(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    stack: &mut ItemStack,
    offset: [f64; 3],
    scale: f64,
    uncertainty: f32,
    power: f32,
) -> bool {
    if stack.is_empty() {
        return false;
    }
    let Some(shot) = Shot::of(stack.item().name()) else {
        return false;
    };
    let single = stack.copy_with_count(1);
    let [sx, sy, sz] = step(facing).map(f64::from);
    let position = Vec3::new(
        f64::from(pos.x) + 0.5 + scale * sx + offset[0],
        f64::from(pos.y) + 0.5 + scale * sy + offset[1],
        f64::from(pos.z) + 0.5 + scale * sz + offset[2],
    );
    if !spawn_shot(world, shot, position, &single, facing, power, uncertainty) {
        return false;
    }
    stack.shrink(1);
    true
}

/// `ShootProjectileDispenseBehavior.playSuccessSound` for a behaviour's sound (or the
/// default launch when it configures none): the volume is sampled before the pitch from
/// the level random, then the sound plays at the dispenser block's centre moved 0.5
/// towards its facing, source BLOCKS. A direct sound holder that names no registry entry
/// plays nothing (its draws still happen, as the official argument evaluation does them).
pub fn play_shoot_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    sound: Option<&plank_items::components::dispense::DispenseSound>,
) {
    use plank_items::registry::Holder;
    // The sound's registry id (a direct holder by its name, when that is a registry
    // entry), and its volume and pitch providers; the default launch fires when the
    // behaviour configures no sound.
    let (id, volume, pitch) = if let Some(sound) = sound {
        let id = match &sound.sound {
            Holder::Reference(sound) => Some(sound.id()),
            Holder::Direct(direct) => crate::blocks::sign::sound_id(&direct.sound_id.to_string()),
        };
        (
            id,
            FloatProvider::from_component(&sound.volume),
            FloatProvider::from_component(&sound.pitch),
        )
    } else {
        (
            crate::blocks::sign::sound_id(DISPENSER_LAUNCH),
            FloatProvider::Constant(1.0),
            FloatProvider::Constant(1.2),
        )
    };
    let (volume, pitch) = {
        let random = &mut world.context().random;
        let volume = volume.sample(random);
        let pitch = pitch.sample(random);
        (volume, pitch)
    };
    let Some(id) = id else {
        return;
    };
    let [sx, sy, sz] = step(facing).map(f64::from);
    world.context().events.entities.push(EntityEvent::Sound {
        sound: id,
        source: SoundSource::Blocks,
        pos: Vec3::new(
            f64::from(pos.x) + 0.5 + 0.5 * sx,
            f64::from(pos.y) + 0.5 + 0.5 * sy,
            f64::from(pos.z) + 0.5 + 0.5 * sz,
        ),
        volume,
        pitch,
        except: None,
    });
}

/// `ShootProjectileDispenseBehavior.playSuccessSound`: the sound at the dispenser block's
/// centre moved 0.5 towards its facing, source BLOCKS, its volume sampled before its pitch
/// from the level random.
fn play_launch_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    sound: DispenseSound,
) {
    let Some(id) = crate::blocks::sign::sound_id(sound.sound) else {
        return;
    };
    let (volume, pitch) = {
        let random = &mut world.context().random;
        let volume = sound.volume.sample(random);
        let pitch = sound.pitch.sample(random);
        (volume, pitch)
    };
    let [sx, sy, sz] = step(facing).map(f64::from);
    world.context().events.entities.push(EntityEvent::Sound {
        sound: id,
        source: SoundSource::Blocks,
        pos: Vec3::new(
            f64::from(pos.x) + 0.5 + 0.5 * sx,
            f64::from(pos.y) + 0.5 + 0.5 * sy,
            f64::from(pos.z) + 0.5 + 0.5 * sz,
        ),
        volume,
        pitch,
        except: None,
    });
}

/// `OminousItemSpawner.spawnProjectile`'s `level.playSound(null, pos.x(), pos.y(), pos.z(),
/// sound, this.getSoundSource(), volume.sample(this.random), pitch.sample(this.random))`:
/// source NEUTRAL (an entity's default), the entity random, volume before pitch.
fn play_ominous_sound(world: &mut dyn BlockWorld, position: Vec3, sound: DispenseSound) {
    let Some(id) = crate::blocks::sign::sound_id(sound.sound) else {
        return;
    };
    let (volume, pitch) = {
        let random = &mut world.context().entity_random;
        let volume = sound.volume.sample(random);
        let pitch = sound.pitch.sample(random);
        (volume, pitch)
    };
    world.context().events.entities.push(EntityEvent::Sound {
        sound: id,
        source: SoundSource::Neutral,
        pos: position,
        volume,
        pitch,
        except: None,
    });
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
/// `position`, owned by `owner`, with its dispense configuration's power and uncertainty. In
/// 26.3 the item's override dispense event (fire charge, wind charge, firework), if any, goes
/// out first at the position's block; in 26.4 an explicitly configured sound plays first at the
/// exact position with source NEUTRAL, volume sampled before pitch from the entity random.
/// Returns the projectile's entity id.
pub fn shoot_ominous(
    world: &mut dyn BlockWorld,
    position: Vec3,
    stack: &ItemStack,
    owner: u128,
) -> Option<i32> {
    let shot = Shot::of(stack.item().name())?;
    let config = shot.config();
    if in_26_4() {
        // `dispenseConfig.sound().ifPresent(...)`: the default sound is not configured, so an
        // arrow, snowball, egg or potion is silent here.
        if let Some(sound) = config.sound {
            play_ominous_sound(world, position, sound);
        }
    } else if let Some(event) = config.override_event {
        #[allow(clippy::cast_possible_truncation)] // saturating, like Java's `Mth.floor`
        let block = BlockPos::new(
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        );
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
