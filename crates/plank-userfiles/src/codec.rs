//! The four list formats: JSON text to entries and back, with Paper's load rules.
//!
//! * Entries are keyed by UUID (by the IP string for IP bans); a later duplicate replaces an
//!   earlier one.
//! * Entries vanilla skips silently are skipped: a missing `uuid` or `name` (ops, whitelist),
//!   an unparsable UUID, a missing `ip`, and (Paper) a ban that has already expired.
//! * What makes Paper back the file up is reported as [`Corrupt`]: invalid JSON, a root that
//!   is not an array, an element that is not an object, a ban with a name but no usable UUID
//!   (Paper's name-only bans fail when keyed), and properties of the wrong JSON type. Entries
//!   read before the bad element are kept, as in Paper.

use std::collections::HashMap;
use std::hash::Hash;

use jiff::tz::TimeZone;
use plank_ports::{
    AdminListEntries, AdminListKind, BanInfo, IpBanEntry, NameAndId, OpEntry, PlayerBanEntry,
    WhitelistEntry,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::dates;
use crate::gson::{Field, Object, pretty_array};

/// The `expires` text of a ban that never ends.
const FOREVER: &str = "forever";
/// The `source` of a ban that does not say.
const UNKNOWN_SOURCE: &str = "(Unknown)";
/// The highest permission level (`PermissionLevel.OWNERS`); stored levels are clamped to it.
const MAX_LEVEL: i64 = 4;

/// Why a file cannot be read (Paper backs it up and starts the list from what was read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Corrupt(pub String);

/// The result of decoding one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decoded {
    /// The entries read (all of them, or those before the bad element).
    pub entries: AdminListEntries,
    /// Set when the file is corrupt.
    pub corrupt: Option<Corrupt>,
}

/// An empty list of `kind`.
pub(crate) fn empty(kind: AdminListKind) -> AdminListEntries {
    match kind {
        AdminListKind::Ops => AdminListEntries::Ops(Vec::new()),
        AdminListKind::Whitelist => AdminListEntries::Whitelist(Vec::new()),
        AdminListKind::BannedPlayers => AdminListEntries::BannedPlayers(Vec::new()),
        AdminListKind::BannedIps => AdminListEntries::BannedIps(Vec::new()),
    }
}

/// Decodes the text of a `kind` file at `now_ms`.
pub(crate) fn decode(kind: AdminListKind, text: &str, now_ms: i64) -> Decoded {
    // Gson reads an empty document (or a literal `null`) as no array: an empty list.
    if text.trim().is_empty() {
        return Decoded {
            entries: empty(kind),
            corrupt: None,
        };
    }
    let elements = match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(elements)) => elements,
        Ok(Value::Null) => Vec::new(),
        Ok(_) => {
            return Decoded {
                entries: empty(kind),
                corrupt: Some(Corrupt("expected a JSON array".to_owned())),
            };
        }
        Err(e) => {
            return Decoded {
                entries: empty(kind),
                corrupt: Some(Corrupt(e.to_string())),
            };
        }
    };
    match kind {
        AdminListKind::Ops => {
            let (entries, corrupt) = collect(&elements, op, |e| e.user.id);
            Decoded {
                entries: AdminListEntries::Ops(entries),
                corrupt,
            }
        }
        AdminListKind::Whitelist => {
            let (entries, corrupt) = collect(&elements, whitelisted, |e| e.user.id);
            Decoded {
                entries: AdminListEntries::Whitelist(entries),
                corrupt,
            }
        }
        AdminListKind::BannedPlayers => {
            let (entries, corrupt) = collect(&elements, |o| player_ban(o, now_ms), |e| e.user.id);
            Decoded {
                entries: AdminListEntries::BannedPlayers(entries),
                corrupt,
            }
        }
        AdminListKind::BannedIps => {
            let (entries, corrupt) = collect(&elements, |o| ip_ban(o, now_ms), |e| e.ip.clone());
            Decoded {
                entries: AdminListEntries::BannedIps(entries),
                corrupt,
            }
        }
    }
}

