//! Name-keyed id translation between the 26.4 (canonical) and 26.3 id spaces (ADR 0030
//! amendment A1).
//!
//! The engine runs on the canonical 26.4 tables; a 26.3 session translates at the protocol
//! boundary. Every entry is matched by name, never by id, because an inserted registry entry
//! renumbers everything after it. A registry entry 26.3 does not have translates to `None`, and
//! content gating keeps it from ever being sent to a 26.3 client.
//!
//! The tables are generated from `data/26.3` and `data/26.4` and are independent of which
//! version's tables are compiled in as canonical.

/// One registry's id translation.
#[derive(Debug)]
pub struct RegistryTranslation {
    /// Registry identifier, e.g. `minecraft:block`.
    pub registry: &'static str,
    /// 26.4 id -> 26.3 id; `None` when 26.3 lacks the entry.
    pub to_26_3: &'static [Option<u32>],
    /// 26.3 id -> 26.4 id; `None` when 26.4 dropped the entry.
    pub from_26_3: &'static [Option<u32>],
    /// Entries only 26.4 has, by name.
    pub only_26_4: &'static [&'static str],
    /// Entries only 26.3 has, by name.
    pub only_26_3: &'static [&'static str],
}

impl RegistryTranslation {
    /// The 26.3 id of a canonical entry, `None` when 26.3 lacks it.
    pub fn to_26_3(&self, canonical: u32) -> Option<u32> {
        self.to_26_3
            .get(usize::try_from(canonical).ok()?)
            .copied()
            .flatten()
    }

    /// The canonical id of a 26.3 entry, `None` when 26.4 dropped it.
    pub fn from_26_3(&self, id: u32) -> Option<u32> {
        self.from_26_3
            .get(usize::try_from(id).ok()?)
            .copied()
            .flatten()
    }

    /// Whether a 26.3 client knows a canonical entry.
    pub fn has_26_3(&self, canonical: u32) -> bool {
        self.to_26_3(canonical).is_some()
    }
}

/// The block state space of both versions, matched by block name and property values.
#[derive(Debug)]
pub struct StateTranslation {
    /// 26.4 state id -> 26.3 state id; `None` when 26.3 lacks the state.
    pub to_26_3: &'static [Option<u32>],
    /// 26.3 state id -> 26.4 state id.
    pub from_26_3: &'static [Option<u32>],
}

impl StateTranslation {
    /// The 26.3 state id of a canonical state, `None` when 26.3 lacks it.
    pub fn to_26_3(&self, canonical: u32) -> Option<u32> {
        self.to_26_3
            .get(usize::try_from(canonical).ok()?)
            .copied()
            .flatten()
    }

    /// The canonical state id of a 26.3 state.
    pub fn from_26_3(&self, id: u32) -> Option<u32> {
        self.from_26_3
            .get(usize::try_from(id).ok()?)
            .copied()
            .flatten()
    }
}

#[rustfmt::skip]
#[path = "generated/translations.rs"]
mod generated;

pub use generated::{BLOCK_STATES, REGISTRIES};

/// The translation of registry `name`, e.g. `minecraft:block`.
pub fn registry(name: &str) -> Option<&'static RegistryTranslation> {
    REGISTRIES.iter().find(|registry| registry.registry == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name 26.3 still has translates both ways to the same entry.
    #[test]
    fn every_shared_registry_name_round_trips() {
        for registry in REGISTRIES {
            for (canonical, old) in registry.to_26_3.iter().enumerate() {
                let Some(old) = old else { continue };
                assert_eq!(
                    registry.from_26_3(*old),
                    Some(u32::try_from(canonical).unwrap()),
                    "{}",
                    registry.registry
                );
            }
            for (old, canonical) in registry.from_26_3.iter().enumerate() {
                let Some(canonical) = canonical else { continue };
                assert_eq!(
                    registry.to_26_3(*canonical),
                    Some(u32::try_from(old).unwrap()),
                    "{}",
                    registry.registry
                );
            }
        }
    }

    #[test]
    fn only_lists_match_the_maps() {
        for registry in REGISTRIES {
            let only_26_4 = registry
                .to_26_3
                .iter()
                .filter(|entry| entry.is_none())
                .count();
            assert_eq!(only_26_4, registry.only_26_4.len(), "{}", registry.registry);
            let only_26_3 = registry
                .from_26_3
                .iter()
                .filter(|entry| entry.is_none())
                .count();
            assert_eq!(only_26_3, registry.only_26_3.len(), "{}", registry.registry);
        }
    }

    #[test]
    fn registries_cover_both_data_trees() {
        let blocks = registry("minecraft:block").unwrap();
        assert!(blocks.only_26_4.contains(&"minecraft:icicle"));
        let items = registry("minecraft:item").unwrap();
        assert!(items.only_26_4.contains(&"minecraft:ice_ball"));
        // A synchronized data-driven registry is translated too.
        assert!(registry("minecraft:worldgen/biome").is_some());
        // Entries are u32 ids, not names, so a lookup outside the table is None.
        assert_eq!(blocks.to_26_3(u32::MAX), None);
        assert_eq!(blocks.from_26_3(u32::MAX), None);
    }

    /// A block state 26.3 still has maps both ways to the same state.
    #[test]
    fn every_shared_block_state_round_trips() {
        for (canonical, old) in BLOCK_STATES.to_26_3.iter().enumerate() {
            let Some(old) = old else { continue };
            assert_eq!(
                BLOCK_STATES.from_26_3(*old),
                Some(u32::try_from(canonical).unwrap())
            );
        }
        for (old, canonical) in BLOCK_STATES.from_26_3.iter().enumerate() {
            let Some(canonical) = canonical else { continue };
            assert_eq!(
                BLOCK_STATES.to_26_3(*canonical),
                Some(u32::try_from(old).unwrap())
            );
        }
    }

    #[test]
    fn block_state_space_grew_and_air_is_shared() {
        assert!(BLOCK_STATES.to_26_3.len() > BLOCK_STATES.from_26_3.len());
        assert!(BLOCK_STATES.to_26_3.contains(&None));
        // Air is state 0 in both versions.
        assert_eq!(BLOCK_STATES.to_26_3(0), Some(0));
        assert_eq!(BLOCK_STATES.from_26_3(0), Some(0));
    }
}
