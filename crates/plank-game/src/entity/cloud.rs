//! Area effect clouds (M10b design B25; vanilla `AreaEffectCloud` with Paper's apply event;
//! X1 S11, S13): a lingering potion's cloud ([`spawn_from_potion`]) or a summoned one.
//!
//! # The tick (`AreaEffectCloud.tick`, server side)
//!
//! After the entity base tick (the fluid update, burning, the discard below the level):
//!
//! 1. A cloud with a finite duration is discarded once `age − wait_time ≥ duration` (its age is
//!    the entity's tick count, saved as `Age`).
//! 2. While `age < wait_time` it waits (the trackers' data 9, derived from the age by the
//!    view) and does nothing else.
//! 3. The radius changes by `radius_per_tick`; below 0.5 the cloud is discarded.
//! 4. Every 5 ticks of age: the reapplication map drops the entries whose time came; a cloud
//!    without effects clears it; otherwise the living entities (players and mobs; no spectators, none dead)
//!    whose box meets the cloud's box, that are not in the map, alive, that can take at least
//!    one of the effects (`canBeAffected`), and whose position is within the radius sideways
//!    are collected first (Paper's apply event), then every collected one is put in the map
//!    until `age + reapplication_delay` and gets every effect (the potion's and
//!    the custom ones, durations × `potion_duration_scale` floored, at least 1): instant ones
//!    at scale 0.5 ([`instant_effect`]), the others as they are; after each one the
//!    radius changes by `radius_on_use` (below 0.5: discarded and the pass returns) and a
//!    finite duration by `duration_on_use` (0 or less: discarded).
//!
//! The box follows the radius (`2 × radius` wide, 0.5 high, centred on the position). The
//! trackers' radius, waiting flag and particle are the view's (`plank-app`), from these fields.
//!
//! A lingering potion's cloud (X1 S11): radius 3, radius on use −0.5, duration 600, wait 10,
//! radius per tick −3/600, the potion's `potion_contents` and `potion_duration_scale`; applied
//! at age 10 and 30 on a player standing in it, gone before age 200.

use plank_items::ItemStack;
use plank_items::codec::Codec;
use plank_items::components::potion::PotionContents;
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::physics::{fluid, inside};
use super::players::PlayerPort;
use super::potion_targets::{
    PotionTarget, add_effect, can_be_affected, instant_effect, resolve_owner, targets_in,
};
use super::projectile::potion;
use super::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason, add_fresh_entity};
use crate::entity::item::uuid_tag;
use crate::living::effects::behaviour::is_instantaneous;
use crate::living::effects::{INFINITE_DURATION, MobEffectInstance};
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;

/// A cloud's default radius (`Radius`).
pub const DEFAULT_RADIUS: f32 = 3.0;
/// A cloud's default duration (`Duration`): infinite.
pub const DEFAULT_DURATION: i32 = INFINITE_DURATION;
/// A cloud's default wait time (`WaitTime`).
pub const DEFAULT_WAIT_TIME: i32 = 20;
/// A cloud's default reapplication delay (`ReapplicationDelay`).
pub const DEFAULT_REAPPLICATION_DELAY: i32 = 20;
/// A lingering potion's cloud: duration.
pub const LINGERING_DURATION: i32 = 600;
/// A lingering potion's cloud: wait time.
pub const LINGERING_WAIT_TIME: i32 = 10;
/// A lingering potion's cloud: radius change per application.
pub const LINGERING_RADIUS_ON_USE: f32 = -0.5;
/// Below this radius a cloud is removed.
pub const MIN_RADIUS: f32 = 0.5;
/// The largest radius (`setRadius` clamps to [0, 32]).
pub const MAX_RADIUS: f32 = 32.0;
/// A cloud's height.
pub const HEIGHT: f32 = 0.5;
/// Ticks between two application passes.
pub const APPLICATION_INTERVAL: i32 = 5;
/// The health scale of a cloud's instant effects.
pub const INSTANT_SCALE: f64 = 0.5;

