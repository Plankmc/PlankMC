//! The two wire forms of the set game rule packet (`minecraft:set_game_rule`, serverbound).
//!
//! 26.4 (protocol 778) writes each entry as the rule's identifier and the value's text. 26.4.1
//! (protocol 779) writes the rule as its id in the game rule registry (a plain `VarInt`, with
//! no offset) and bounds the value to 64 characters and the list to 256 entries. The engine
//! keeps the first form ([`crate::packets::play::SetGameRule`]); a session of the second
//! translates at the boundary, so the game never sees the difference.

use plank_data::GameVersion;
use plank_types::Identifier;

use crate::packets::play::{GameRuleEntry, SetGameRule};
use crate::types::{BoundedString, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError};

/// The most entries a 26.4.1 packet lists.
pub const MAX_ENTRIES: usize = 256;

/// The longest value text of a 26.4.1 entry, in characters.
pub const MAX_VALUE_CHARS: usize = 64;

/// The registry of the rules.
const REGISTRY: &str = "minecraft:game_rule";

fn rules() -> Result<&'static plank_data::registry::Registry, DecodeError> {
    plank_data::registry::static_registry_for(GameVersion::V26_4, REGISTRY).ok_or(
        DecodeError::InvalidValue {
            what: "game rule registry",
            value: 0,
        },
    )
}

/// Whether a client with `protocol` writes the rule as a registry id.
pub const fn uses_registry_ids(protocol: i32) -> bool {
    protocol >= plank_data::game_version::GAME_RULE_BY_ID_PROTOCOL
}

/// The canonical (identifier) body of a packet body in the registry-id form.
///
/// # Errors
///
/// When the body is malformed, lists more than [`MAX_ENTRIES`] entries, has a value over
/// [`MAX_VALUE_CHARS`] characters or an id outside the registry.
pub fn from_registry_ids(body: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut input = body;
    let count = VarInt::decode(&mut input)?.0;
    let count = usize::try_from(count).map_err(|_| DecodeError::InvalidLength(count.into()))?;
    if count > MAX_ENTRIES {
        return Err(DecodeError::InvalidLength(
            i64::try_from(count).unwrap_or(i64::MAX),
        ));
    }
    let registry = rules()?;
    let mut entries = Vec::with_capacity(count.min(input.len()));
    for _ in 0..count {
        let id = VarInt::decode(&mut input)?.0;
        let name = u32::try_from(id)
            .ok()
            .and_then(|id| registry.entry(id))
            .ok_or(DecodeError::InvalidValue {
                what: "game rule id",
                value: id.into(),
            })?;
        let value = BoundedString::<MAX_VALUE_CHARS>::decode(&mut input)?;
        entries.push(GameRuleEntry {
            game_rule: Identifier::parse(name)?,
            value: value.0,
        });
    }
    if !input.is_empty() {
        return Err(DecodeError::TrailingBytes(input.len()));
    }
    let mut out = Vec::new();
    SetGameRule { entries }
        .encode(&mut out)
        .map_err(|_| DecodeError::InvalidLength(i64::try_from(count).unwrap_or(i64::MAX)))?;
    Ok(out)
}

