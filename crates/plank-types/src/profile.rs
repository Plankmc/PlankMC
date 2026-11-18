//! Player identity.

use md5::{Digest, Md5};
use uuid::Uuid;

use crate::Identifier;
use crate::text::NbtValue;

/// A signed profile property, e.g. `textures` (skin and cape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileProperty {
    /// Property name, e.g. `textures`.
    pub name: String,
    /// Base64 encoded value.
    pub value: String,
    /// Base64 encoded Mojang signature, if signed.
    pub signature: Option<String>,
}

/// A player's identity: UUID, name and profile properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameProfile {
    /// The player's UUID.
    pub id: Uuid,
    /// The player's name (at most 16 characters).
    pub name: String,
    /// Profile properties such as skin textures.
    pub properties: Vec<ProfileProperty>,
}

impl GameProfile {
    /// Creates the profile an offline-mode server assigns to `name`.
    pub fn offline(name: &str) -> Self {
        Self {
            id: offline_uuid(name),
            name: name.to_owned(),
            properties: Vec::new(),
        }
    }
}

/// A profile that may still need resolving (vanilla `ResolvableProfile`): the `profile`
/// component of player heads and the player sprite of object text components.
///
/// Vanilla distinguishes a *static* profile (complete, or partial with properties or with both
/// a name and an id) from a *dynamic* one (only a name or only an id, resolved later); both
/// are the `body` here, with [`ResolvableProfile::is_dynamic`] telling them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvableProfile {
    /// The profile data.
    pub body: ProfileBody,
    /// Skin overrides.
    pub skin: SkinPatch,
}

/// The profile data of a [`ResolvableProfile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileBody {
    /// A complete profile: id, name and properties.
    Complete(GameProfile),
    /// Some of the fields.
    Partial {
        /// The player name.
        name: Option<String>,
        /// The player UUID.
        id: Option<Uuid>,
        /// Profile properties, grouped by name in first-seen order.
        properties: Vec<ProfileProperty>,
    },
}

/// Skin overrides of a [`ResolvableProfile`] (vanilla `PlayerSkin.Patch`): texture
/// identifiers and the model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SkinPatch {
    /// Body texture.
    pub texture: Option<Identifier>,
    /// Cape texture.
    pub cape: Option<Identifier>,
    /// Elytra texture.
    pub elytra: Option<Identifier>,
    /// Player model: `true` for the slim model, `false` for the wide one.
    pub slim: Option<bool>,
}