/// A cloud's own keys (after the common ones).
const CLOUD_KEYS: &[&str] = &[
    "Age",
    "Duration",
    "WaitTime",
    "ReapplicationDelay",
    "DurationOnUse",
    "RadiusOnUse",
    "RadiusPerTick",
    "Radius",
    "custom_particle",
    "Owner",
    "potion_contents",
    "potion_duration_scale",
];

/// `AreaEffectCloud`'s fields beyond the [`super::EntityBase`] (B8, B14, B25).
#[derive(Debug, Clone, PartialEq)]
pub struct AreaEffectCloud {
    /// `Duration` (`-1`: infinite).
    pub duration: i32,
    /// `WaitTime`.
    pub wait_time: i32,
    /// `ReapplicationDelay`.
    pub reapplication_delay: i32,
    /// `DurationOnUse`.
    pub duration_on_use: i32,
    /// `RadiusOnUse`.
    pub radius_on_use: f32,
    /// `RadiusPerTick`.
    pub radius_per_tick: f32,
    /// `Radius` (synched index 8).
    pub radius: f32,
    /// `Owner`: the living owner's UUID.
    pub owner: Option<u128>,
    /// `custom_particle`, kept as stored (synched index 10 when set).
    pub custom_particle: Option<Tag>,
    /// `potion_contents`, kept as stored.
    pub potion_contents: Option<Tag>,
    /// `potion_duration_scale` (default 1.0).
    pub potion_duration_scale: f32,
    /// The reapplication map: entity id and the tick count it may be affected again at (not
    /// saved).
    pub victims: Vec<(i32, i32)>,
}

impl Default for AreaEffectCloud {
    fn default() -> Self {
        Self {
            duration: DEFAULT_DURATION,
            wait_time: DEFAULT_WAIT_TIME,
            reapplication_delay: DEFAULT_REAPPLICATION_DELAY,
            duration_on_use: 0,
            radius_on_use: 0.0,
            radius_per_tick: 0.0,
            radius: DEFAULT_RADIUS,
            owner: None,
            custom_particle: None,
            potion_contents: None,
            potion_duration_scale: 1.0,
            victims: Vec::new(),
        }
    }
}

impl AreaEffectCloud {
    /// The stored `potion_contents`, decoded (empty contents when absent or unreadable).
    pub fn contents(&self) -> PotionContents {
        self.potion_contents
            .as_ref()
            .and_then(|tag| PotionContents::decode(&NbtOps, tag).ok())
            .unwrap_or_default()
    }
}

/// Whether `target` is within `radius` of `centre` sideways: vanilla's distance check
/// (`xd² + zd² <= radius²`).
fn within_radius(target: &PotionTarget, centre: Vec3, radius: f32) -> bool {
    let (dx, dz) = (target.feet.x - centre.x, target.feet.z - centre.z);
    dx * dx + dz * dz <= f64::from(radius * radius)
}

/// `setRadius` and `refreshDimensions`: the radius clamped to [0, 32], the box `2 × radius`
/// wide.
pub fn set_radius(base: &mut EntityBase, cloud: &mut AreaEffectCloud, radius: f32) {
    cloud.radius = radius.clamp(0.0, MAX_RADIUS);
    base.width = cloud.radius * 2.0;
    base.height = HEIGHT;
}

/// Paper's `AreaEffectCloud.inactiveTick`: a cloud past its duration goes.
pub fn inactive_tick(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, cloud)) = cloud_mut(world, id) else {
        return;
    };
    if cloud.duration != INFINITE_DURATION
        && base.tick_count.wrapping_sub(cloud.wait_time) >= cloud.duration
    {
        discard(world, id);
    }
}

