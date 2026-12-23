//! A tamed animal's death message (`TamableAnimal.die`), sent to its owner alone, in whatever
//! level the owner is.

use plank_game::entity::{Entity, EntityKind, EntityRef};
use plank_game::living::combat_tracker::{CombatTracker, NamedEntity};
use plank_game::living::death_message::death_message;
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::packets::play::SystemChat;

use super::record_display_name;
use crate::game::ServerState;
use crate::game::chat::event_form;
use crate::game::player::living::{custom_item_name, source_of};
use crate::game::scoreboard::in_team_format;

impl ServerState {
    /// Sends the death message of the animal `id` to the player `owner`, when online. The
    /// attackers of `combat` are named here, from `attackers`, their records at the death:
    /// the level's rules know them by reference only.
    pub(super) fn tell_pet_owner(
        &mut self,
        id: i32,
        owner: u128,
        credit: Option<EntityRef>,
        combat: &CombatTracker,
        attackers: &[Entity],
    ) {
        let Some(connection) = self.connection_of_uuid(owner) else {
            return;
        };
        let Some(victim) = self
            .block_changes
            .context
            .entities
            .get(id)
            .and_then(record_display_name)
        else {
            return;
        };
        let victim = in_team_format(&self.scoreboard.board, &victim);
        let mut combat = combat.clone();
        for entry in &mut combat.entries {
            let named =
                |who: Option<EntityRef>| who.and_then(|w| self.named_attacker(w, attackers));
            entry.causing = named(entry.source.causing);
            entry.direct = named(entry.source.direct);
            entry.kill_credit = None;
        }
        if let Some(blow) = combat.entries.last_mut() {
            blow.kill_credit = credit
                .and_then(|who| self.named_attacker(who, attackers))
                .map(|killer| killer.name);
        }
        let message = SystemChat {
            content: event_form(death_message(&combat, victim)),
            overlay: false,
        };
        let player = self
            .players
            .get_mut(&connection)
            .or_else(|| self.levels.away.get_mut(&connection));
        // A dead player whose body is gone is in no level, so no owner is found. One whose
        // exit from the end waits for chunks is alive: officially it has arrived already.
        if let Some(player) = player
            && (!player.body_removed() || player.awaiting_exit())
            && player.chat().accepts_system_messages()
        {
            player.send(&message);
        }
    }

    /// The names a death message takes from the attacker `who`: its own and its weapon's,
    /// when that has a custom one.
    fn named_attacker(&self, who: EntityRef, attackers: &[Entity]) -> Option<NamedEntity> {
        let (name, held_item_name) = match who {
            EntityRef::Player(id) => {
                let source = self
                    .players
                    .values()
                    .chain(self.levels.away.values())
                    .find(|player| player.entity_id() == id)
                    .map(source_of)?;
                (source.name, source.held_item_name)
            }
            EntityRef::Stored(id) => {
                let record = attackers.iter().find(|record| record.base.id == id)?;
                let held_item_name = match &record.kind {
                    EntityKind::Mob(mob) => {
                        custom_item_name(mob.mob.equipment.get(EquipmentSlot::Mainhand))
                    }
                    _ => None,
                };
                (record_display_name(record)?, held_item_name)
            }
        };
        Some(NamedEntity {
            name: in_team_format(&self.scoreboard.board, &name),
            held_item_name,
        })
    }
}
