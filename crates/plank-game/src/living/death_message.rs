//! Death messages (M10 design D31, DM §2.4): `CombatTracker.getDeathMessage` with the fall
//! variants, `intentional_game_design`, the `.player` and `.item` variants; everyone is
//! teamless (D4).
//!
//! The names come from the combat entries ([`super::combat_tracker::CombatEntry`]), resolved
//! when each hit was recorded.

use plank_types::TextComponent;
use plank_types::text::{ClickEvent, HoverEvent};

use super::combat_tracker::{CombatEntry, CombatTracker, FallLocation, NamedEntity};
use super::damage::{DeathMessageType, damage_type};

/// The issue the `intentional_game_design` message links to.
const INTENTIONAL_GAME_DESIGN_ISSUE: &str = "MCPE-28723";

/// The death message of the entity named `victim` from its combat tracker.
pub fn death_message(tracker: &CombatTracker, victim: TextComponent) -> TextComponent {
    let Some(killing) = tracker.entries.last() else {
        return TextComponent::translatable("death.attack.generic", vec![victim]);
    };
    let kind = damage_type(&killing.source.kind);
    let message_type = kind.map_or(DeathMessageType::Default, |kind| kind.death_message_type);
    let message_id = kind.map_or("generic", |kind| kind.message_id.as_str());
    match message_type {
        DeathMessageType::FallVariants => {
            if let Some(fall) = tracker.most_significant_fall() {
                return fall_message(fall, killing.causing.as_ref(), victim);
            }
        }
        DeathMessageType::IntentionalGameDesign => {
            let key = format!("death.attack.{message_id}");
            let link = TextComponent::translatable(
                "chat.square_brackets",
                vec![TextComponent::translatable(format!("{key}.link"), vec![])],
            )
            .click(ClickEvent::OpenUrl(format!(
                "https://bugs.mojang.com/browse/{INTENTIONAL_GAME_DESIGN_ISSUE}"
            )))
            .hover(HoverEvent::ShowText(Box::new(TextComponent::text(
                INTENTIONAL_GAME_DESIGN_ISSUE,
            ))));
            return TextComponent::translatable(format!("{key}.message"), vec![victim, link]);
        }
        DeathMessageType::Default => {}
    }
    localized_message(killing, message_id, victim)
}

/// `DamageSource.getLocalizedDeathMessage` of the blow that killed `victim`: no fall
/// variants. The message a villager's console line carries.
pub fn source_death_message(tracker: &CombatTracker, victim: TextComponent) -> TextComponent {
    let Some(killing) = tracker.entries.last() else {
        return TextComponent::translatable("death.attack.generic", vec![victim]);
    };
    let message_id =
        damage_type(&killing.source.kind).map_or("generic", |kind| kind.message_id.as_str());
    localized_message(killing, message_id, victim)
}

/// `DamageSource.getLocalizedDeathMessage`: `death.attack.<message id>` with the source's
/// entity (`.item` when the causing entity holds a named item), or `.player` with the kill
/// credit when the source has no entity.
fn localized_message(
    entry: &CombatEntry,
    message_id: &str,
    victim: TextComponent,
) -> TextComponent {
    let key = format!("death.attack.{message_id}");
    let attacker = entry.causing.as_ref().or(entry.direct.as_ref());
    match attacker {
        None => match &entry.kill_credit {
            Some(killer) => {
                TextComponent::translatable(format!("{key}.player"), vec![victim, killer.clone()])
            }
            None => TextComponent::translatable(key, vec![victim]),
        },
        Some(attacker) => {
            let item = entry
                .causing
                .as_ref()
                .and_then(|causing| causing.held_item_name.clone());
            match item {
                Some(item) => TextComponent::translatable(
                    format!("{key}.item"),
                    vec![victim, attacker.name.clone(), item],
                ),
                None => TextComponent::translatable(key, vec![victim, attacker.name.clone()]),
            }
        }
    }
}

/// `CombatTracker.getFallMessage`: an accident at the fall's location when the significant
/// entry is a fall, else the assisted variants naming the entity behind it and the killer.
fn fall_message(
    fall: &CombatEntry,
    killer: Option<&NamedEntity>,
    victim: TextComponent,
) -> TextComponent {
    let is_fall = fall.source.is_tagged("minecraft:is_fall")
        || fall
            .source
            .is_tagged("minecraft:always_most_significant_fall");
    if is_fall {
        let location = fall.fall_location.unwrap_or(FallLocation::Generic);
        return TextComponent::translatable(
            format!("death.fell.accident.{}", location.id()),
            vec![victim],
        );
    }
    let fall_attacker = fall.causing.as_ref();
    match (fall_attacker, killer) {
        (Some(attacker), killer) if killer.is_none_or(|k| k.name != attacker.name) => {
            assisted(attacker, "death.fell.assist", victim)
        }
        (_, Some(killer)) => assisted(killer, "death.fell.finish", victim),
        _ => TextComponent::translatable("death.fell.killer", vec![victim]),
    }
}

