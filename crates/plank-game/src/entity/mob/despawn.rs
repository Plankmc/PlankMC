//! `Mob.checkDespawn`: peaceful removal, persistence and Paper's configured distance ranges.
//!
//! The level runs `checkDespawn` on every entity of its tick list before the entity's tick
//! (frozen entities excepted), whether or not the activation range throttles that tick. For a
//! mob whose nearest player (alive, not a spectator: Paper's `PLAYER_AFFECTS_SPAWNING`) stands
//! within the soft despawn range of its category, `noActionTime` goes back to 0 even when the
//! mob is persistent. Beyond the hard range an eligible mob leaves immediately; beyond the soft
//! range a non-persistent mob idle for more than 600 ticks draws `E.nextInt(800)`.

use plank_data::entities::MobCategory;

use super::remove_mob;
use super::species::Species;
use crate::entity::EntityKind;
use crate::entity::RemovalReason;
use crate::world::{BlockWorld, DespawnShape};

/// Paper's default soft despawn range (vanilla `MobCategory.getNoDespawnDistance`), in blocks.
pub const SOFT_DESPAWN_RANGE: f64 = 32.0;

/// `checkDespawn` of the stored mob `id` (see the module documentation).
pub fn check_despawn(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let type_id = entity.base.type_id;
    let pos = entity.base.pos;
    let category =
        crate::entity::types::info(type_id).map_or(MobCategory::Unset, |info| info.category);
    if world.context_ref().environment.difficulty == 0 && mob.species.despawns_in_peaceful() {
        remove_mob(world, id, RemovalReason::Despawn);
        return;
    }
    // `requiresCustomPersistence`: a passenger, a leashed mob, or a species rule (a bucket
    // fish, a block-carrying enderman, a raider in a raid, ...). A custom name alone does not
    // make a mob persistent: the name tag item sets `PersistenceRequired`, and only fish and
    // axolotls read the name (in `removeWhenFarAway`).
    let persistent = mob.mob.persistence_required || mob_requires_custom_persistence(entity);
    let idle = mob.mob.body.no_action_time;
    let species = mob.species.clone();
    let named = entity.base.custom_name.is_some();
    let tick_count = entity.base.tick_count;

    let nearest = world
        .players()
        .iter()
        .filter(|p| p.alive && !p.spectator)
        .map(|p| {
            let (dx, dy, dz) = (p.feet.x - pos.x, p.feet.y - pos.y, p.feet.z - pos.z);
            (dx * dx + dy * dy + dz * dz, (dx, dy, dz))
        })
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, components)| components);
    let Some(components) = nearest else {
        return;
    };
    let Some(index) = category_index(category) else {
        return;
    };
    let ranges = world.context_ref().despawn_ranges;
    // M11c1 IP: `PatrollingMonster.removeWhenFarAway(distSqr)` reads the distance.
    let dist_sqr =
        components.0 * components.0 + components.1 * components.1 + components.2 * components.2;
    let can_remove_far = remove_when_far_away(&species, named, tick_count)
        && !super::kinds::illager::patrolling_stays(&species, dist_sqr);

    if !persistent && can_remove_far && !within_range(ranges.shape, components, ranges.hard[index])
    {
        remove_mob(world, id, RemovalReason::Despawn);
        return;
    }

    if within_range(ranges.shape, components, ranges.soft[index]) {
        if let Some(EntityKind::Mob(mob)) = world
            .context()
            .entities
            .get_mut(id)
            .map(|entity| &mut entity.kind)
        {
            mob.mob.body.no_action_time = 0;
        }
    } else if !persistent
        && idle > 600
        && world.context().entity_random.next_int(800) == 0
        && can_remove_far
    {
        remove_mob(world, id, RemovalReason::Despawn);
    }
}

/// The entity's spawn reason as Paper's load reads it (`Entity.load`): the saved
/// `Paper.SpawnReason` when present, else `SPAWNER` for a mob-spawner mob
/// (`Paper.FromMobSpawner`), else `NATURAL` for a non-persistent `Animal` or fish that
/// would not despawn at distance zero, else `DEFAULT`. An entity whose reason was never
/// set (added without one, or not yet materialised by the mob codec) resolves the same
/// way, which is also Paper's generic-add default for the kinds it leaves unset.
pub(super) fn paper_spawn_reason(entity: &crate::entity::Entity) -> crate::hooks::SpawnReason {
    use crate::hooks::SpawnReason;
    if let Some(reason) = entity.base.spawn_reason {
        return reason;
    }
    let from_spawner = entity
        .base
        .unknown
        .boolean("Paper.FromMobSpawner")
        .unwrap_or(false);
    if from_spawner {
        return SpawnReason::Spawner;
    }
    if let EntityKind::Mob(mob) = &entity.kind
        && !mob.mob.persistence_required
        && (is_animal(&mob.species) || super::kinds::fish::travels_like_fish(&mob.species))
        && !remove_when_far_away(
            &mob.species,
            entity.base.custom_name.is_some(),
            entity.base.tick_count,
        )
    {
        return SpawnReason::Natural;
    }
    SpawnReason::Default
}