impl ResolvableProfile {
    /// A dynamic profile resolved from a player name (also what a bare name string decodes
    /// to).
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            body: ProfileBody::Partial {
                name: Some(name.into()),
                id: None,
                properties: Vec::new(),
            },
            skin: SkinPatch::default(),
        }
    }

    /// The persistent map form (`ResolvableProfile.CODEC`) as an NBT tree, keys in codec
    /// order: `id`/`name`/`properties`, then the skin fields. UUIDs are int arrays and
    /// properties a list of `{name, value, signature?}`.
    pub fn to_nbt_value(&self) -> NbtValue {
        let uuid = |id: &Uuid| NbtValue::IntArray(crate::text::uuid_to_ints(*id).to_vec());
        let properties = |list: &[ProfileProperty]| {
            NbtValue::List(
                list.iter()
                    .map(|p| {
                        let mut entry = vec![
                            ("name".to_owned(), NbtValue::String(p.name.clone())),
                            ("value".to_owned(), NbtValue::String(p.value.clone())),
                        ];
                        if let Some(signature) = &p.signature {
                            entry.push((
                                "signature".to_owned(),
                                NbtValue::String(signature.clone()),
                            ));
                        }
                        NbtValue::Compound(entry)
                    })
                    .collect(),
            )
        };
        let mut map = Vec::new();
        let (name, id, list) = match &self.body {
            ProfileBody::Complete(game) => {
                map.push(("id".to_owned(), uuid(&game.id)));
                map.push(("name".to_owned(), NbtValue::String(game.name.clone())));
                (None, None, &game.properties)
            }
            ProfileBody::Partial {
                name,
                id,
                properties,
            } => (name.as_ref(), id.as_ref(), properties),
        };
        if let Some(name) = name {
            map.push(("name".to_owned(), NbtValue::String(name.clone())));
        }
        if let Some(id) = id {
            map.push(("id".to_owned(), uuid(id)));
        }
        if !list.is_empty() {
            map.push(("properties".to_owned(), properties(list)));
        }
        for (key, texture) in [
            ("texture", &self.skin.texture),
            ("cape", &self.skin.cape),
            ("elytra", &self.skin.elytra),
        ] {
            if let Some(texture) = texture {
                map.push((key.to_owned(), NbtValue::String(texture.to_string())));
            }
        }
        if let Some(slim) = self.skin.slim {
            let model = if slim { "slim" } else { "wide" };
            map.push(("model".to_owned(), NbtValue::String(model.to_owned())));
        }
        NbtValue::Compound(map)
    }

    /// Reads the persistent form from an NBT tree (a bare name or the map form). Validation
    /// beyond the shape (name characters, list limits) is left to the item codecs.
    pub fn from_nbt_value(value: &NbtValue) -> Option<Self> {
        let entries = match value {
            NbtValue::String(name) => return Some(Self::named(name.clone())),
            NbtValue::Compound(entries) => entries,
            _ => return None,
        };
        let get = |key: &str| entries.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v);
        let string = |key: &str| -> Option<Option<String>> {
            match get(key) {
                None => Some(None),
                Some(NbtValue::String(s)) => Some(Some(s.clone())),
                Some(_) => None,
            }
        };
        let id = match get("id") {
            None => None,
            Some(NbtValue::IntArray(ints)) => Some(crate::text::uuid_from_ints(
                ints.as_slice().try_into().ok()?,
            )),
            Some(_) => return None,
        };
        let name = string("name")?;
        let properties = match get("properties") {
            None => Vec::new(),
            Some(NbtValue::List(items)) => items
                .iter()
                .map(|item| {
                    let NbtValue::Compound(p) = item else {
                        return None;
                    };
                    let field = |key: &str| {
                        p.iter().find(|(k, _)| k == key).and_then(|(_, v)| match v {
                            NbtValue::String(s) => Some(s.clone()),
                            _ => None,
                        })
                    };
                    Some(ProfileProperty {
                        name: field("name")?,
                        value: field("value")?,
                        signature: field("signature"),
                    })
                })
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        };
        let texture = |key: &str| -> Option<Option<Identifier>> {
            match string(key)? {
                None => Some(None),
                Some(text) => Identifier::parse(&text).ok().map(Some),
            }
        };
        let slim = match string("model")?.as_deref() {
            None => None,
            Some("slim") => Some(true),
            Some("wide") => Some(false),
            Some(_) => return None,
        };
        let body = match (id, name) {
            (Some(id), Some(name)) => ProfileBody::Complete(GameProfile {
                id,
                name,
                properties,
            }),
            (id, name) => ProfileBody::Partial {
                name,
                id,
                properties,
            },
        };
        Some(Self {
            body,
            skin: SkinPatch {
                texture: texture("texture")?,
                cape: texture("cape")?,
                elytra: texture("elytra")?,
                slim,
            },
        })
    }

    /// Whether vanilla treats the profile as dynamic: partial, without properties, with
    /// exactly one of name and id.
    pub fn is_dynamic(&self) -> bool {
        match &self.body {
            ProfileBody::Complete(_) => false,
            ProfileBody::Partial {
                name,
                id,
                properties,
            } => properties.is_empty() && name.is_some() != id.is_some(),
        }
    }
}

/// The UUID an offline-mode server assigns to a player name.
///
/// Matches Java's `UUID.nameUUIDFromBytes(("OfflinePlayer:" + name).getBytes(UTF_8))`: an MD5
/// digest of the bytes *without* a namespace, with the version set to 3 and the IETF variant.
/// This is **not** the same as `Uuid::new_v3`, which prepends a namespace UUID.
pub fn offline_uuid(name: &str) -> Uuid {
    let mut hasher = Md5::new();
    hasher.update(b"OfflinePlayer:");
    hasher.update(name.as_bytes());
    let mut bytes: [u8; 16] = hasher.finalize().into();
    bytes[6] = (bytes[6] & 0x0f) | 0x30; // version 3
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // IETF variant
    Uuid::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_matches_java() {
        // Values computed with Java 17: UUID.nameUUIDFromBytes("OfflinePlayer:<name>").
        assert_eq!(
            offline_uuid("Notch").to_string(),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
        assert_eq!(
            offline_uuid("jeb_").to_string(),
            "a762f560-4fce-3236-812a-b80efff0b62b"
        );
        assert_eq!(
            offline_uuid("Steve").to_string(),
            "5627dd98-e6be-3c21-b8a8-e92344183641"
        );
    }
}
