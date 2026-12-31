//! The attributes a player syncs (M10 design D21): `update_attributes` snapshots built from
//! the player's attribute map (`plank_game::attribute`), the pairing snapshot, the dirty sync
//! of each tracker pass, sprinting and the player tick's attribute work.
//!
//! The map lives in the player's living state; this part only decides when it is read. A
//! fresh player's instances are created by its first entity tick, so its first pairing bundle
//! has no `update_attributes` (capture lines 266-269); the first sync after that tick lists
//! what the tick created. A loaded player's saved instances are dirty from the load: the first
//! pass sends them alone, before the first tick adds the equipment's modifiers (Paper's
//! cross-load capture: two `update_attributes`). Dirty attributes go out in registry order (Paper's order is a hash
//! order that changes between server starts, S19).

#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;

use plank_game::attribute::map::{AttributeInstance, AttributeMap};

/// `minecraft:attribute` id of `name`: its place in the generated attribute table, which
/// follows the registry (the canonical one in both served versions; an older client's ids are
/// translated with the packet).
pub(super) fn attribute_id(name: &str) -> i32 {
    plank_data::attributes::attribute_id(name).map_or_else(
        || panic!("attribute {name} is in the generated registry"),
        i32::from,
    )
}

/// The tracker's side of a player's attributes.
#[derive(Debug, Clone, Default)]
pub(super) struct Attributes {
    /// The first sync after the player's first entity tick is due: it opens the change pass
    /// at once (capture line 275).
    pub(super) initial_due: bool,
}

/// `AttributeSnapshot` of one instance: its base and every modifier in insertion order.
fn snapshot(id: i32, instance: &AttributeInstance) -> AttributeSnapshot {
    AttributeSnapshot {
        attribute: VarInt(id),
        base: instance.base,
        modifiers: instance
            .modifiers
            .iter()
            .filter_map(|(modifier, _)| {
                Some(AttributeModifier {
                    id: Identifier::parse(&modifier.id).ok()?,
                    amount: modifier.amount,
                    operation: VarInt(modifier.operation.id()),
                })
            })
            .collect(),
    }
}

/// `getSyncableAttributes`: the pairing bundle's snapshot (every created syncable instance).
pub(super) fn pairing(map: &AttributeMap) -> Vec<AttributeSnapshot> {
    map.syncable_entries()
        .map(|(id, _, instance)| snapshot(i32::from(id), instance))
        .collect()
}

/// `getAttributesToSync` drained: the dirty syncable instances, in registry order.
pub(super) fn take_sync(map: &mut AttributeMap) -> Vec<AttributeSnapshot> {
    map.take_dirty()
        .into_iter()
        .filter_map(|name| {
            map.instance(&name)
                .map(|instance| snapshot(attribute_id(&name), instance))
        })
        .collect()
}

/// M11a: a mob's pairing snapshot ([`pairing`]) for the entity code.
pub(in crate::game) fn attribute_snapshots(map: &AttributeMap) -> Vec<AttributeSnapshot> {
    pairing(map)
}

/// The `update_attributes` snapshots of the syncable instances that differ between `last`
/// and `current`, in registry order: a static entity's equipment modifiers.
pub(in crate::game) fn changed_snapshots(
    last: &AttributeMap,
    current: &AttributeMap,
) -> Vec<AttributeSnapshot> {
    current
        .syncable_entries()
        .filter(|(_, name, instance)| last.instance(name) != Some(*instance))
        .map(|(id, _, instance)| snapshot(i32::from(id), instance))
        .collect()
}

/// M11a: a mob's attributes to sync, drained: their names (to mark them again when no update
/// runs) and their snapshots, in registry order.
pub(in crate::game) fn dirty_attribute_names(
    map: &mut AttributeMap,
) -> (Vec<String>, Vec<AttributeSnapshot>) {
    let names = map.take_dirty();
    let snapshots = names
        .iter()
        .filter_map(|name| {
            map.instance(name)
                .map(|instance| snapshot(attribute_id(name), instance))
        })
        .collect();
    (names, snapshots)
}

/// `LivingEntity.setSprinting`'s modifier (dirty when added, or when removed while there).
pub(super) fn set_sprinting(player: &mut Player, sprinting: bool) {
    plank_game::attribute::player::set_sprinting(&mut player.living_mut().attributes, sprinting);
}

/// The attribute part of a player's entity tick: the game-mode range modifiers and the frost
/// check's movement speed lookup.
pub(super) fn player_tick(player: &mut Player) {
    let creative = player.game_mode() == plank_types::GameMode::Creative;
    plank_game::attribute::player::player_tick(&mut player.living_mut().attributes, creative);
}
