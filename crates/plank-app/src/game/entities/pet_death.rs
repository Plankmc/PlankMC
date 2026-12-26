//! What a mob's death says: a tamed animal's message (`TamableAnimal.die`), sent to its owner
//! alone, in whatever level the owner is, and the console's lines about villagers and named
//! mobs.

use plank_game::entity::events::DeathLine;
use plank_game::entity::{Entity, EntityKind, EntityRef};
use plank_game::living::combat_tracker::{CombatTracker, NamedEntity};
use plank_game::living::death_message::{death_message, source_death_message};
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::packets::play::SystemChat;
use plank_types::{Vec3, log_line, log_text};
use tracing::info;

use super::{name_component, record_display_name, type_info};
use crate::game::ServerState;
use crate::game::chat::event_form;
use crate::game::commands::render_english;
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
        let combat = self.named_combat(credit, combat, attackers);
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

    /// The lines Paper writes to the console when a villager or a named mob dies. Plank
    /// does not read `spigot.yml`'s two switches: both lines are on, as by default.
    pub(super) fn log_mob_death(
        &self,
        line: DeathLine,
        record: &Entity,
        credit: Option<EntityRef>,
        combat: &CombatTracker,
        attackers: &[Entity],
    ) {
        let (Some(shown), Some(info)) =
            (record_display_name(record), type_info(record.base.type_id))
        else {
            return;
        };
        let victim = in_team_format(&self.scoreboard.board, &shown);
        let combat = self.named_combat(credit, combat, attackers);
        let entity = self.entity_text(record, info.name);
        match line {
            DeathLine::Villager => {
                let message = source_death_message(&combat, victim);
                info!(
                    "Villager {entity} died, message: '{}'",
                    log_line(&render_english(&message))
                );
            }
            DeathLine::Named => {
                let message = death_message(&combat, victim);
                info!(
                    "Named entity {entity} died: {}",
                    log_line(&render_english(&message))
                );
            }
        }
    }

    /// Paper's line when lightning turns a villager into a witch.
    pub(super) fn log_struck_villager(&self, record: &Entity, bolt: i32, bolt_pos: Vec3) {
        let Some(info) = type_info(record.base.type_id) else {
            return;
        };
        info!(
            "Villager {} was struck by lightning {}.",
            self.entity_text(record, info.name),
            self.entity_line("LightningBolt", "Lightning Bolt", bolt, bolt_pos)
        );
    }

    /// `Entity.toString` of a stored mob.
    fn entity_text(&self, record: &Entity, type_name: &str) -> String {
        let name = render_english(&name_component(record, type_name));
        self.entity_line(
            &class_name(type_name),
            &name,
            record.base.id,
            record.base.pos,
        )
    }

    fn entity_line(&self, class: &str, name: &str, id: i32, pos: Vec3) -> String {
        format!(
            "{class}['{}'/{id}, l='ServerLevel[{}]', x={:.2}, y={:.2}, z={:.2}]",
            log_text(name),
            log_text(self.world.level_name()),
            pos.x,
            pos.y,
            pos.z
        )
    }

    /// `combat` with the names of the attackers and of the kill credit.
    fn named_combat(
        &self,
        credit: Option<EntityRef>,
        combat: &CombatTracker,
        attackers: &[Entity],
    ) -> CombatTracker {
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
        combat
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

/// The simple name of the official class of a mob type.
fn class_name(type_name: &str) -> String {
    match type_name.trim_start_matches("minecraft:") {
        "mooshroom" => "MushroomCow".to_owned(),
        "wither" => "WitherBoss".to_owned(),
        path => path
            .split('_')
            .flat_map(|word| {
                let mut letters = word.chars();
                letters
                    .next()
                    .map(|first| first.to_ascii_uppercase())
                    .into_iter()
                    .chain(letters)
            })
            .collect(),
    }
}