/// One cloud tick (`AreaEffectCloud.tick`), when active; see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    inside::base_tick_stored(world, id, heights.in_lava);
    let Some((base, cloud)) = cloud_mut(world, id) else {
        return;
    };
    let age = base.tick_count;
    if cloud.duration != INFINITE_DURATION && age.wrapping_sub(cloud.wait_time) >= cloud.duration {
        discard(world, id);
        return;
    }
    if age < cloud.wait_time {
        return;
    }
    let mut radius = cloud.radius;
    if cloud.radius_per_tick != 0.0 {
        radius += cloud.radius_per_tick;
        if radius < MIN_RADIUS {
            discard(world, id);
            return;
        }
        set_radius(base, cloud, radius);
    }
    if age % APPLICATION_INTERVAL != 0 {
        return;
    }
    cloud.victims.retain(|&(_, until)| age < until);
    let contents = cloud.contents();
    if !potion::has_effects(&contents) {
        cloud.victims.clear();
        return;
    }
    let effects = scaled_effects(&contents, cloud.potion_duration_scale);
    let (centre, area, owner_uuid) = (base.pos, base.bounding_box(), cloud.owner);
    let victims: Vec<i32> = cloud.victims.iter().map(|&(victim, _)| victim).collect();
    // `getEntitiesOfClass(LivingEntity.class, box)`: players and mobs in query order; a
    // victim must be unmarked, affected by potions, able to take at least one of the effects
    // and within the radius sideways.
    let affected: Vec<PotionTarget> = targets_in(&*world, &*players, &area)
        .into_iter()
        .filter(|target| !victims.contains(&target.entity.id()))
        .filter(|target| {
            effects
                .iter()
                .any(|effect| can_be_affected(target, effect.effect))
        })
        // Paper's apply event collects against the radius of the scan's start...
        .filter(|target| within_radius(target, centre, radius))
        .collect();
    let owner = resolve_owner(world.as_dyn(), &*players, owner_uuid);
    for target in affected {
        let Some((_, cloud)) = cloud_mut(world, id) else {
            return;
        };
        cloud.victims.push((
            target.entity.id(),
            age.wrapping_add(cloud.reapplication_delay),
        ));
        for effect in &effects {
            if is_instantaneous(effect.effect) {
                instant_effect(
                    world,
                    players,
                    &target,
                    effect.effect,
                    effect.amplifier,
                    INSTANT_SCALE,
                    EntityRef::Stored(id),
                    owner,
                );
            } else {
                add_effect(
                    world,
                    players,
                    &target,
                    effect.clone(),
                    EntityRef::Stored(id),
                );
            }
        }
        let Some((base, cloud)) = cloud_mut(world, id) else {
            return;
        };
        if cloud.radius_on_use != 0.0 {
            radius += cloud.radius_on_use;
            if radius < MIN_RADIUS {
                discard(world, id);
                return;
            }
            set_radius(base, cloud, radius);
        }
        if cloud.duration_on_use != 0 && cloud.duration != INFINITE_DURATION {
            cloud.duration = cloud.duration.wrapping_add(cloud.duration_on_use);
            if cloud.duration <= 0 {
                discard(world, id);
                return;
            }
        }
    }
}

/// `PotionContents.forEachEffect(consumer, scale)`: every effect with its duration × `scale`
/// floored, at least 1 (infinite and zero durations kept: `withScaledDuration`).
pub fn scaled_effects(contents: &PotionContents, scale: f32) -> Vec<MobEffectInstance> {
    potion::all_effects(contents)
        .into_iter()
        .map(|mut effect| {
            effect.duration = scaled_duration(effect.duration, scale);
            effect
        })
        .collect()
}

/// `max(floor(duration × scale), 1)` in floats, infinite and zero durations kept.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "vanilla's float arithmetic and Mth.floor"
)]
pub fn scaled_duration(duration: i32, scale: f32) -> i32 {
    if duration == INFINITE_DURATION || duration == 0 {
        return duration;
    }
    ((duration as f32 * scale).floor() as i32).max(1)
}

fn cloud_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<(&mut EntityBase, &mut AreaEffectCloud)> {
    match world.context().entities.get_mut(id)? {
        Entity {
            base,
            kind: EntityKind::AreaEffectCloud(cloud),
        } if base.is_alive() => Some((base, cloud)),
        _ => None,
    }
}

