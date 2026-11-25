//! Area effect clouds (M10b design B25; vanilla `AreaEffectCloud`; X1 S11, S13): a lingering
//! potion's cloud (or a summoned one). It waits while its age is below `wait_time` (synched
//! index 9), then shrinks by `radius_per_tick` each tick and, every 5 ticks, applies its
//! effects to the living entities inside its radius that are not in the reapplication map;
//! each application shrinks it by `radius_on_use` and lengthens it by `duration_on_use`; it is
//! removed past `duration + wait_time` or below radius 0.5. Its age is the entity's tick count
//! (saved as `Age`).
//!
//! Clouds follow their activation type (misc, inferred) and are compared within 16 blocks per
//! axis.
//!
//! **Stubs (W1a):** [`tick`] does nothing, [`spawn_from_potion`] spawns nothing, the codec is an
//! opaque round trip ([`decode`] keeps every own key as an unknown key, [`encode`] writes
//! nothing). PT (W2) fills them.

use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::players::PlayerPort;
use super::{Entity, EntityKind};
use crate::world::BlockWorld;

/// A cloud's default radius (`Radius`).
pub const DEFAULT_RADIUS: f32 = 3.0;
/// A cloud's default duration (`Duration`).
pub const DEFAULT_DURATION: i32 = 600;
/// A cloud's default wait time (`WaitTime`).
pub const DEFAULT_WAIT_TIME: i32 = 20;
/// A cloud's default reapplication delay (`ReapplicationDelay`).
pub const DEFAULT_REAPPLICATION_DELAY: i32 = 20;

/// `AreaEffectCloud`'s fields beyond the [`super::EntityBase`] (B8, B14, B25).
#[derive(Debug, Clone, PartialEq)]
pub struct AreaEffectCloud {
    /// `Duration`.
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

/// One cloud tick (`AreaEffectCloud.tick`), when active.
///
/// Stub (W1a): nothing; PT fills it.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = (world, players, id);
}

/// Decodes a stored `minecraft:area_effect_cloud` (`type_id`) into a record (its id is
/// assigned by the caller); `None` without a valid `Pos`.
///
/// Stub (W1a): the common keys, every other key kept as unknown, the defaults.
pub fn decode(stored: &Compound, type_id: i32) -> Option<Box<Entity>> {
    let base = super::nbt::decode_common(stored, type_id, &[])?;
    Some(Box::new(Entity {
        base,
        kind: EntityKind::AreaEffectCloud(AreaEffectCloud::default()),
    }))
}

/// Writes the cloud's own keys into `out` (`Age`, `Duration`, `WaitTime`,
/// `ReapplicationDelay`, `DurationOnUse`, `RadiusOnUse`, `RadiusPerTick`, `Radius`, `Owner`,
/// `custom_particle`, `potion_contents`, `potion_duration_scale`).
///
/// Stub (W1a): writes nothing (the stored keys come back as unknown keys).
pub fn encode(out: &mut Compound, cloud: &AreaEffectCloud) {
    let _ = (out, cloud);
}

/// A lingering potion's cloud (B25): at `pos` (the hit entity's position or the potion's own),
/// owner the potion's living owner (a UUID), radius 3.0, radius on use −0.5, duration 600, wait 10,
/// radius per tick −radius/600, the potion's components from `potion`; none for a potion
/// without effects (Paper). Returns the cloud's entity id.
///
/// Stub (W1a): `None`, nothing spawned; PT fills it.
pub fn spawn_from_potion(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    owner: Option<u128>,
    potion: &ItemStack,
) -> Option<i32> {
    let _ = (world, pos, owner, potion);
    None
}
