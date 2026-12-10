//! Gossip (M11e GP): the reputation a villager keeps about players, per subject UUID.
//!
//! The SK-K seam reserves the container and its lossless `Gossips` codec: every entry stays
//! exactly as stored until GP fills the typed model. In 26.3 `GossipContainer.CODEC` is a list
//! of `{Target: <UUID as four ints>, Type: "<gossip type>", Value: <positive int>}` and the
//! five types are `major_negative`, `minor_negative`, `minor_positive`, `major_positive` and
//! `trading`. Reputation is each entry's value times its type's weight; GP owns the decay,
//! transfer and saturation rules.

use plank_nbt::{Compound, Tag};

#[cfg(test)]
mod tests;

/// `GossipType`: the five kinds of gossip, named as the codec stores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GossipType {
    /// `major_negative`.
    MajorNegative,
    /// `minor_negative`.
    MinorNegative,
    /// `minor_positive`.
    MinorPositive,
    /// `major_positive`.
    MajorPositive,
    /// `trading`.
    Trading,
}

impl GossipType {
    /// Every type, in the enum's declaration order.
    pub const ALL: [Self; 5] = [
        Self::MajorNegative,
        Self::MinorNegative,
        Self::MinorPositive,
        Self::MajorPositive,
        Self::Trading,
    ];

    /// The stored name (`getSerializedName`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::MajorNegative => "major_negative",
            Self::MinorNegative => "minor_negative",
            Self::MinorPositive => "minor_positive",
            Self::MajorPositive => "major_positive",
            Self::Trading => "trading",
        }
    }

    /// The type of a stored name, `None` for an unknown one.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// `GossipContainer`: the stored entries, one raw tag each, until GP's typed model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GossipContainer {
    entries: Vec<Tag>,
}

impl GossipContainer {
    /// `readAdditionalSaveData`'s `Gossips` key.
    pub fn load(&mut self, nbt: &Compound) {
        self.entries = nbt.list("Gossips").map_or_else(Vec::new, <[Tag]>::to_vec);
    }

    /// `addAdditionalSaveData`'s `Gossips` key: the codec writes the list even when empty.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Gossips", Tag::List(self.entries.clone()));
    }

    /// The stored entries, in list order.
    pub fn entries(&self) -> &[Tag] {
        &self.entries
    }

    /// The number of stored entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
