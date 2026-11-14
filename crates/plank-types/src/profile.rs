//! Player identity.

use md5::{Digest, Md5};
use uuid::Uuid;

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
