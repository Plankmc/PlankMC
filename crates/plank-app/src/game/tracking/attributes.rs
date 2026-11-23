//! The attributes a player syncs (M4): block and entity interaction ranges and movement
//! speed with the sprinting modifier.
//!
//! Split out of `tracking.rs` mechanically in M10 W0 (design D45): no behaviour changed. AT
//! (W1) replaces this three-attribute model with the attribute map (D21).

#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;

/// `minecraft:attribute` ids of the attributes a player syncs in M4.
pub(super) fn attribute_id(name: &str) -> i32 {
    static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or_else(|| panic!("attribute {name} is in the generated registry"))
}

/// The client-syncable attribute instances a joined player has (capture lines 52 and 275):
/// block and entity interaction ranges and movement speed, which carries the sprinting
/// modifier while sprinting.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)] // independent flags of the attribute map
pub(super) struct Attributes {
    /// Whether the instances exist yet. A fresh player's map is filled during its first tick,
    /// so its first pairing bundle has no `update_attributes` (capture lines 266-269); a
    /// player loaded from a save has them from the start (M7 W5: Paper then sends the
    /// joining player's attributes to the others twice).
    pub(super) created: bool,
    /// The first sync of a fresh player is due (sent at its next change pass).
    pub(super) initial_due: bool,
    /// `LivingEntity.SPEED_MODIFIER_SPRINTING` is on movement speed.
    pub(super) sprinting: bool,
    /// Movement speed changed since the last sync.
    pub(super) speed_dirty: bool,
}

impl Attributes {
    pub(super) fn block_interaction_range() -> AttributeSnapshot {
        AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:block_interaction_range")),
            base: 4.5,
            modifiers: Vec::new(),
        }
    }

    pub(super) fn entity_interaction_range() -> AttributeSnapshot {
        AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:entity_interaction_range")),
            base: 3.0,
            modifiers: Vec::new(),
        }
    }

    pub(super) fn movement_speed(&self) -> AttributeSnapshot {
        let modifiers = if self.sprinting {
            vec![AttributeModifier {
                id: Identifier::minecraft("sprinting")
                    .unwrap_or_else(|e| panic!("static identifier minecraft:sprinting: {e}")),
                // `0.3F` widened to the modifier's double amount.
                amount: f64::from(0.3_f32),
                operation: VarInt(attribute_operation::ADD_MULTIPLIED_TOTAL),
            }]
        } else {
            Vec::new()
        };
        AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:movement_speed")),
            // `Player.createAttributes`: `0.1F` widened.
            base: f64::from(0.1_f32),
            modifiers,
        }
    }

    /// `getSyncableAttributes` order of an established player (capture line 52).
    pub(super) fn all(&self) -> Vec<AttributeSnapshot> {
        vec![
            Self::block_interaction_range(),
            Self::entity_interaction_range(),
            self.movement_speed(),
        ]
    }

    /// `getAttributesToSync` order when a fresh player's instances are first synced
    /// (capture line 275; the hash set orders them differently from the map).
    pub(super) fn initial(&self) -> Vec<AttributeSnapshot> {
        vec![
            Self::block_interaction_range(),
            self.movement_speed(),
            Self::entity_interaction_range(),
        ]
    }

    /// `LivingEntity.setSprinting`: removing the modifier dirties the instance only when it
    /// was there; adding it always does.
    pub(super) fn set_sprinting(&mut self, sprinting: bool) {
        if sprinting || self.sprinting {
            self.speed_dirty = true;
        }
        self.sprinting = sprinting;
    }
}
