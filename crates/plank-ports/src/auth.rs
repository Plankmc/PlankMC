//! Player authentication and profile key ports.
//!
//! Online-mode login asks the session server whether the client owns the account it claims
//! ([`Authenticator`]). Separately, signed chat verifies the player's profile public key
//! ([`ProfileKeyAuthority`]). Both are wire-neutral: implementations own their crypto and
//! network details, and the ports only exchange plain data.
//!
//! [`UserCache`] remembers the last known name of a player so a rename can be reported the next
//! time the player joins.

use std::net::IpAddr;

use plank_types::{GameProfile, ProfileProperty};
use uuid::Uuid;

/// The `hasJoined` query sent to the session server for one login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQuery {
    /// The player name the client asked to join with.
    pub username: String,
    /// The server hash the client signed, or `-` when the server does not encrypt.
    pub server_hash: String,
    /// The client's address, when it is sent to the session server.
    pub ip: Option<IpAddr>,
}

/// The account the session server confirmed for a login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedProfile {
    /// The account's UUID.
    pub id: Uuid,
    /// The name the session server returned for the account, when it sent one. Vanilla
    /// and Paper log in with this name; the caller's `hello` name is the fallback.
    pub name: Option<String>,
    /// Signed profile properties such as skin textures.
    pub properties: Vec<ProfileProperty>,
}

/// The answer of the session server to a `hasJoined` query.
///
/// There is no error value and no secret in any variant: the caller decides what an
/// unreachable session server means for its login policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthOutcome {
    /// The session server confirmed that the client owns the account.
    Profile(AuthenticatedProfile),
    /// The session server rejected the query (unknown name, wrong hash, ...).
    Unverified,
    /// The session server could not be asked, or did not answer usefully.
    Unavailable,
}

/// A fully resolved game profile: the id, name and signed properties a
/// profile service answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProfile {
    /// The account's UUID.
    pub id: Uuid,
    /// The account's name, as the service reports it.
    pub name: String,
    /// Signed profile properties such as skin textures.
    pub properties: Vec<ProfileProperty>,
}

/// Resolves game profiles by name or id (vanilla's `ProfileResolver`): the
/// lookups block (they ask a profile service), so callers run them off the
/// game thread. `None` means no profile: an unknown name, an invalid player
/// name, or a service that did not answer — the callers cannot tell these
/// apart either.
pub trait ProfileLookup: Send + Sync {
    /// The profile of the account named `name`, when one is found.
    fn fetch_by_name(&self, name: &str) -> Option<ResolvedProfile>;

    /// The profile of the account with id `id`, when one is found.
    fn fetch_by_id(&self, id: Uuid) -> Option<ResolvedProfile>;
}

/// A profile resolver that finds nothing (no-network stand-in): what test
/// servers and embeddings without a profile service install.
#[derive(Debug, Default)]
pub struct NoNetworkProfileLookup;

impl ProfileLookup for NoNetworkProfileLookup {
    fn fetch_by_name(&self, _name: &str) -> Option<ResolvedProfile> {
        None
    }

    fn fetch_by_id(&self, _id: Uuid) -> Option<ResolvedProfile> {
        None
    }
}

/// Asks the session server whether a client owns the account it claims.
pub trait Authenticator: Send + Sync {
    /// Checks the login attempt described by `query`.
    fn has_joined(&self, query: &SessionQuery) -> AuthOutcome;
}

/// Verifies the profile public key a client presents for signed chat.
pub trait ProfileKeyAuthority: Send + Sync {
    /// Whether a usable profile key is loaded; when `false`, every verification fails.
    fn available(&self) -> bool;

    /// Whether `signature` is a valid signature of `payload` by the profile key.
    ///
    /// The bytes are opaque here: the implementation decides the key format and the signature
    /// algorithm.
    fn verify_profile_key(&self, payload: &[u8], signature: &[u8]) -> bool;
}

/// Remembers the previous name of players, for the "you last joined as ..." message.
pub trait UserCache: Send + Sync {
    /// The last name recorded for `uuid`, if any.
    fn previous_name(&self, uuid: Uuid) -> Option<String>;

    /// Records that `name` now belongs to `uuid`.
    fn record(&self, name: &str, uuid: Uuid);

    /// The cached profile whose name matches `name` ignoring case, with the name as it was
    /// recorded (vanilla's cache is keyed by the lower-cased name and keeps the recorded
    /// case). The default finds nothing (caches that only remember joins by UUID).
    fn by_name(&self, _name: &str) -> Option<GameProfile> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> AuthenticatedProfile {
        AuthenticatedProfile {
            id: Uuid::from_u128(7),
            name: Some("Notch".to_owned()),
            properties: vec![ProfileProperty {
                name: "textures".to_owned(),
                value: "dGV4dHVyZXM=".to_owned(),
                signature: Some("c2ln".to_owned()),
            }],
        }
    }

    #[test]
    fn auth_outcome_variants_are_distinct() {
        let authenticated = AuthOutcome::Profile(profile());
        assert_eq!(authenticated, AuthOutcome::Profile(profile()));
        assert_ne!(authenticated, AuthOutcome::Unverified);
        assert_ne!(authenticated, AuthOutcome::Unavailable);
        assert_ne!(AuthOutcome::Unverified, AuthOutcome::Unavailable);
        match authenticated {
            AuthOutcome::Profile(profile) => {
                assert_eq!(profile.id, Uuid::from_u128(7));
                assert_eq!(profile.properties.len(), 1);
                assert_eq!(profile.properties[0].name, "textures");
            }
            other => panic!("expected a profile, got {other:?}"),
        }
    }

    #[test]
    fn session_query_keeps_the_optional_ip() {
        let local = SessionQuery {
            username: "Alex".to_owned(),
            server_hash: "-".to_owned(),
            ip: Some(IpAddr::from([127, 0, 0, 1])),
        };
        let without_ip = SessionQuery {
            ip: None,
            ..local.clone()
        };
        assert_eq!(local.username, "Alex");
        assert_eq!(local.server_hash, "-");
        assert_ne!(without_ip, local);
        assert_eq!(without_ip.ip, None);
    }
}