/// The registry-id body of a canonical (identifier) packet body, as a 26.4.1 client writes it.
///
/// # Errors
///
/// When the body is malformed, a rule is not in the registry, or the packet exceeds the
/// 26.4.1 limits.
pub fn to_registry_ids(body: &[u8]) -> Result<Vec<u8>, EncodeError> {
    let packet: SetGameRule =
        crate::decode_exact(body).map_err(|_| EncodeError::InvalidValue("set game rule body"))?;
    if packet.entries.len() > MAX_ENTRIES {
        return Err(EncodeError::CollectionTooLarge(packet.entries.len()));
    }
    let registry = rules().map_err(|_| EncodeError::InvalidValue("game rule registry"))?;
    let mut out = Vec::new();
    VarInt(i32::try_from(packet.entries.len()).unwrap_or(i32::MAX)).encode(&mut out)?;
    for entry in &packet.entries {
        let id = registry
            .id_of(&entry.game_rule.to_string())
            .and_then(|id| i32::try_from(id).ok())
            .ok_or(EncodeError::InvalidValue("game rule name"))?;
        VarInt(id).encode(&mut out)?;
        BoundedString::<MAX_VALUE_CHARS>(entry.value.clone()).encode(&mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::VersionAdapter;
    use crate::{State, encode_packet};

    fn entry(rule: &str, value: &str) -> GameRuleEntry {
        GameRuleEntry {
            game_rule: Identifier::parse(rule).unwrap(),
            value: value.to_owned(),
        }
    }

    fn rule_id(rule: &str) -> i32 {
        i32::try_from(rules().unwrap().id_of(rule).expect("a game rule")).unwrap()
    }

    /// A 26.4.1 body written by hand: the count, then a plain registry id and a string.
    fn id_body(entries: &[(i32, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        VarInt(i32::try_from(entries.len()).unwrap())
            .encode(&mut out)
            .unwrap();
        for (id, value) in entries {
            VarInt(*id).encode(&mut out).unwrap();
            value.encode(&mut out).unwrap();
        }
        out
    }

    fn name_body(entries: &[GameRuleEntry]) -> Vec<u8> {
        let mut out = Vec::new();
        SetGameRule {
            entries: entries.to_vec(),
        }
        .encode(&mut out)
        .unwrap();
        out
    }

    #[test]
    fn the_two_forms_carry_the_same_rules() {
        let keep = rule_id("minecraft:keep_inventory");
        let tick = rule_id("minecraft:random_tick_speed");
        let by_id = id_body(&[(keep, "true"), (tick, "5")]);
        let by_name = name_body(&[
            entry("minecraft:keep_inventory", "true"),
            entry("minecraft:random_tick_speed", "5"),
        ]);
        assert_eq!(from_registry_ids(&by_id).unwrap(), by_name);
        assert_eq!(to_registry_ids(&by_name).unwrap(), by_id);
        // The id is a plain VarInt with no offset: the first byte after the count.
        assert_eq!(i32::from(by_id[1]), keep);
    }

    #[test]
    fn the_entry_and_value_limits_hold() {
        let keep = rule_id("minecraft:keep_inventory");
        // 256 entries and a 64 character value are the largest packet.
        let value = "x".repeat(MAX_VALUE_CHARS);
        let largest: Vec<(i32, &str)> = (0..MAX_ENTRIES).map(|_| (keep, value.as_str())).collect();
        let body = id_body(&largest);
        let names = from_registry_ids(&body).unwrap();
        assert_eq!(to_registry_ids(&names).unwrap(), body);
        // One entry more, or one character more, is refused in both directions.
        let too_many: Vec<(i32, &str)> =
            (0..=MAX_ENTRIES).map(|_| (keep, value.as_str())).collect();
        assert!(from_registry_ids(&id_body(&too_many)).is_err());
        let long = "x".repeat(MAX_VALUE_CHARS + 1);
        assert!(from_registry_ids(&id_body(&[(keep, long.as_str())])).is_err());
        let entries = vec![entry("minecraft:keep_inventory", "x"); MAX_ENTRIES + 1];
        assert!(to_registry_ids(&name_body(&entries)).is_err());
        let entries = [entry("minecraft:keep_inventory", &long)];
        assert!(to_registry_ids(&name_body(&entries)).is_err());
    }

    #[test]
    fn a_bad_body_is_refused() {
        let keep = rule_id("minecraft:keep_inventory");
        let count = i32::try_from(rules().unwrap().len()).unwrap();
        // An id outside the registry, a negative one and trailing bytes.
        assert!(from_registry_ids(&id_body(&[(count, "true")])).is_err());
        assert!(from_registry_ids(&id_body(&[(-1, "true")])).is_err());
        let mut trailing = id_body(&[(keep, "true")]);
        trailing.push(0);
        assert!(from_registry_ids(&trailing).is_err());
        // A cut body.
        let cut = id_body(&[(keep, "true")]);
        assert!(from_registry_ids(&cut[..cut.len() - 1]).is_err());
        // A rule the registry does not have cannot be written as an id.
        assert!(to_registry_ids(&name_body(&[entry("minecraft:no_such_rule", "1")])).is_err());
    }

    #[test]
    fn the_session_translates_by_the_clients_protocol() {
        let packet = encode_packet(&SetGameRule {
            entries: vec![entry("minecraft:keep_inventory", "true")],
        })
        .unwrap();
        let canonical = GameVersion::V26_4;
        let old = VersionAdapter::new(canonical).with_client_protocol(778);
        let new = VersionAdapter::new(canonical).with_client_protocol(779);
        // A 26.4 client writes the identifier form, which the engine reads as it is.
        assert_eq!(old.serverbound(State::Play, &packet).unwrap(), packet);
        assert_eq!(
            old.serverbound_to_session(State::Play, &packet).unwrap(),
            packet
        );
        // A 26.4.1 client writes the registry id; the engine gets the identifier form.
        let wire = new.serverbound_to_session(State::Play, &packet).unwrap();
        assert_ne!(wire, packet);
        assert_eq!(new.serverbound(State::Play, &wire).unwrap(), packet);
        // The other packets and the other states are untouched.
        let keep_alive = [0x7e, 1, 2, 3];
        assert_eq!(
            new.serverbound(State::Play, &keep_alive).unwrap(),
            keep_alive
        );
        assert!(uses_registry_ids(779) && !uses_registry_ids(778));
    }

    /// The identifier form (26.4) has the same entry and value limits.
    #[test]
    fn the_identifier_form_has_the_same_limits() {
        let value = "x".repeat(MAX_VALUE_CHARS);
        let largest = vec![entry("minecraft:keep_inventory", &value); MAX_ENTRIES];
        let body = name_body(&largest);
        assert!(crate::decode_exact::<SetGameRule>(&body).is_ok());
        let more = vec![entry("minecraft:keep_inventory", "x"); MAX_ENTRIES + 1];
        assert!(crate::decode_exact::<SetGameRule>(&name_body(&more)).is_err());
        let long = [entry(
            "minecraft:keep_inventory",
            &"x".repeat(MAX_VALUE_CHARS + 1),
        )];
        assert!(crate::decode_exact::<SetGameRule>(&name_body(&long)).is_err());
    }
}
