//! The sweep attack (M10 design D37): victims in the target's box inflated by (1, 0.25, 1)
//! within 3 blocks, in the index's query order, damage `1 + sweeping_damage_ratio × base`.
//!
//! `doSweepAttack` takes the living entities intersecting the inflated box (spectators never
//! match) and skips the attacker, the target, allies, marker armor stands and every entity
//! whose squared distance from the attacker (feet to feet) is 9 or more: a player inside the
//! box but farther than 3 blocks is spared (S16). M11a: stored mobs are victims too (feet to
//! feet, like players). V1: allies are spared in both directions of `Entity.isAlliedTo` (a
//! player's team, a tamed animal's owner and its owner's team), and only marker armor stands
//! are skipped: a normal stand in the box is a victim like any living entity.
//!
//! Known differences: a tamed animal whose owner is not loaded has no team.

use plank_data::shapes::Aabb;

use crate::entity::EntityKind;
use crate::entity::index::IndexEntry;
use crate::entity::static_entity::armor_stand;
use crate::world::BlockWorld;

/// The inflation of the target's box (x, y, z).
pub const INFLATE: [f64; 3] = [1.0, 0.25, 1.0];
/// Victims stay strictly inside this squared distance of the attacker.
pub const MAX_DISTANCE_SQR: f64 = 9.0;

/// `aabb` grown by `by` on each side.
fn inflate(aabb: &Aabb, by: [f64; 3]) -> Aabb {
    [
        aabb[0] - by[0],
        aabb[1] - by[1],
        aabb[2] - by[2],
        aabb[3] + by[0],
        aabb[4] + by[1],
        aabb[5] + by[2],
    ]
}

/// Whether two boxes overlap (`AABB.intersects`: strict on every axis).
fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// The team of an entry as `Entity.getTeam` reads it: a player's team id from its facts; a
/// stored entity's own scoreboard team (its `stringUUID` is the member name) when it has
/// one; else a tamed animal's root owner's team (`TamableAnimal.getTeam`).
pub(crate) fn team_of(world: &dyn BlockWorld, entry: IndexEntry) -> Option<u16> {
    match entry {
        IndexEntry::Player(id) => player_team(world, id),
        IndexEntry::Entity(id) => {
            let own = world.context_ref().entities.get(id).and_then(|entity| {
                world
                    .context_ref()
                    .teams
                    .member_id(&crate::lockstep::java_uuid(entity.base.uuid))
            });
            own.or_else(|| match root_owner(world, entry)? {
                IndexEntry::Player(id) => player_team(world, id),
                // A root owner that is itself a mob has no team modelled either.
                IndexEntry::Entity(_) => None,
            })
        }
    }
}

/// A player's team id, from the world's player facts.
fn player_team(world: &dyn BlockWorld, id: i32) -> Option<u16> {
    world
        .players()
        .iter()
        .find(|facts| facts.entity_id == id)
        .and_then(|facts| facts.team)
}

/// The owner of a tamed stored mob, one step (`TamableAnimal.getOwner`), the loaded player
/// first, then a stored entity by UUID: `None` when it is not a tamed animal or its owner is
/// not loaded.
fn owner_of(world: &dyn BlockWorld, entry: IndexEntry) -> Option<IndexEntry> {
    let IndexEntry::Entity(id) = entry else {
        return None;
    };
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let uuid = crate::entity::ai::goal::tame::tame_data(mob)?.owner?;
    if let Some(player) = world.players().iter().find(|facts| facts.uuid == uuid) {
        return Some(IndexEntry::Player(player.entity_id));
    }
    world
        .context_ref()
        .entities
        .id_of_uuid(uuid)
        .map(IndexEntry::Entity)
}

/// `OwnableEntity.getRootOwner`: the owner chain's end (bounded against a malformed cycle).
fn root_owner(world: &dyn BlockWorld, entry: IndexEntry) -> Option<IndexEntry> {
    let mut owner = owner_of(world, entry)?;
    let mut seen = vec![entry, owner];
    for _ in 0..16 {
        match owner_of(world, owner) {
            Some(next) => {
                if seen.contains(&next) {
                    break;
                }
                seen.push(next);
                owner = next;
            }
            None => break,
        }
    }
    Some(owner)
}

