//! `minecraft:shulker_bullet` (M11c1 SK seam: the record and its codec; GS implements the
//! homing flight, the hit and the levitation).
//!
//! Saved keys after `Projectile`'s (`addAdditionalSaveData`): `Target` (a UUID, omitted
//! without a target), `Dir` (the legacy 3D direction id, omitted without one), `Steps`, `TXD`,
//! `TYD`, `TZD`. Until GS turns [`SIMULATED`] on, a stored bullet stays an opaque record.

use plank_nbt::Compound;
use plank_types::Vec3;

/// The keys the bullet's codec owns after `Projectile`'s.
pub const KEYS: &[&str] = &["Target", "Dir", "Steps", "TXD", "TYD", "TZD"];

/// Whether stored and summoned bullets become records (GS turns it on).
pub const SIMULATED: bool = false;

/// The bullet's fields (`ShulkerBullet`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShulkerBulletState {
    /// `finalTarget` (`Target`): the target's UUID.
    pub target: Option<u128>,
    /// `currentMoveDirection` (`Dir`): the legacy 3D direction id (0 down to 5 east).
    pub dir: Option<i32>,
    /// `flightSteps` (`Steps`).
    pub steps: i32,
    /// `targetDeltaX`, `targetDeltaY`, `targetDeltaZ` (`TXD`, `TYD`, `TZD`).
    pub target_delta: Vec3,
}

/// `readAdditionalSaveData`'s own part.
pub fn decode(stored: &Compound, state: &mut ShulkerBulletState) {
    state.steps = stored.int("Steps").unwrap_or(0);
    state.target_delta = Vec3::new(
        stored.double("TXD").unwrap_or(0.0),
        stored.double("TYD").unwrap_or(0.0),
        stored.double("TZD").unwrap_or(0.0),
    );
    // `Direction.LEGACY_ID_CODEC`: an id outside 0 to 5 reads as nothing.
    state.dir = stored.int("Dir").filter(|id| (0..6).contains(id));
    state.target = match stored.int_array("Target") {
        Some(parts @ [_, _, _, _]) => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    };
}

/// `addAdditionalSaveData`'s own part.
pub fn encode(out: &mut Compound, state: &ShulkerBulletState) {
    if let Some(target) = state.target {
        out.insert("Target", crate::entity::item::uuid_tag(target));
    }
    if let Some(dir) = state.dir {
        out.insert("Dir", dir);
    }
    out.insert("Steps", state.steps);
    out.insert("TXD", state.target_delta.x);
    out.insert("TYD", state.target_delta.y);
    out.insert("TZD", state.target_delta.z);
}

/// The bullet's tick (GS): nothing yet.
pub fn tick(
    world: &mut dyn crate::world::BlockWorld,
    players: &mut dyn crate::entity::players::PlayerPort,
    id: i32,
) {
    let _ = (world, players, id);
}