/// Encodes a list as vanilla writes it (`zone` for the ban dates).
pub(crate) fn encode(entries: &AdminListEntries, zone: &TimeZone) -> String {
    let objects: Vec<Object> = match entries {
        AdminListEntries::Ops(list) => list
            .iter()
            .map(|e| {
                let mut object = user_fields(&e.user);
                object.push(("level", Field::Int(i64::from(e.level))));
                object.push(("bypassesPlayerLimit", Field::Bool(e.bypasses_player_limit)));
                object
            })
            .collect(),
        AdminListEntries::Whitelist(list) => list.iter().map(|e| user_fields(&e.user)).collect(),
        AdminListEntries::BannedPlayers(list) => list
            .iter()
            .map(|e| {
                let mut object = user_fields(&e.user);
                ban_fields(&mut object, &e.ban, zone);
                object
            })
            .collect(),
        AdminListEntries::BannedIps(list) => list
            .iter()
            .map(|e| {
                let mut object = vec![("ip", Field::Str(e.ip.clone()))];
                ban_fields(&mut object, &e.ban, zone);
                object
            })
            .collect(),
    };
    pretty_array(&objects)
}

/// `uuid` and `name`. A ban read without a name (Paper accepts those) has an empty name,
/// which is written back without the property, as Gson drops the null name.
fn user_fields(user: &NameAndId) -> Object {
    let mut object = vec![("uuid", Field::Str(user.id.to_string()))];
    if !user.name.is_empty() {
        object.push(("name", Field::Str(user.name.clone())));
    }
    object
}

/// `created`, `source`, `expires` and (unless null) `reason`.
fn ban_fields(object: &mut Object, ban: &BanInfo, zone: &TimeZone) {
    object.push(("created", Field::Str(dates::format(ban.created_ms, zone))));
    object.push(("source", Field::Str(ban.source.clone())));
    let expires = ban
        .expires_ms
        .map_or_else(|| FOREVER.to_owned(), |ms| dates::format(ms, zone));
    object.push(("expires", Field::Str(expires)));
    if let Some(reason) = &ban.reason {
        object.push(("reason", Field::Str(reason.clone())));
    }
}

/// Decodes every element, keyed (later duplicates replace earlier ones in place), stopping
/// at the first corrupt one.
fn collect<T, K: Hash + Eq>(
    elements: &[Value],
    decode: impl Fn(&Map<String, Value>) -> Result<Option<T>, Corrupt>,
    key: impl Fn(&T) -> K,
) -> (Vec<T>, Option<Corrupt>) {
    let mut entries: Vec<T> = Vec::new();
    let mut index: HashMap<K, usize> = HashMap::new();
    for element in elements {
        let Value::Object(object) = element else {
            return (
                entries,
                Some(Corrupt("expected entry to be an object".to_owned())),
            );
        };
        match decode(object) {
            Ok(Some(entry)) => {
                if let Some(&i) = index.get(&key(&entry)) {
                    entries[i] = entry;
                } else {
                    index.insert(key(&entry), entries.len());
                    entries.push(entry);
                }
            }
            Ok(None) => {}
            Err(corrupt) => return (entries, Some(corrupt)),
        }
    }
    (entries, None)
}

fn op(object: &Map<String, Value>) -> Result<Option<OpEntry>, Corrupt> {
    let Some(user) = name_and_id(object)? else {
        return Ok(None);
    };
    let level = match object.get("level") {
        None => 0,
        Some(value) => int(value, "level")?.clamp(0, MAX_LEVEL),
    };
    let bypasses_player_limit = match object.get("bypassesPlayerLimit") {
        None => false,
        Some(value) => boolean(value, "bypassesPlayerLimit")?,
    };
    Ok(Some(OpEntry {
        user,
        level: u8::try_from(level).unwrap_or(0),
        bypasses_player_limit,
    }))
}

fn whitelisted(object: &Map<String, Value>) -> Result<Option<WhitelistEntry>, Corrupt> {
    Ok(name_and_id(object)?.map(|user| WhitelistEntry { user }))
}

fn player_ban(object: &Map<String, Value>, now_ms: i64) -> Result<Option<PlayerBanEntry>, Corrupt> {
    // Paper's ban parsing: either property may be missing.
    let id = optional_string(object, "uuid")?.and_then(|text| Uuid::try_parse(&text).ok());
    let name = optional_string(object, "name")?;
    let ban = ban_info(object, now_ms)?;
    let user = match (id, name) {
        (None, None) => return Ok(None),
        (Some(id), name) => NameAndId {
            id,
            name: name.unwrap_or_default(),
        },
        // Paper keys bans by UUID: a name-only entry fails and the file is backed up.
        (None, Some(name)) => {
            return Err(Corrupt(format!("ban of {name} has no valid uuid")));
        }
    };
    Ok(ban.map(|ban| PlayerBanEntry { user, ban }))
}

fn ip_ban(object: &Map<String, Value>, now_ms: i64) -> Result<Option<IpBanEntry>, Corrupt> {
    let ip = optional_string(object, "ip")?;
    let ban = ban_info(object, now_ms)?;
    Ok(ip.zip(ban).map(|(ip, ban)| IpBanEntry { ip, ban }))
}