/// `getMessageForAssistedFall`: `<key>.item` when the entity holds a named item.
fn assisted(entity: &NamedEntity, key: &str, victim: TextComponent) -> TextComponent {
    match &entity.held_item_name {
        Some(item) => TextComponent::translatable(
            format!("{key}.item"),
            vec![victim, entity.name.clone(), item.clone()],
        ),
        None => TextComponent::translatable(key, vec![victim, entity.name.clone()]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::EntityRef;
    use crate::living::damage::DamageSource;

    fn named(name: &str, item: Option<&str>) -> NamedEntity {
        NamedEntity {
            name: TextComponent::text(name),
            held_item_name: item.map(TextComponent::text),
        }
    }

    fn by_player(kind: &str, id: i32, name: &str, item: Option<&str>) -> CombatEntry {
        let mut entry = CombatEntry::new(
            DamageSource {
                kind: kind.to_owned(),
                direct: Some(EntityRef::Player(id)),
                causing: Some(EntityRef::Player(id)),
                position: None,
            },
            4.0,
            0.0,
        );
        entry.causing = Some(named(name, item));
        entry.direct = Some(named(name, item));
        entry
    }

    fn fall(distance: f64, location: Option<FallLocation>) -> CombatEntry {
        let mut entry = CombatEntry::new(DamageSource::of("minecraft:fall"), 20.0, distance);
        entry.fall_location = location;
        entry
    }

    fn message(entries: Vec<CombatEntry>) -> serde_json::Value {
        let tracker = CombatTracker {
            entries,
            ..CombatTracker::default()
        };
        death_message(&tracker, TextComponent::text("Alpha")).to_json()
    }

    /// The plain text of translation argument `index` (a bare string or a `text` object).
    fn arg(value: &serde_json::Value, index: usize) -> &str {
        let arg = &value["with"][index];
        arg.as_str().or_else(|| arg["text"].as_str()).unwrap()
    }

    fn key(value: &serde_json::Value) -> &str {
        value["translate"].as_str().unwrap()
    }

    /// A harming potion thrown by a player kills with `death.attack.indirectMagic`, naming
    /// the owner.
    #[test]
    fn an_instant_harm_names_its_owner() {
        let mut entry = CombatEntry::new(
            DamageSource {
                kind: "minecraft:indirect_magic".to_owned(),
                direct: Some(EntityRef::Stored(9)),
                causing: Some(EntityRef::Player(2)),
                position: None,
            },
            6.0,
            0.0,
        );
        entry.causing = Some(named("Bravo", None));
        let message = message(vec![entry]);
        assert_eq!(key(&message), "death.attack.indirectMagic");
        assert!(message.to_string().contains("Bravo"), "{message}");
    }

    /// D31 (S11, S21): the fall variants (accident by location, a ladder above 5 blocks,
    /// assisted), `.player` from the kill credit, `.item` for a named weapon, and the generic
    /// fallbacks.
    #[test]
    fn death_message_selection() {
        assert_eq!(key(&message(vec![])), "death.attack.generic");
        assert_eq!(
            key(&message(vec![fall(25.0, None)])),
            "death.fell.accident.generic"
        );
        assert_eq!(
            key(&message(vec![fall(25.0, Some(FallLocation::Ladder))])),
            "death.fell.accident.ladder"
        );
        // A short fall is not significant: the plain fall message.
        assert_eq!(key(&message(vec![fall(4.0, None)])), "death.attack.fall");
        // A short fall from a ladder that hurt more than 5 is significant through its
        // location.
        assert_eq!(
            key(&message(vec![fall(4.0, Some(FallLocation::Ladder))])),
            "death.fell.accident.ladder"
        );
        // Knocked off by Bravo, then the fall: assisted.
        let assisted = message(vec![
            by_player("minecraft:player_attack", 2, "Bravo", None),
            fall(25.0, None),
        ]);
        assert_eq!(key(&assisted), "death.fell.assist");
        assert_eq!(arg(&assisted, 1), "Bravo");
        let assisted_item = message(vec![
            by_player("minecraft:player_attack", 2, "Bravo", Some("Edge")),
            fall(25.0, None),
        ]);
        assert_eq!(key(&assisted_item), "death.fell.assist.item");
        // `/kill` after hits: `.player` with the kill credit.
        let mut kill = CombatEntry::new(DamageSource::generic_kill(), 3.4e38, 0.0);
        kill.kill_credit = Some(TextComponent::text("Bravo"));
        let credited = message(vec![kill.clone()]);
        assert_eq!(key(&credited), "death.attack.genericKill.player");
        assert_eq!(arg(&credited, 1), "Bravo");
        kill.kill_credit = None;
        assert_eq!(key(&message(vec![kill])), "death.attack.genericKill");
        // Melee: the attacker, `.item` with a named weapon.
        let melee = message(vec![by_player("minecraft:player_attack", 2, "Bravo", None)]);
        assert_eq!(key(&melee), "death.attack.player");
        assert_eq!(arg(&melee, 0), "Alpha");
        let item = message(vec![by_player(
            "minecraft:player_attack",
            2,
            "Bravo",
            Some("Edge"),
        )]);
        assert_eq!(key(&item), "death.attack.player.item");
        assert_eq!(arg(&item, 2), "Edge");
        // `intentional_game_design`: the message with the bracketed link.
        let design = message(vec![CombatEntry::new(
            DamageSource::of("minecraft:bad_respawn_point"),
            30.0,
            0.0,
        )]);
        assert_eq!(key(&design), "death.attack.badRespawnPoint.message");
        assert_eq!(design["with"][1]["translate"], "chat.square_brackets");
    }
}
