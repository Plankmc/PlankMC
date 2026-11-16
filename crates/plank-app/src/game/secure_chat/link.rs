//! The signed-message chain link (vanilla `SignedMessageLink`).
//!
//! A link identifies one message in one player's chain: the sender UUID, the session UUID and a
//! monotonically increasing index. The server never trusts an index from the client; it keeps the
//! expected link per session and advances it after every accepted signature.

use uuid::Uuid;

/// One position in a player's signed-message chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SignedLink {
    /// Zero-based index inside the chain.
    pub index: i32,
    /// The player's profile UUID.
    pub sender: Uuid,
    /// The chat session UUID chosen by the client.
    pub session: Uuid,
}

impl SignedLink {
    /// The first link of a new chat session.
    pub fn root(sender: Uuid, session: Uuid) -> Self {
        Self {
            index: 0,
            sender,
            session,
        }
    }

    /// The next link, or `None` when the index space is exhausted (the chain ends).
    pub fn advance(self) -> Option<Self> {
        self.index
            .checked_add(1)
            .map(|index| Self { index, ..self })
    }

    /// Whether this link is strictly after `other` in the same sender's session
    /// (receiver-side rule; the server only needs [`SignedLink::advance`]).
    #[cfg(test)]
    pub fn is_descendant_of(self, other: Self) -> bool {
        self.index > other.index && self.sender == other.sender && self.session == other.session
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_advance_and_stop_at_the_end_of_the_index_space() {
        let sender = Uuid::from_u128(1);
        let session = Uuid::from_u128(2);
        let root = SignedLink::root(sender, session);
        assert_eq!(root.index, 0);
        assert_eq!(root.sender, sender);
        assert_eq!(root.session, session);
        let next = root.advance().expect("index 0 advances");
        assert_eq!(next.index, 1);

        let last = SignedLink {
            index: i32::MAX,
            ..root
        };
        assert_eq!(last.advance(), None);
        assert!(next.is_descendant_of(root));
        assert!(!root.is_descendant_of(next));
        assert!(!next.is_descendant_of(next), "strictly greater");
        let other_session = SignedLink {
            session: Uuid::from_u128(3),
            ..next
        };
        assert!(!other_session.is_descendant_of(root));
    }
}
