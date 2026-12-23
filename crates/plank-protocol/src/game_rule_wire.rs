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
        return Err(DecodeError::InvalidLength(i64::try_from(count).unwrap_or(i64::MAX)));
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
    let packet: SetGameRule = crate::decode_exact(body).map_err(|_| EncodeError::InvalidValue("set game rule body"))?;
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
