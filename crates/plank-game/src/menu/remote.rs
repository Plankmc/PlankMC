//! What the client is believed to hold, per slot (vanilla `RemoteSlot.Synchronized`).
//!
//! A remote slot is either a copy of a stack the server sent ([`RemoteSlot::Forced`]) or the
//! hashed stack the client reported in its last `container_click` ([`RemoteSlot::Hashed`]).
//! A hashed slot that matches the server's stack is upgraded to a forced copy, so the hash is
//! computed at most once per change. A slot that was never synchronised matches nothing.

use plank_items::ItemStack;
use plank_items::hash::{HashCache, HashedStackRef, matches_hashed};

use super::slot::stacks_match;

/// The client's view of one slot (or of the carried stack).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum RemoteSlot {
    /// Never synchronised: nothing matches.
    #[default]
    Unknown,
    /// The server sent (or knows the client applied) this stack.
    Forced(ItemStack),
    /// The client reported this hashed stack.
    Hashed(HashedStackRef<'static>),
}

impl RemoteSlot {
    /// `force`: the client now holds `stack`.
    pub fn force(&mut self, stack: &ItemStack) {
        *self = Self::Forced(stack.clone());
    }

    /// `receive`: the client reported `hashed`.
    pub fn receive(&mut self, hashed: HashedStackRef<'static>) {
        *self = Self::Hashed(hashed);
    }

    /// `matches`: whether the client holds `stack`. A matching hash becomes a forced copy.
    pub fn matches(&mut self, stack: &ItemStack, cache: &mut HashCache) -> bool {
        match self {
            Self::Unknown => false,
            Self::Forced(remote) => stacks_match(remote, stack),
            Self::Hashed(hashed) => {
                let matched = matches_hashed(stack, hashed, cache);
                if matched {
                    self.force(stack);
                }
                matched
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_items::ItemId;
    use plank_items::hash::hash_stack;

    #[test]
    fn hashed_match_upgrades_to_forced() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut cache = HashCache::new();
        let stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 5);
        let mut remote = RemoteSlot::default();
        assert!(!remote.matches(&ItemStack::EMPTY, &mut cache));
        remote.receive(hash_stack(&stone).unwrap());
        assert!(!remote.matches(&stone.copy_with_count(4), &mut cache));
        assert!(matches!(remote, RemoteSlot::Hashed(_)));
        assert!(remote.matches(&stone, &mut cache));
        assert_eq!(remote, RemoteSlot::Forced(stone));
    }
}
