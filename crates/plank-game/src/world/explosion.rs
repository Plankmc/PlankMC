//! Explosions (M10 design D19, D20; EN §1.11): `ServerExplosion.explode` in vanilla's steps:
//! the 1352 rays and their losses, Paper's undestroyable-block filter, the position set in
//! Java's `HashSet<BlockPos>` order ([`crate::util::java_hash`]), the victims in query order
//! with exposure, damage and knockback (players through
//! [`crate::entity::events::EntityEvent::PlayerHurt`]), the blocks (shuffled with the level
//! random, then Paper's reversed non-air list, each block's `on_explosion_hit`), the 16-stack
//! drop collectors, fire for fire explosions, and the `explode` packet work after it
//! ([`crate::entity::events::EntityEvent::Explode`]).
//!
//! W0 stub: nothing breaks or moves; the outcome is empty. TN (W3) fills it.

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// `Explosion.BlockInteraction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockInteraction {
    /// `KEEP`: no block breaks.
    Keep,
    /// `DESTROY`: blocks break and drop everything (TNT without `tnt_explosion_drop_decay`).
    Destroy,
    /// `DESTROY_WITH_DECAY`: drops decay by `1 / radius`.
    DestroyWithDecay,
    /// `TRIGGER_BLOCK`: wind charges toggle blocks (M10b).
    TriggerBlock,
}

/// What an explosion is (`ServerExplosion`'s constructor arguments).
#[derive(Debug, Clone, PartialEq)]
pub struct ExplosionParams {
    /// The centre.
    pub center: Vec3,
    /// The radius (`power`).
    pub radius: f32,
    /// A fire explosion (respawn anchors in the overworld, fireballs in M10b).
    pub fire: bool,
    /// What happens to blocks.
    pub interaction: BlockInteraction,
    /// The exploding entity (excluded from the victims), if any.
    pub source: Option<EntityRef>,
    /// The damage source (`None`: `explosion` from the source entity, or a block explosion).
    pub damage_source: Option<DamageSource>,
}

/// What an explosion did, for the `explode` packet (D20) and the callers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExplosionOutcome {
    /// The centre.
    pub center: Vec3,
    /// The radius.
    pub radius: f32,
    /// The blocks the explosion listed, in processing order.
    pub blocks: Vec<BlockPos>,
    /// The knockback recorded for players (not spectating, not creative-flying), by entity id.
    pub knockback: Vec<(i32, Vec3)>,
    /// Whether the explosion interacted with blocks (the particle choice).
    pub interacts_with_blocks: bool,
}

/// The drops of the blocks an explosion breaks, merged into stacks of up to 16 per position
/// (`ServerExplosion.addOrAppendStack`), popped after the blocks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExplosionDrops {
    /// `(position, stack)` collectors, in creation order.
    pub stacks: Vec<(BlockPos, ItemStack)>,
}

/// `ServerExplosion.explode` (D19); see the module documentation.
#[allow(
    clippy::needless_pass_by_value,
    reason = "D19 fixes the signature; TN's body consumes the parameters"
)]
pub fn explode(world: &mut dyn BlockWorld, params: ExplosionParams) -> ExplosionOutcome {
    let _ = world;
    ExplosionOutcome {
        center: params.center,
        radius: params.radius,
        ..ExplosionOutcome::default()
    }
}

/// `BlockBehaviour.onExplosionHit`'s base: the block's loot (with `explosion_radius` when the
/// interaction decays) into `drops`, `spawnAfterBreak`, the block set to air with flags 3 and
/// `was_exploded`.
pub fn default_on_explosion_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    drops: &mut ExplosionDrops,
) {
    let _ = (world, state, pos, explosion, drops);
}