/// Whether the species is vanilla's `Animal` (an `AgeableMob` that is not one of the cube
/// mobs or the dolphin, which are ageable without being animals).
fn is_animal(species: &Species) -> bool {
    species.is_ageable()
        && !matches!(
            species,
            Species::Slime(_) | Species::SulfurCube(_) | Species::Dolphin(_)
        )
}

/// The raider state of a raider species (`Raider`'s fields from its saved data), for the
/// raid-aware despawn rules.
fn raider_state(species: &Species) -> Option<crate::village::raid_raider::RaiderState> {
    species.raider().map(super::species::RaiderData::state)
}

/// `Mob.requiresCustomPersistence` of a stored mob: a passenger or a leashed mob
/// (`Mob`'s own rule), or its species' rule. The spawn-cap pass skips mobs this holds
/// for, exactly as `NaturalSpawner.createState` does.
pub(super) fn mob_requires_custom_persistence(entity: &crate::entity::Entity) -> bool {
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    entity.base.vehicle.is_some()
        || mob.mob.leash.is_some()
        || requires_custom_persistence(&mob.species)
}

fn requires_custom_persistence(species: &Species) -> bool {
    // `Raider.requiresCustomPersistence`: `super`'s rule (a passenger or leash, handled by
    // the caller) or being in a raid. A mob converting to a drowned or a stray has no such
    // override in the official code and despawns like any other mob.
    if let Some(state) = raider_state(species) {
        return state.requires_custom_persistence(false);
    }
    match species {
        // ES: an enderman carrying a block.
        Species::Enderman(data) => data.carried.is_some(),
        // CU: a sulfur cube with a body item or from a bucket.
        Species::SulfurCube(data) => data.has_body || data.from_bucket,
        // FI: a fish from a bucket.
        // AX: an axolotl from a bucket.
        Species::Axolotl(data) => data.from_bucket,
        // `Tadpole.fromBucket` is always true.
        Species::Tadpole(_) => true,
        // NT: a tamed nautilus (`super.requiresCustomPersistence() || isTame()`).
        Species::Nautilus(_) | Species::ZombieNautilus(_) => {
            species.nautilus_base().is_some_and(|base| base.tame.tame)
        }
        species => super::kinds::fish::requires_custom_persistence(species),
    }
}

/// `removeWhenFarAway`: never for an animal, except a chicken jockey (M11b). A fish stays when
/// it came from a bucket or carries a custom name (`named`), and a tadpole always (it counts as
/// from a bucket); a kind's own rule (the cat and ocelot's 2400-tick grace, `tick_count`) wins
/// next.
pub(super) fn remove_when_far_away(species: &Species, named: bool, tick_count: i32) -> bool {
    if let Some(remove) = super::kinds::fish::remove_when_far_away(species, named) {
        return remove;
    }
    // `Raider.removeWhenFarAway`: never while in a raid (the patrol rule for a raidless
    // raider is the `patrolling_stays` gate in `check_despawn`).
    if let Some(state) = raider_state(species) {
        return state.remove_when_far_away(true);
    }
    if let Some(remove) = super::kinds::remove_when_far_away(species, named, tick_count) {
        return remove;
    }
    match species {
        Species::Chicken(data) => data.jockey,
        // ES: the slime is an `AgeableMob` but not an `Animal`: it keeps `Mob`'s default (so
        // do the magma cube and the sulfur cube). The dolphin is an `AgeableWaterCreature`,
        // ageable without being an `Animal` too.
        Species::Slime(_)
        | Species::MagmaCube(_)
        | Species::SulfurCube(_)
        | Species::Dolphin(_) => true,
        Species::Tadpole(_) => false,
        _ => !species.is_ageable(),
    }
}

fn category_index(category: MobCategory) -> Option<usize> {
    use MobCategory as C;
    match category {
        C::Monster => Some(0),
        C::Creature => Some(1),
        C::Ambient => Some(2),
        C::Axolotls => Some(3),
        C::UndergroundWaterCreature => Some(4),
        C::WaterCreature => Some(5),
        C::WaterAmbient => Some(6),
        C::Misc => Some(7),
        C::Unset => None,
    }
}

fn within_range(shape: DespawnShape, (dx, dy, dz): (f64, f64, f64), range: i32) -> bool {
    let range = f64::from(range.max(0));
    match shape {
        DespawnShape::Sphere => dx * dx + dy * dy + dz * dz <= range * range,
        DespawnShape::Cylinder => dx * dx + dz * dz <= range * range && dy.abs() <= range,
    }
}

#[cfg(test)]
mod tests;