/// One direction of `Entity.isAlliedTo`: `considersEntityAsAlly` (`TamableAnimal`'s owner
/// rule, then the team rule `Entity.considersEntityAsAlly`).
fn considers(world: &dyn BlockWorld, first: IndexEntry, second: IndexEntry) -> bool {
    considers_bounded(world, first, second, 16)
}

/// [`considers`] with a depth bound against a malformed owner cycle. `TamableAnimal`'s rule
/// compares `other` with the ROOT owner only, then asks that one
/// (`TamableAnimal.considersEntityAsAlly` 206-220).
fn considers_bounded(
    world: &dyn BlockWorld,
    first: IndexEntry,
    second: IndexEntry,
    depth: u32,
) -> bool {
    if depth == 0 {
        return false;
    }
    if let Some(owner) = root_owner(world, first) {
        return owner == second || considers_bounded(world, owner, second, depth - 1);
    }
    world
        .context_ref()
        .teams
        .is_allied_ids(team_of(world, first), team_of(world, second))
}

/// `Entity.isAlliedTo`: itself, or either entity considering the other an ally (the source
/// tests both directions).
pub fn is_allied_to(world: &dyn BlockWorld, first: IndexEntry, second: IndexEntry) -> bool {
    first == second || considers(world, first, second) || considers(world, second, first)
}

/// `Entity.isAlliedTo` between two entity references (`MobEffectUtil.
/// addEffectToPlayersAround`'s source against a player).
pub fn is_allied_ref(
    world: &dyn BlockWorld,
    first: crate::entity::EntityRef,
    second: crate::entity::EntityRef,
) -> bool {
    let entry = |reference: crate::entity::EntityRef| match reference {
        crate::entity::EntityRef::Player(id) => IndexEntry::Player(id),
        crate::entity::EntityRef::Stored(id) => IndexEntry::Entity(id),
    };
    is_allied_to(world, entry(first), entry(second))
}

/// The sweep victims around a target with box `target_box`, for the attacker `attacker`.
///
/// Players filed in the entity index come in its query order (D6); players the level knows
/// only by their facts (not filed in the index) follow in the facts' order.
pub fn victims(
    world: &dyn BlockWorld,
    attacker: i32,
    target: IndexEntry,
    target_box: &Aabb,
) -> Vec<IndexEntry> {
    let players = world.players();
    let Some(from) = players
        .iter()
        .find(|p| p.entity_id == attacker)
        .map(|p| p.feet)
    else {
        return Vec::new();
    };
    let area = inflate(target_box, INFLATE);
    let accepted = |entry: IndexEntry| {
        if entry == target || entry == IndexEntry::Player(attacker) {
            return false;
        }
        if is_allied_to(world, IndexEntry::Player(attacker), entry) {
            return false;
        }
        match entry {
            IndexEntry::Player(id) => players.iter().any(|p| {
                p.entity_id == id
                    && !p.spectator
                    && p.feet.distance_squared(from) < MAX_DISTANCE_SQR
            }),
            IndexEntry::Entity(id) => world.context_ref().entities.get(id).is_some_and(|e| {
                let near = e.base.pos.distance_squared(from) < MAX_DISTANCE_SQR;
                match &e.kind {
                    EntityKind::Mob(_) => near,
                    // `nearby instanceof ArmorStand armorStand && armorStand.isMarker()` is
                    // the only stand skipped: a normal stand is a living victim.
                    EntityKind::Static(stored) => {
                        armor_stand::is_armor_stand(e)
                            && !armor_stand::is_marker(&stored.raw)
                            && near
                    }
                    _ => false,
                }
            }),
        }
    };
    let mut found = world.context_ref().entities.query(&area, &accepted);
    for player in players {
        let entry = IndexEntry::Player(player.entity_id);
        if !found.contains(&entry)
            && !world.context_ref().entities.index().contains(entry)
            && intersects(&player.bounding_box, &area)
            && accepted(entry)
        {
            found.push(entry);
        }
    }
    found
}
