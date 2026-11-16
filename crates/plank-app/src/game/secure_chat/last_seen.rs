//! The server-side last-seen window (vanilla `LastSeenMessagesValidator`).
//!
//! Every signed `player_chat` sent to a client is tracked; the client acknowledges what it saw
//! in the next chat or `chat_ack`. A validation failure is a kick, not a dropped message.

use plank_protocol::packets::play::{LastSeenUpdate, MessageSignature};

/// The acknowledgement window size.
pub(crate) const WINDOW: usize = 20;
/// How many tracked (unacknowledged or not yet dropped) messages trigger the kick.
pub(crate) const TRACKED_CAP: usize = 4096;

/// A tracked message and whether the client still has to acknowledge it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    signature: MessageSignature,
    pending: bool,
}

/// The per-connection last-seen state.
///
/// It starts as [`WINDOW`] empty slots. Every signed message sent to the client appends one
/// entry (except consecutive duplicates); a successful update marks acknowledged entries and
/// drops the entries the client skipped.
#[derive(Debug, Clone)]
pub(crate) struct LastSeenValidator {
    tracked: Vec<Option<Tracked>>,
    /// Vanilla's `lastPendingMessage`: dedupes the same signature even after acknowledgement.
    last_pending: Option<MessageSignature>,
}

/// A failed offset, acknowledgement bit or checksum. The caller kicks with
/// `multiplayer.disconnect.chat_validation_failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ValidationError;

impl Default for LastSeenValidator {
    fn default() -> Self {
        Self {
            tracked: vec![None; WINDOW],
            last_pending: None,
        }
    }
}

impl LastSeenValidator {
    /// Applies a full `LastSeenMessages.Update` and returns the reconstructed last-seen list,
    /// oldest first, ready to enter the next signature payload.
    pub fn apply_update(
        &mut self,
        update: LastSeenUpdate,
    ) -> Result<Vec<MessageSignature>, ValidationError> {
        self.apply_offset(update.offset.0)?;
        // The wire carries 24 bits; only the first 20 are meaningful.
        if update.acknowledged.0[2] & 0xf0 != 0 {
            return Err(ValidationError);
        }
        let mut last_seen = Vec::new();
        for (index, entry) in self.tracked.iter_mut().enumerate().take(WINDOW) {
            if update.acknowledged.get(index) {
                let Some(tracked) = entry.as_mut() else {
                    return Err(ValidationError);
                };
                tracked.pending = false;
                last_seen.push(tracked.signature.clone());
            } else {
                match entry {
                    None => {}
                    Some(tracked) if tracked.pending => *entry = None,
                    Some(_) => return Err(ValidationError),
                }
            }
        }
        if update.checksum != 0 && update.checksum.to_ne_bytes()[0] != checksum(&last_seen) {
            return Err(ValidationError);
        }
        Ok(last_seen)
    }

    /// Drops the first `offset` tracked entries (`chat_ack` uses only this part).
    pub fn apply_offset(&mut self, offset: i32) -> Result<(), ValidationError> {
        let offset = usize::try_from(offset).map_err(|_| ValidationError)?;
        let max = self.tracked.len().saturating_sub(WINDOW);
        if offset > max {
            return Err(ValidationError);
        }
        for _ in self.tracked.drain(..offset) {}
        Ok(())
    }

    /// Records a signed message sent to the client, deduplicating consecutive repeats.
    pub fn add_pending(&mut self, signature: MessageSignature) {
        if self.last_pending.as_ref() == Some(&signature) {
            return;
        }
        self.last_pending = Some(signature.clone());
        self.tracked.push(Some(Tracked {
            signature,
            pending: true,
        }));
    }

    /// How many entries are tracked (the >4096 kick condition).
    pub fn tracked_count(&self) -> usize {
        self.tracked.len()
    }
}

