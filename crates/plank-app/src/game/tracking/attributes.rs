//! The attributes a player syncs (M10 design D21): `update_attributes` snapshots built from
//! the player's attribute map (`plank_game::attribute`), the pairing snapshot, the dirty sync
//! of each tracker pass, sprinting and the player tick's attribute work.
//!
//! The map lives in the player's living state; this part only decides when it is read. A
//! fresh player's instances are created by its first entity tick, so its first pairing bundle
//! has no `update_attributes` (capture lines 266-269); the first sync after that tick lists
//! what the tick created. Dirty attributes go out in registry order (Paper's order is a hash
//! order that changes between server starts, S19).

#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;

use plank_game::attribute::definitions::names;
use plank_game::attribute::map::{AttributeInstance, AttributeMap};

/// `minecraft:attribute` id of `name`.
pub(super) fn attribute_id(name: &str) -> i32 {
    static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or_else(|| panic!("attribute {name} is in the generated registry"))
}

/// The tracker's side of a player's attributes.
#[derive(Debug, Clone, Default)]
pub(super) struct Attributes {
    /// The first sync after the player's first entity tick is due: it opens the change pass
    /// at once (capture line 275).
    pub(super) initial_due: bool,
}

/// `AttributeSnapshot` of one instance: its base and every modifier in insertion order.
fn snapshot(name: &str, instance: &AttributeInstance) -> AttributeSnapshot {
    AttributeSnapshot {
        attribute: VarInt(attribute_id(name)),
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
    map.syncable_instances()
        .into_iter()
        .map(|(name, instance)| snapshot(name, instance))
        .collect()
}

/// `getAttributesToSync` drained: the dirty syncable instances, in registry order.
pub(super) fn take_sync(map: &mut AttributeMap) -> Vec<AttributeSnapshot> {
    map.take_dirty()
        .into_iter()
        .filter_map(|name| {
            map.instance(&name)
                .map(|instance| snapshot(&name, instance))
        })
        .collect()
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

/// A player loaded from a save has its attribute instances before its first tick
/// (`readAdditionalSaveData`), so its first pairing bundle carries them and its first sync
/// sends them again (M7 W5). Until PL (W2) loads the saved `attributes` into the living
/// state, the instances every saved player has are created here: the two interaction ranges
/// and movement speed, at their supplier bases.
pub(super) fn create_saved_instances(player: &mut Player) {
    if !player.loaded_from_save() {
        return;
    }
    let map = &mut player.living_mut().attributes;
    if map.instances().next().is_some() {
        return;
    }
    for name in [
        names::BLOCK_INTERACTION_RANGE,
        names::ENTITY_INTERACTION_RANGE,
        names::MOVEMENT_SPEED,
    ] {
        map.touch(name);
    }
}