fn discard(world: &mut dyn BlockWorld, id: i32) {
    super::remove_entity(world, id, RemovalReason::Discarded);
}

// =============================================================================================
// The codec
// =============================================================================================

/// Decodes a stored `minecraft:area_effect_cloud` (`type_id`) into a record (its id is
/// assigned by the caller); `None` without a valid `Pos`. Vanilla's defaults: age 0,
/// infinite duration, wait 20, reapplication 20, radius 3.
pub fn decode(stored: &Compound, type_id: i32) -> Option<Box<Entity>> {
    let mut base = super::nbt::decode_common(stored, type_id, CLOUD_KEYS)?;
    base.tick_count = stored.int("Age").unwrap_or(0);
    let mut cloud = AreaEffectCloud {
        duration: stored.int("Duration").unwrap_or(DEFAULT_DURATION),
        wait_time: stored.int("WaitTime").unwrap_or(DEFAULT_WAIT_TIME),
        reapplication_delay: stored
            .int("ReapplicationDelay")
            .unwrap_or(DEFAULT_REAPPLICATION_DELAY),
        duration_on_use: stored.int("DurationOnUse").unwrap_or(0),
        radius_on_use: stored.float("RadiusOnUse").unwrap_or(0.0),
        radius_per_tick: stored.float("RadiusPerTick").unwrap_or(0.0),
        radius: DEFAULT_RADIUS,
        owner: read_uuid(stored, "Owner"),
        custom_particle: stored.get("custom_particle").cloned(),
        potion_contents: stored.get("potion_contents").cloned(),
        potion_duration_scale: stored.float("potion_duration_scale").unwrap_or(1.0),
        victims: Vec::new(),
    };
    let radius = stored.float("Radius").unwrap_or(DEFAULT_RADIUS);
    set_radius(&mut base, &mut cloud, radius);
    Some(Box::new(Entity {
        base,
        kind: EntityKind::AreaEffectCloud(cloud),
    }))
}

/// Writes the cloud's own keys into `out` in vanilla's order: `Age` (the tick count of
/// `base`), `Duration`, `WaitTime`, `ReapplicationDelay`, `DurationOnUse`, `RadiusOnUse`,
/// `RadiusPerTick`, `Radius`, `custom_particle` (when set), `Owner` (when set),
/// `potion_contents` (when set), `potion_duration_scale` (when not 1).
pub fn encode(out: &mut Compound, base: &EntityBase, cloud: &AreaEffectCloud) {
    out.insert("Age", base.tick_count);
    out.insert("Duration", cloud.duration);
    out.insert("WaitTime", cloud.wait_time);
    out.insert("ReapplicationDelay", cloud.reapplication_delay);
    out.insert("DurationOnUse", cloud.duration_on_use);
    out.insert("RadiusOnUse", cloud.radius_on_use);
    out.insert("RadiusPerTick", cloud.radius_per_tick);
    out.insert("Radius", cloud.radius);
    if let Some(particle) = &cloud.custom_particle {
        out.insert("custom_particle", particle.clone());
    }
    if let Some(owner) = cloud.owner {
        out.insert("Owner", uuid_tag(owner));
    }
    if let Some(contents) = &cloud.potion_contents {
        out.insert("potion_contents", contents.clone());
    }
    #[allow(
        clippy::float_cmp,
        reason = "vanilla writes the scale when it is not exactly 1"
    )]
    if cloud.potion_duration_scale != 1.0 {
        out.insert("potion_duration_scale", cloud.potion_duration_scale);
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

// =============================================================================================
// A lingering potion's cloud
// =============================================================================================

/// A lingering potion's cloud (B25): at `pos` (the hit entity's position or the potion's own),
/// owner the potion's living owner (a UUID), radius 3.0, radius on use −0.5, duration 600, wait
/// 10, radius per tick −radius/600, the potion's `potion_contents` and
/// `potion_duration_scale` from `potion`; none for a potion without effects (Paper). Added at
/// once (paired with its viewers when the outbox is drained). Returns the cloud's entity id.
pub fn spawn_from_potion(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    owner: Option<u128>,
    potion: &ItemStack,
) -> Option<i32> {
    let contents = potion::contents_of(potion);
    if !potion::has_effects(&contents) {
        return None;
    }
    let type_id = super::types::type_id("minecraft:area_effect_cloud")?;
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let mut base = EntityBase::new(id, uuid, type_id, pos, DEFAULT_RADIUS * 2.0, HEIGHT);
    let mut cloud = AreaEffectCloud {
        owner,
        radius_on_use: LINGERING_RADIUS_ON_USE,
        duration: LINGERING_DURATION,
        wait_time: LINGERING_WAIT_TIME,
        potion_contents: (contents != PotionContents::default())
            .then(|| contents.encode(&NbtOps).ok())
            .flatten(),
        potion_duration_scale: potion::duration_scale_of(potion),
        ..AreaEffectCloud::default()
    };
    set_radius(&mut base, &mut cloud, DEFAULT_RADIUS);
    #[allow(
        clippy::cast_precision_loss,
        reason = "vanilla's float of the duration"
    )]
    let per_tick = -cloud.radius / cloud.duration as f32;
    cloud.radius_per_tick = per_tick;
    Some(add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::AreaEffectCloud(cloud),
        },
    ))
}

