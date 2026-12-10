//! Shared tame and owner state (M11d design §3.4, SK-M): the semantic owner, tame and
//! sitting values with a lossless `Owner` codec.
//!
//! Kinds do not share one key set. The tamable base stores `Owner` and `Sitting`; the
//! abstract horse stores `Owner` and `Tame` (it writes no `Sitting`); some kinds have no
//! owner at all. [`TameKeys`] names the keys a caller uses, so no kind assumes another's.
//!
//! `Owner` is the four-int array of the vanilla UUID codec (big-endian: the most
//! significant bits first). A tag that is not that canonical form - a short array, another
//! type or the legacy player-name string - is kept verbatim in [`TameData::raw_owner`] and
//! written back unchanged on save. Resolving an offline player name is deliberately not
//! done here: it needs the server's profile cache, which this seam does not touch.
//!
//! Not here yet (the remaining tame core): the `tame(player)` event hook, owner lookup
//! through the entity index, teleport to the owner, the owner hurt/target bookkeeping,
//! heart events, `can_attack`/`want_to_attack` and each kind's synched flag mapping.

use plank_nbt::{Compound, Tag};

use super::anger::{uuid_from_ints, uuid_to_ints};

/// The keys a kind stores its tame state under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TameKeys {
    /// The owner UUID key (`Owner` in both the tamable base and the abstract horse).
    pub owner: &'static str,
    /// The sit key, when the kind has one (`Sitting` in the tamable base).
    pub sitting: Option<&'static str>,
    /// The separate tamed flag, when the kind has one (`Tame` in the abstract horse).
    pub tame: Option<&'static str>,
}

impl TameKeys {
    /// The tamable base: `Owner`, `Sitting`, and the tamed state derived from the owner.
    pub const TAMABLE: Self = Self {
        owner: "Owner",
        sitting: Some("Sitting"),
        tame: None,
    };

    /// The abstract horse: `Owner` and `Tame`; the source writes no `Sitting` key.
    pub const ABSTRACT_HORSE: Self = Self {
        owner: "Owner",
        sitting: None,
        tame: Some("Tame"),
    };
}

/// A mob's semantic tame state and the unread `Owner` tag.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TameData {
    /// The owner's UUID, when `Owner` is a canonical four-int array.
    pub owner: Option<u128>,
    /// The tamed flag: the stored `Tame` when the kind has one, else whether it has an
    /// owner.
    pub tame: bool,
    /// `Sitting` (the ordered-to-sit flag).
    pub sitting: bool,
    /// The `Owner` tag exactly as read when it is not a canonical UUID.
    raw_owner: Option<Tag>,
}

impl TameData {
    /// `readAdditionalSaveData` of the tamable base.
    pub fn load(&mut self, nbt: &Compound) {
        self.load_with(nbt, TameKeys::TAMABLE);
    }

    /// Reads the keys named by `keys`.
    pub fn load_with(&mut self, nbt: &Compound, keys: TameKeys) {
        self.owner = None;
        self.raw_owner = None;
        if let Some(tag) = nbt.get(keys.owner) {
            match owner_of(tag) {
                Some(uuid) => self.owner = Some(uuid),
                None => self.raw_owner = Some(tag.clone()),
            }
        }
        self.sitting = keys
            .sitting
            .and_then(|key| nbt.boolean(key))
            .unwrap_or(false);
        self.tame = match keys.tame {
            Some(key) => nbt.boolean(key).unwrap_or(false),
            None => self.owner.is_some(),
        };
    }

    /// `addAdditionalSaveData` of the tamable base.
    pub fn save(&self, out: &mut Compound) {
        self.save_with(out, TameKeys::TAMABLE);
    }

    /// Writes the keys named by `keys` in the source order: `Tame` (if the kind has it),
    /// then `Owner`, then `Sitting` (if the kind has it).
    pub fn save_with(&self, out: &mut Compound, keys: TameKeys) {
        if let Some(key) = keys.tame {
            out.insert(key, self.tame);
        }
        match (&self.raw_owner, self.owner) {
            // A malformed tag round trips unchanged; it is never rewritten as a UUID.
            (Some(raw), _) => {
                out.insert(keys.owner, raw.clone());
            }
            (None, Some(uuid)) => {
                out.insert(keys.owner, Tag::IntArray(uuid_to_ints(uuid).to_vec()));
            }
            (None, None) => {}
        }
        if let Some(key) = keys.sitting {
            out.insert(key, self.sitting);
        }
    }