/// The ban fields; `None` when the ban has already expired (Paper drops those at load).
fn ban_info(object: &Map<String, Value>, now_ms: i64) -> Result<Option<BanInfo>, Corrupt> {
    let created_ms = optional_string(object, "created")?
        .and_then(|text| dates::parse(&text))
        .unwrap_or(now_ms);
    let source = optional_string(object, "source")?.unwrap_or_else(|| UNKNOWN_SOURCE.to_owned());
    let expires_ms = optional_string(object, "expires")?.and_then(|text| dates::parse(&text));
    let reason = optional_string(object, "reason")?;
    if expires_ms.is_some_and(|expires| expires <= now_ms) {
        return Ok(None);
    }
    Ok(Some(BanInfo {
        created_ms,
        source,
        expires_ms,
        reason,
    }))
}

/// Vanilla's `NameAndId.fromJson`: both properties required, an unparsable UUID skips the
/// entry.
fn name_and_id(object: &Map<String, Value>) -> Result<Option<NameAndId>, Corrupt> {
    let (Some(id), Some(name)) = (
        optional_string(object, "uuid")?,
        optional_string(object, "name")?,
    ) else {
        return Ok(None);
    };
    Ok(Uuid::try_parse(&id).ok().map(|id| NameAndId { id, name }))
}

/// A property read with Gson's `getAsString`: strings, numbers and booleans have a string
/// form; `null`, objects and arrays do not.
fn optional_string(object: &Map<String, Value>, key: &str) -> Result<Option<String>, Corrupt> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(Value::Bool(b)) => Ok(Some(b.to_string())),
        Some(_) => Err(Corrupt(format!("expected {key} to be a string"))),
    }
}

/// `getAsInt`: a number (truncated) or a string holding an integer.
fn int(value: &Value, key: &str) -> Result<i64, Corrupt> {
    let wrong = || Corrupt(format!("expected {key} to be an int"));
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                #[allow(clippy::cast_possible_truncation, reason = "Java's narrowing")]
                n.as_f64().map(|f| f as i64)
            })
            .ok_or_else(wrong),
        Value::String(text) => text.trim().parse().map_err(|_| wrong()),
        _ => Err(wrong()),
    }
}

