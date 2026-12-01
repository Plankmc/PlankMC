//! The sweep attack (M10 design D37): victims in the target's box inflated by (1, 0.25, 1)
//! within 3 blocks, in the index's query order, damage `1 + sweeping_damage_ratio × base`.
//!
//! `doSweepAttack` takes the living entities intersecting the inflated box (spectators never
//! match) and skips the attacker, the target, allies, marker armor stands and every entity
//! whose squared distance from the attacker (feet to feet) is 9 or more: a player inside the
//! box but farther than 3 blocks is spared (S16). M11a: stored mobs are victims too (feet to
//! feet, like players); the armor stands of the box are not simulated as living victims yet
//! (teams neither: nobody is an ally).

use plank_data::shapes::Aabb;

use crate::entity::EntityKind;
use crate::entity::index::IndexEntry;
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
        match entry {
            IndexEntry::Player(id) => players.iter().any(|p| {
                p.entity_id == id
                    && !p.spectator
                    && p.feet.distance_squared(from) < MAX_DISTANCE_SQR
            }),
            IndexEntry::Entity(id) => world.context_ref().entities.get(id).is_some_and(|e| {
                matches!(e.kind, EntityKind::Mob(_))
                    && e.base.pos.distance_squared(from) < MAX_DISTANCE_SQR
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
