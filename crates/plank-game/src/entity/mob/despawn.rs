//! `Mob.checkDespawn`, the part M11a needs: the reset of `noActionTime` near a player.
//!
//! The level runs `checkDespawn` on every entity of its tick list before the entity's tick
//! (frozen entities excepted), whether or not the activation range throttles that tick. For a
//! mob whose nearest player (alive, not a spectator: Paper's `PLAYER_AFFECTS_SPAWNING`) stands
//! within the soft despawn range of its category, `noActionTime` goes back to 0, persistent
//! or not. Paper's default soft range is the vanilla no-despawn distance, 32 blocks, as an
//! ellipsoid whose axes are all 32 (a sphere): the reset applies when the squared distance
//! between the feet is at most 32². Without it `noActionTime` climbs past 100 and the
//! wandering goals (`RandomStrollGoal` and its kin) stop starting.
//!
//! # Gaps
//!
//! Despawning itself lands with spawning (M11b): the peaceful discard, the hard range's
//! instant despawn and the soft range's random despawn of a mob idle for 600 ticks, the
//! per-category `despawn-ranges` and the cylinder shape of Paper's world configuration, and
//! the `affectsSpawning` player flag (always on here).

use crate::entity::EntityKind;
use crate::world::BlockWorld;

/// Paper's default soft despawn range (vanilla `MobCategory.getNoDespawnDistance`), in blocks.
pub const SOFT_DESPAWN_RANGE: f64 = 32.0;

/// `checkDespawn` of the stored mob `id` (see the module documentation).
pub fn check_despawn(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if !matches!(entity.kind, EntityKind::Mob(_)) {
        return;
    }
    let pos = entity.base.pos;
    let limit = SOFT_DESPAWN_RANGE * SOFT_DESPAWN_RANGE;
    let near = world
        .players()
        .iter()
        .filter(|p| p.alive && !p.spectator)
        .any(|p| {
            let (dx, dy, dz) = (p.feet.x - pos.x, p.feet.y - pos.y, p.feet.z - pos.z);
            dx * dx + dz * dz + dy * dy <= limit
        });
    if !near {
        return;
    }
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        mob.mob.body.no_action_time = 0;
    }
}

#[cfg(test)]
mod tests;
