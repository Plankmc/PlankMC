//! `Entity.move` (M10 design D10, EN §1.4): the `noPhysics` free move; the piston clamp ±0.51
//! per axis per game tick; the stuck-speed multiplier; `collide`; the step-up candidates; the
//! fall-distance clip reset; the collision flags; the supporting block; `checkFallDamage`
//! with the block's `fall_on`; the bounce (`update_entity_movement_after_fall_on`); the block
//! speed factor. Gravity and drag per type come from [`gravity_and_drag`].
//!
//! W0 stub: entities do not move. MV (W1) ports it; the M7 item sweep in
//! [`crate::entity::item`] is replaced then.

use plank_types::Vec3;

use crate::world::BlockWorld;

/// `MoverType`: who moves the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoverType {
    /// The entity's own tick.
    SelfMove,
    /// A player's move packet.
    Player,
    /// A piston (the ±0.51 clamp per tick).
    Piston,
    /// A shulker box lid.
    ShulkerBox,
    /// A shulker.
    Shulker,
}

/// Which family of gravity and drag constants an entity uses (cited to the classes, D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    /// `ItemEntity`: gravity 0.04, drag 0.98.
    Item,
    /// `ExperienceOrb`: gravity 0.03, drag 0.98.
    ExperienceOrb,
    /// `FallingBlockEntity`: gravity 0.04, drag 0.98.
    FallingBlock,
    /// `PrimedTnt`: gravity 0.04, drag 0.98.
    PrimedTnt,
}

/// `(getDefaultGravity, getAirDrag)` of a motion kind.
pub const fn gravity_and_drag(kind: MotionKind) -> (f64, f32) {
    match kind {
        MotionKind::ExperienceOrb => (0.03, 0.98),
        MotionKind::Item | MotionKind::FallingBlock | MotionKind::PrimedTnt => (0.04, 0.98),
    }
}

/// The `causeFallDamage(distance, multiplier, source)` a block's `fall_on` asks for (D10,
/// D25): hay 0.2, slime 0 unless sneaking, beds and shelf mushrooms half the distance,
/// pointed dripstone +2.5 and twice with `stalagmite`.
#[derive(Debug, Clone, PartialEq)]
pub struct FallDamage {
    /// The fall distance counted.
    pub distance: f64,
    /// The damage multiplier.
    pub multiplier: f32,
    /// The `minecraft:damage_type` key.
    pub kind: &'static str,
}

impl FallDamage {
    /// Vanilla's base `fallOn`: the whole fall, multiplier 1, `minecraft:fall`.
    pub const fn plain(distance: f64) -> Self {
        Self {
            distance,
            multiplier: 1.0,
            kind: "minecraft:fall",
        }
    }
}

/// `Entity.move(mover, delta)` of the stored entity `id`: position, collision flags, fall
/// distance and the block reactions, in vanilla's order.
pub fn move_entity(world: &mut dyn BlockWorld, id: i32, mover: MoverType, delta: Vec3) {
    let _ = (world, id, mover, delta);
}

/// `Entity.moveTowardsClosestSpace(x, y, z)` of the stored entity `id`, with the entity
/// random.
pub fn move_towards_closest_space(world: &mut dyn BlockWorld, id: i32, at: Vec3) {
    let _ = (world, id, at);
}
