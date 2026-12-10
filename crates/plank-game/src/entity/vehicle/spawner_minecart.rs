//! Spawner minecart (M11d MH): the `BaseSpawner` of a minecart, ticking at the cart's block
//! position over the spawner keys saved in the cart's compound.
//!
//! The spawner logic is the block spawner's ([`crate::block_entity::spawner`]): the saved
//! state decodes from the cart's compound, the server tick runs the same player-range, rule,
//! delay and batch steps, and the state is encoded back into the compound in place (the
//! cart's own entity keys stay as they are). The only difference is the delay-reset
//! broadcast: an entity event on the cart instead of a block event.

use crate::block_entity::spawner::{self, Spawner};
use crate::entity::EntityKind;
use crate::world::BlockWorld;

/// `MinecartSpawner.tick` after the shared cart tick: the spawner's server tick.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(pos) = cart_pos(world, id) else {
        return;
    };
    let Some(nbt) = raw(world, id).cloned() else {
        return;
    };
    let count = nbt
        .int("SpawnCount")
        .unwrap_or(spawner::DEFAULT_SPAWN_COUNT);
    let nearby = nbt
        .int("MaxNearbyEntities")
        .unwrap_or(spawner::DEFAULT_MAX_NEARBY);
    if count <= 0 || nearby <= 0 {
        return;
    }
    let range = nbt
        .int("RequiredPlayerRange")
        .unwrap_or(spawner::DEFAULT_REQUIRED_PLAYER_RANGE);
    if !spawner::near_player(world.as_dyn(), pos, range)
        || !world.context_ref().rules.spawner_blocks_work
    {
        return;
    }
    let mut spawner = Spawner::decode(&nbt);
    let before = spawner.clone();
    let _resend = spawner::server_tick(world, pos, &mut spawner, Some(id));
    if spawner != before
        && let Some(raw) = raw_mut(world, id)
    {
        spawner.encode(raw);
    }
}

/// The cart's block position (`Entity.blockPosition`).
fn cart_pos(world: &dyn BlockWorld, id: i32) -> Option<plank_types::BlockPos> {
    let pos = world.context_ref().entities.get(id)?.base.pos;
    Some(spawner::containing(pos))
}

/// The cart's stored compound.
fn raw(world: &dyn BlockWorld, id: i32) -> Option<&plank_nbt::Compound> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&vehicle.raw),
        _ => None,
    }
}

fn raw_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut plank_nbt::Compound> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&mut vehicle.raw),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
