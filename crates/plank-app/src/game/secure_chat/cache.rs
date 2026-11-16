//! The per-receiver signature cache (vanilla `MessageSignatureCache`).
//!
//! Last-seen lists are packed as 1-based ids into this 128-entry MRU cache. The packing must
//! match vanilla exactly, otherwise clients cannot unpack relayed ids.

use plank_protocol::packets::play::MessageSignature;

/// The cache capacity.
pub(crate) const CACHE_SIZE: usize = 128;

/// A 128-entry MRU cache of recently sent signatures.
#[derive(Debug, Clone)]
pub(crate) struct SignatureCache {
    entries: Vec<Option<MessageSignature>>,
}

impl Default for SignatureCache {
    fn default() -> Self {
        Self {
            entries: vec![None; CACHE_SIZE],
        }
    }
}

impl SignatureCache {
    /// The id of `signature`, if this receiver's cache still holds it.
    pub fn pack(&self, signature: &MessageSignature) -> Option<i32> {
        self.entries
            .iter()
            .position(|entry| entry.as_ref() == Some(signature))
            .and_then(|index| i32::try_from(index).ok())
    }

    /// The signature at `id`, if any (tests and parity with vanilla's `unpack`).
    #[cfg(test)]
    pub fn get(&self, id: i32) -> Option<&MessageSignature> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.entries.get(index)?.as_ref())
    }

    /// How many slots hold a signature (post-kick mutation regression).
    #[cfg(test)]
    pub fn cached_count(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }

    /// Inserts the message's own signature and its last-seen signatures with vanilla's MRU
    /// semantics: newest first, duplicates collapsed, anything past the capacity dropped.
    pub fn push(&mut self, last_seen: &[MessageSignature], signature: MessageSignature) {
        let mut queue: Vec<MessageSignature> = last_seen.to_vec();
        queue.push(signature);
        let new_entries = queue.clone();
        for slot in &mut self.entries {
            let Some(next) = queue.pop() else {
                break;
            };
            let old = slot.take();
            *slot = Some(next);
            if let Some(old) = old
                && !new_entries.contains(&old)
            {
                queue.insert(0, old);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signature(byte: u8) -> MessageSignature {
        MessageSignature(Box::new([byte; 256]))
    }

    #[test]
    fn packing_finds_the_newest_first_mru_order() {
        let mut cache = SignatureCache::default();
        let (a, b, c) = (signature(1), signature(2), signature(3));
        assert_eq!(cache.pack(&a), None);
        cache.push(&[a.clone(), b.clone()], c.clone());
        assert_eq!(cache.get(0), Some(&c));
        assert_eq!(cache.get(1), Some(&b));
        assert_eq!(cache.get(2), Some(&a));
        assert_eq!(cache.pack(&c), Some(0));
        assert_eq!(cache.pack(&b), Some(1));
        assert_eq!(cache.pack(&a), Some(2));
        assert_eq!(cache.pack(&signature(9)), None);
    }

    #[test]
    fn a_second_push_keeps_the_mru_prefix() {
        let mut cache = SignatureCache::default();
        let (a, b, c, d) = (signature(1), signature(2), signature(3), signature(4));
        cache.push(&[a.clone(), b.clone()], c.clone());
        cache.push(std::slice::from_ref(&b), d.clone());
        assert_eq!(cache.get(0), Some(&d));
        assert_eq!(cache.get(1), Some(&b));
        assert_eq!(cache.get(2), Some(&c));
        assert_eq!(cache.pack(&b), Some(1));
        assert_eq!(cache.pack(&a), Some(3));
    }

    #[test]
    fn the_cache_keeps_the_newest_128_signatures() {
        let mut cache = SignatureCache::default();
        for byte in 0..=199u8 {
            cache.push(&[], signature(byte));
        }
        assert_eq!(cache.get(0), Some(&signature(199)));
        assert_eq!(cache.get(127), Some(&signature(72)));
        assert_eq!(cache.pack(&signature(200)), None);
        assert!(
            cache
                .get(i32::try_from(CACHE_SIZE).unwrap_or(i32::MAX))
                .is_none()
        );
        assert!(cache.get(-1).is_none());
    }
}