    /// The `Owner` tag kept verbatim, when it was not a canonical UUID.
    pub fn raw_owner(&self) -> Option<&Tag> {
        self.raw_owner.as_ref()
    }

    /// Sets the semantic owner and drops any raw tag kept from a malformed one.
    pub fn set_owner(&mut self, owner: Option<u128>) {
        self.owner = owner;
        self.raw_owner = None;
    }

    /// `isOwnedBy(uuid)`.
    pub const fn is_owned_by(&self, uuid: u128) -> bool {
        match self.owner {
            Some(owner) => owner == uuid,
            None => false,
        }
    }
}

/// The UUID of an `Owner` tag, `None` unless it is the canonical four-int array.
fn owner_of(tag: &Tag) -> Option<u128> {
    match tag {
        Tag::IntArray(parts) => match parts.as_slice() {
            [a, b, c, d] => Some(uuid_from_ints([*a, *b, *c, *d])),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: u128 = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;

    fn owner_tag(uuid: u128) -> Tag {
        Tag::IntArray(crate::entity::mob::anger::uuid_to_ints(uuid).to_vec())
    }

    #[test]
    fn m11d_tame_reads_a_missing_owner() {
        let mut data = TameData::default();
        data.load(&Compound::new());
        assert_eq!(data, TameData::default());
        assert!(!data.tame);
        assert!(!data.sitting);
        assert_eq!(data.raw_owner(), None);
        let mut out = Compound::new();
        data.save(&mut out);
        // The tamable base always writes Sitting, even false.
        assert_eq!(out, Compound::new().with("Sitting", false));
    }

    #[test]
    fn m11d_tame_reads_a_known_owner() {
        let nbt = Compound::new()
            .with("Owner", owner_tag(OWNER))
            .with("Sitting", true);
        let mut data = TameData::default();
        data.load(&nbt);
        assert_eq!(data.owner, Some(OWNER));
        assert!(data.tame, "a tamable mob with an owner is tamed");
        assert!(data.sitting);
        assert!(data.is_owned_by(OWNER));
        assert!(!data.is_owned_by(OWNER ^ 1));
        assert_eq!(data.raw_owner(), None);
        let mut out = Compound::new();
        data.save(&mut out);
        assert_eq!(out, nbt, "the known owner round trips");
    }

    #[test]
    fn m11d_tame_preserves_a_malformed_owner() {
        for raw in [
            Tag::IntArray(vec![1, 2, 3]),
            Tag::IntArray(vec![1, 2, 3, 4, 5]),
            Tag::Int(7),
            Tag::String("Notch".to_owned()),
        ] {
            let nbt = Compound::new()
                .with("Owner", raw.clone())
                .with("Sitting", false);
            let mut data = TameData::default();
            data.load(&nbt);
            assert_eq!(data.owner, None, "{raw:?} is not a UUID");
            assert!(!data.tame, "{raw:?} leaves the mob untamed");
            assert_eq!(data.raw_owner(), Some(&raw));
            let mut out = Compound::new();
            data.save(&mut out);
            assert_eq!(out.get("Owner"), Some(&raw), "the raw Owner round trips");
        }
    }

    #[test]
    fn m11d_tame_reads_the_horse_keys() {
        let nbt = Compound::new()
            .with("Tame", true)
            .with("Owner", owner_tag(OWNER))
            .with("Sitting", true);
        let mut data = TameData::default();
        data.load_with(&nbt, TameKeys::ABSTRACT_HORSE);
        assert_eq!(data.owner, Some(OWNER));
        assert!(data.tame);
        assert!(!data.sitting, "the abstract horse has no Sitting key");
        let mut out = Compound::new();
        data.save_with(&mut out, TameKeys::ABSTRACT_HORSE);
        assert_eq!(
            out,
            Compound::new()
                .with("Tame", true)
                .with("Owner", owner_tag(OWNER))
        );
    }

    #[test]
    fn m11d_tame_set_owner_drops_the_raw_tag() {
        let mut data = TameData::default();
        data.load(&Compound::new().with("Owner", Tag::String("Notch".to_owned())));
        assert!(data.raw_owner().is_some());
        data.set_owner(Some(5));
        assert_eq!(data.raw_owner(), None);
        let mut out = Compound::new();
        data.save(&mut out);
        assert_eq!(out.get("Owner"), Some(&owner_tag(5)));
    }
}
