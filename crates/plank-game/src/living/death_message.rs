//! Death messages (M10 design D31, DM §2.4): `CombatTracker.getDeathMessage` with the fall
//! variants, `intentional_game_design`, the `.player` and `.item` variants; everyone is
//! teamless (D4).
//!
//! W0 stub: always `death.attack.generic`. LS (W2) fills it.

use plank_types::TextComponent;

use super::combat_tracker::CombatTracker;

/// The death message of the entity named `victim` from its combat tracker.
pub fn death_message(tracker: &CombatTracker, victim: TextComponent) -> TextComponent {
    let _ = tracker;
    TextComponent::translatable("death.attack.generic", vec![victim])
}