/// `getAsBoolean`: a boolean, or a string that is `true` ignoring case; numbers are false.
fn boolean(value: &Value, key: &str) -> Result<bool, Corrupt> {
    match value {
        Value::Bool(b) => Ok(*b),
        Value::String(text) => Ok(text.eq_ignore_ascii_case("true")),
        Value::Number(_) => Ok(false),
        _ => Err(Corrupt(format!("expected {key} to be a boolean"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_763_227_200_000; // 2025-11-15 17:20:00 UTC

    fn steve() -> NameAndId {
        NameAndId {
            id: Uuid::parse_str("853c80ef-3c37-49fd-aa49-938b674adae6").unwrap(),
            name: "jeb_".to_owned(),
        }
    }

    #[test]
    fn op_defaults_and_clamping() {
        let text = r#"[
            {"uuid": "853c80ef-3c37-49fd-aa49-938b674adae6", "name": "jeb_"},
            {"uuid": "00000000-0000-0000-0000-000000000001", "name": "a", "level": 9,
             "bypassesPlayerLimit": "TRUE"},
            {"uuid": "00000000-0000-0000-0000-000000000002", "name": "b", "level": -3},
            {"uuid": "not-a-uuid", "name": "c"},
            {"name": "d"}
        ]"#;
        let decoded = decode(AdminListKind::Ops, text, NOW);
        assert_eq!(decoded.corrupt, None);
        let AdminListEntries::Ops(ops) = decoded.entries else {
            panic!()
        };
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0].user, steve());
        assert_eq!((ops[0].level, ops[0].bypasses_player_limit), (0, false));
        assert_eq!((ops[1].level, ops[1].bypasses_player_limit), (4, true));
        assert_eq!(ops[2].level, 0);
    }

    #[test]
    fn later_duplicates_replace_earlier_ones() {
        let text = r#"[
            {"uuid": "853c80ef-3c37-49fd-aa49-938b674adae6", "name": "old"},
            {"uuid": "00000000-0000-0000-0000-000000000001", "name": "a"},
            {"uuid": "853C80EF-3C37-49FD-AA49-938B674ADAE6", "name": "jeb_"}
        ]"#;
        let AdminListEntries::Whitelist(list) = decode(AdminListKind::Whitelist, text, NOW).entries
        else {
            panic!()
        };
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].user, steve());
    }

    #[test]
    fn bans_follow_paper() {
        let text = r#"[
            {"uuid": "853c80ef-3c37-49fd-aa49-938b674adae6", "name": "jeb_",
             "created": "2025-11-15 10:00:00 +0000", "source": "Rcon", "expires": "forever"},
            {"uuid": "00000000-0000-0000-0000-000000000001",
             "expires": "2030-01-01 00:00:00 +0000", "reason": "Griefing"},
            {"uuid": "00000000-0000-0000-0000-000000000002", "name": "expired",
             "expires": "2020-01-01 00:00:00 +0000"},
            {"uuid": "00000000-0000-0000-0000-000000000003", "name": "dates",
             "created": "yesterday", "expires": "soon"}
        ]"#;
        let decoded = decode(AdminListKind::BannedPlayers, text, NOW);
        assert_eq!(decoded.corrupt, None);
        let AdminListEntries::BannedPlayers(bans) = decoded.entries else {
            panic!()
        };
        assert_eq!(bans.len(), 3);
        assert_eq!(bans[0].user, steve());
        assert_eq!(bans[0].ban.source, "Rcon");
        assert_eq!(bans[0].ban.expires_ms, None);
        assert_eq!(bans[0].ban.reason, None);
        assert_eq!(
            bans[0].ban.created_ms,
            NOW - 7 * 3600 * 1000 - 20 * 60 * 1000
        );
        assert_eq!(bans[1].user.name, "");
        assert_eq!(bans[1].ban.source, UNKNOWN_SOURCE);
        assert_eq!(bans[1].ban.reason.as_deref(), Some("Griefing"));
        assert!(bans[1].ban.expires_ms.is_some());
        // Unparsable dates: created is now, expires is never.
        assert_eq!(bans[2].ban.created_ms, NOW);
        assert_eq!(bans[2].ban.expires_ms, None);
    }

    #[test]
    fn a_name_only_ban_corrupts_the_file_after_earlier_entries() {
        let text = r#"[
            {"uuid": "853c80ef-3c37-49fd-aa49-938b674adae6", "name": "jeb_"},
            {"name": "nameless"},
            {"uuid": "00000000-0000-0000-0000-000000000001", "name": "after"}
        ]"#;
        let decoded = decode(AdminListKind::BannedPlayers, text, NOW);
        assert!(decoded.corrupt.is_some());
        assert_eq!(decoded.entries.len(), 1);
    }

    #[test]
    fn corrupt_documents() {
        for text in ["{", "{}", "[1]", "[{\"ip\": {}}]", "[{\"ip\": null}]"] {
            let decoded = decode(AdminListKind::BannedIps, text, NOW);
            assert!(decoded.corrupt.is_some(), "{text}");
            assert!(decoded.entries.is_empty(), "{text}");
        }
        for text in ["", "  \n", "null", "[]"] {
            let decoded = decode(AdminListKind::Ops, text, NOW);
            assert_eq!(decoded.corrupt, None, "{text:?}");
            assert!(decoded.entries.is_empty());
        }
    }

    #[test]
    fn ip_bans() {
        let text = r#"[
            {"ip": "203.0.113.7", "created": "2025-11-15 17:00:00 +0000", "source": "Server",
             "expires": "forever", "reason": "spam"},
            {"created": "2025-11-15 17:00:00 +0000"},
            {"ip": "::1", "expires": "2001-01-01 00:00:00 +0000"}
        ]"#;
        let AdminListEntries::BannedIps(bans) = decode(AdminListKind::BannedIps, text, NOW).entries
        else {
            panic!()
        };
        assert_eq!(bans.len(), 1);
        assert_eq!(bans[0].ip, "203.0.113.7");
        assert_eq!(bans[0].ban.reason.as_deref(), Some("spam"));
    }

    #[test]
    fn encoding_drops_null_reasons_and_writes_forever() {
        let entries = AdminListEntries::BannedPlayers(vec![PlayerBanEntry {
            user: steve(),
            ban: BanInfo {
                created_ms: NOW,
                source: "Server".to_owned(),
                expires_ms: None,
                reason: None,
            },
        }]);
        assert_eq!(
            encode(&entries, &TimeZone::UTC),
            "[\n  {\n    \"uuid\": \"853c80ef-3c37-49fd-aa49-938b674adae6\",\n    \"name\": \
             \"jeb_\",\n    \"created\": \"2025-11-15 17:20:00 +0000\",\n    \"source\": \
             \"Server\",\n    \"expires\": \"forever\"\n  }\n]"
        );
    }
}