/// The dragon's breath particle as its stored `custom_particle` (`PowerParticleOption` of
/// `minecraft:dragon_breath` with power 1): the type and the power, as the particle codec
/// writes them.
pub fn dragon_breath_particle() -> Tag {
    Tag::Compound(
        Compound::new()
            .with("type", "minecraft:dragon_breath")
            .with("power", 1.0_f32),
    )
}

/// The instant damage effect of a dragon breath cloud: its amplifier and duration before the
/// 0.25 duration scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreathEffect {
    /// The effect amplifier (0 for the flaming phase, 1 for the dragon fireball).
    pub amplifier: i32,
    /// The effect duration (0 for the flaming phase, 1 for the dragon fireball).
    pub duration: i32,
}

/// A dragon's breath cloud (the dragon fireball's hit or the sitting flaming phase): at `pos`,
/// owned by `owner`, radius `radius` growing by `radius_per_tick` each tick, lasting
/// `duration` ticks, with the instant damage `effect` (scaled by 0.25) and the dragon breath
/// particle. `None` when the effect cannot be written. Returns the cloud's entity id.
pub fn spawn_dragon_breath(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    owner: Option<u128>,
    radius: f32,
    duration: i32,
    radius_per_tick: f32,
    effect: BreathEffect,
) -> Option<i32> {
    let instant_damage =
        plank_items::registry::Ref::<plank_items::registry::MobEffects>::from_name(
            "minecraft:instant_damage",
        )?;
    let contents = PotionContents {
        custom_effects: vec![plank_items::components::potion::MobEffectInstance {
            effect: instant_damage,
            details: plank_items::components::potion::EffectDetails {
                amplifier: effect.amplifier,
                duration: effect.duration,
                ..plank_items::components::potion::EffectDetails::default()
            },
        }],
        ..PotionContents::default()
    };
    let potion_contents = contents.encode(&NbtOps).ok()?;
    let type_id = super::types::type_id("minecraft:area_effect_cloud")?;
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let mut base = EntityBase::new(id, uuid, type_id, pos, radius * 2.0, HEIGHT);
    let mut cloud = AreaEffectCloud {
        owner,
        duration,
        radius_per_tick,
        potion_contents: Some(potion_contents),
        custom_particle: Some(dragon_breath_particle()),
        potion_duration_scale: DRAGON_BREATH_DURATION_SCALE,
        ..AreaEffectCloud::default()
    };
    set_radius(&mut base, &mut cloud, radius);
    Some(add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::AreaEffectCloud(cloud),
        },
    ))
}

/// The health scale of a dragon breath cloud's effects (`setPotionDurationScale(0.25F)`).
pub const DRAGON_BREATH_DURATION_SCALE: f32 = 0.25;

#[cfg(test)]
mod tests;
