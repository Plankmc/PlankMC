//! A tamed animal's death message (`TamableAnimal.die`), sent to its owner alone, in whatever
//! level the owner is.

use plank_game::entity::{EntityKind, EntityRef};
use plank_game::living::combat_tracker::{CombatTracker, NamedEntity};
use plank_game::living::death_message::death_message;
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::packets::play::SystemChat;
use plank_types::{Identifier, TextComponent};
use uuid::Uuid;

use super::{display_name, name_component, type_info};
use crate::game::ServerState;
use crate::game::player::living::source_of;

impl ServerState {
    /// Sends the death message of the animal `id` to the player `owner`, when online. The
    /// attackers of `combat` are named here: the level's rules know them by reference only.
    pub(super) fn tell_pet_owner(
        &mut self,
        id: i32,
        owner: u128,
        credit: Option<EntityRef>,
        combat: &CombatTracker,
    ) {
        let Some(connection) = self.connection_of_uuid(owner) else {
            return;
        };
        let Some(victim) = self.shown_name(id) else {
            return;
        };
        let mut combat = combat.clone();
        for entry in &mut combat.entries {
            entry.causing = entry
                .source
                .causing
                .and_then(|who| self.named_attacker(who));
            entry.direct = entry.source.direct.and_then(|who| self.named_attacker(who));
            entry.kill_credit = None;
        }
        if let Some(blow) = combat.entries.last_mut() {
            blow.kill_credit = credit
                .and_then(|who| self.named_attacker(who))
                .map(|killer| killer.name);
        }
        let message = SystemChat {
            content: death_message(&combat, victim),
            overlay: false,
        };
        let player = self
            .players
            .get_mut(&connection)
            .or_else(|| self.levels.away.get_mut(&connection));
        // A dead player whose body is gone is in no level, so no owner is found.
        if let Some(player) = player
            && !player.body_removed()
            && player.chat().accepts_system_messages()
        {
            player.send(&message);
        }
    }

    /// `Entity.getDisplayName` of the store's entity `id`, without the views of every other
    /// one that [`ServerState::entity_display_name`] builds.
    fn shown_name(&self, id: i32) -> Option<TextComponent> {
        let entity = self.block_changes.context.entities.get(id)?;
        let info = type_info(entity.base.type_id)?;
        let type_id = Identifier::parse(info.name).ok()?;
        let inner = name_component(entity, info.name);
        let shown = display_name(inner.clone(), &type_id, entity.base.uuid);
        let holder = Uuid::from_u128(entity.base.uuid).to_string();
        Some(
            match crate::game::scoreboard::team_for_holder(&self.scoreboard.board, &holder) {
                Some(team) => crate::game::scoreboard::apply_team_format(&shown, inner, &team),
                None => shown,
            },
        )
    }

    /// The names a death message takes from the attacker `who`: its own and its weapon's,
    /// when that has a custom one.
    fn named_attacker(&self, who: EntityRef) -> Option<NamedEntity> {
        match who {
            EntityRef::Player(id) => self
                .players
                .values()
                .chain(self.levels.away.values())
                .find(|player| player.entity_id() == id)
                .map(source_of)
                .map(|source| NamedEntity {
                    name: source.name,
                    held_item_name: source.held_item_name,
                }),
            EntityRef::Stored(id) => {
                let name = self.shown_name(id)?;
                let held_item_name = self
                    .block_changes
                    .context
                    .entities
                    .get(id)
                    .and_then(|entity| match &entity.kind {
                        EntityKind::Mob(mob) => {
                            Some(mob.mob.equipment.get(EquipmentSlot::Mainhand))
                        }
                        _ => None,
                    })
                    .filter(|weapon| {
                        !weapon.is_empty() && weapon.has(plank_items::ComponentType::CUSTOM_NAME)
                    })
                    .map(crate::game::commands::arguments::display_name);
                Some(NamedEntity {
                    name,
                    held_item_name,
                })
            }
        }
    }
}