/// Vanilla's checksum: Java `Arrays.hashCode` per signature (signed bytes, i32 wrapping), the
/// same reduction over the list, the low byte, and 0 mapped to 1.
pub(crate) fn checksum(signatures: &[MessageSignature]) -> u8 {
    let mut list = 1i32;
    for signature in signatures {
        let mut hash = 1i32;
        for &byte in &signature.0 {
            hash = hash
                .wrapping_mul(31)
                .wrapping_add(i32::from(i8::from_ne_bytes([byte])));
        }
        list = list.wrapping_mul(31).wrapping_add(hash);
    }
    let low = list.to_le_bytes()[0];
    if low == 0 { 1 } else { low }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signature(byte: u8) -> MessageSignature {
        MessageSignature(Box::new([byte; 256]))
    }

    fn update(offset: i32, bits: &[usize], checksum: i8) -> LastSeenUpdate {
        let mut acknowledged = plank_protocol::types::FixedBitSet::default();
        for bit in bits {
            acknowledged.set(*bit);
        }
        LastSeenUpdate {
            offset: plank_protocol::types::VarInt(offset),
            acknowledged,
            checksum,
        }
    }

    #[test]
    fn the_empty_list_checksum_is_one() {
        assert_eq!(checksum(&[]), 1);
    }

    #[test]
    fn initial_updates_accept_zero_or_the_empty_checksum() {
        let mut validator = LastSeenValidator::default();
        assert_eq!(validator.apply_update(update(0, &[], 0)), Ok(Vec::new()));
        let mut validator = LastSeenValidator::default();
        assert_eq!(validator.apply_update(update(0, &[], 1)), Ok(Vec::new()));
        let mut validator = LastSeenValidator::default();
        assert_eq!(
            validator.apply_update(update(0, &[], 2)),
            Err(ValidationError)
        );
    }

    #[test]
    fn an_offset_cannot_skip_more_than_the_window_allows() {
        let mut validator = LastSeenValidator::default();
        assert_eq!(validator.apply_offset(1), Err(ValidationError));
        assert_eq!(validator.apply_offset(-1), Err(ValidationError));
        validator.add_pending(signature(1));
        assert_eq!(validator.apply_offset(1), Ok(()));
        assert_eq!(validator.tracked_count(), WINDOW);
        assert_eq!(validator.apply_offset(1), Err(ValidationError));
    }

    #[test]
    fn acknowledging_a_pending_message_returns_its_signature() {
        let mut validator = LastSeenValidator::default();
        validator.add_pending(signature(7));
        assert_eq!(validator.apply_offset(1), Ok(()));
        let expected = vec![signature(7)];
        let mut with_checksum = update(0, &[WINDOW - 1], 0);
        with_checksum.checksum = i8::from_ne_bytes([checksum(&expected)]);
        assert_eq!(validator.apply_update(with_checksum), Ok(expected));
    }

    #[test]
    fn acknowledging_an_empty_slot_fails() {
        let mut validator = LastSeenValidator::default();
        assert_eq!(
            validator.apply_update(update(0, &[0], 0)),
            Err(ValidationError)
        );
    }

    #[test]
    fn ignoring_an_acknowledged_message_fails() {
        let mut validator = LastSeenValidator::default();
        validator.add_pending(signature(7));
        validator.apply_offset(1).unwrap();
        let expected = vec![signature(7)];
        let mut ack = update(0, &[WINDOW - 1], 0);
        ack.checksum = i8::from_ne_bytes([checksum(&expected)]);
        validator.apply_update(ack).unwrap();
        // The entry is still inside the window but no longer pending.
        assert_eq!(
            validator.apply_update(update(0, &[], 0)),
            Err(ValidationError)
        );
    }

    #[test]
    fn bits_at_or_above_the_window_fail() {
        let mut validator = LastSeenValidator::default();
        assert_eq!(
            validator.apply_update(update(0, &[20], 0)),
            Err(ValidationError)
        );
        let mut validator = LastSeenValidator::default();
        assert_eq!(
            validator.apply_update(update(0, &[23], 0)),
            Err(ValidationError)
        );
    }

    #[test]
    fn a_checksum_mismatch_fails() {
        let mut validator = LastSeenValidator::default();
        validator.add_pending(signature(7));
        validator.apply_offset(1).unwrap();
        let expected = vec![signature(7)];
        let good = checksum(&expected);
        assert_eq!(
            validator.apply_update(update(0, &[WINDOW - 1], i8::from_ne_bytes([good ^ 0xff]))),
            Err(ValidationError)
        );
    }

    #[test]
    fn consecutive_duplicates_are_tracked_once() {
        let mut validator = LastSeenValidator::default();
        validator.add_pending(signature(1));
        validator.add_pending(signature(1));
        assert_eq!(validator.tracked_count(), WINDOW + 1);
    }

    #[test]
    fn the_pending_cap_is_4096_tracked_entries() {
        let mut validator = LastSeenValidator::default();
        for index in 0..(TRACKED_CAP - WINDOW) {
            // Consecutive duplicates are deduplicated, so alternate to add every entry.
            validator.add_pending(signature(u8::try_from(index % 2 + 1).unwrap_or(1)));
        }
        assert_eq!(validator.tracked_count(), TRACKED_CAP);
        validator.add_pending(signature(3));
        assert!(validator.tracked_count() > TRACKED_CAP);
        assert_eq!(validator.tracked_count(), TRACKED_CAP + 1);
    }
}
