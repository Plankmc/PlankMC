//! `minecraft:panda`'s genes (M11d PN): the seven genes, their ids and names, the recessive
//! display rule and the random gene draw.
//!
//! The gene enum is vanilla's `Panda.Gene` in declaration order (the enum ordinal is the
//! synched byte). `brown` and `weak` are recessive: they show only when the hidden gene is
//! equal, otherwise the panda looks normal. A non-recessive main gene always shows.

use crate::loot::random::RandomSource;

/// `Panda.Gene`: the seven genes, in declaration order (the synched id is the ordinal).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Gene {
    /// `NORMAL` (0).
    #[default]
    Normal,
    /// `LAZY` (1).
    Lazy,
    /// `WORRIED` (2).
    Worried,
    /// `PLAYFUL` (3).
    Playful,
    /// `BROWN` (4), recessive.
    Brown,
    /// `WEAK` (5), recessive.
    Weak,
    /// `AGGRESSIVE` (6).
    Aggressive,
}

impl Gene {
    /// `Gene.values()`: the enum order.
    pub const ALL: [Self; 7] = [
        Self::Normal,
        Self::Lazy,
        Self::Worried,
        Self::Playful,
        Self::Brown,
        Self::Weak,
        Self::Aggressive,
    ];

    /// The highest gene id (`Gene.MAX_GENE`).
    pub const MAX_ID: i32 = 6;

    /// `getId()`: the ordinal.
    pub const fn id(self) -> i32 {
        match self {
            Self::Normal => 0,
            Self::Lazy => 1,
            Self::Worried => 2,
            Self::Playful => 3,
            Self::Brown => 4,
            Self::Weak => 5,
            Self::Aggressive => 6,
        }
    }

    /// `getSerializedName()`: the codec name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Lazy => "lazy",
            Self::Worried => "worried",
            Self::Playful => "playful",
            Self::Brown => "brown",
            Self::Weak => "weak",
            Self::Aggressive => "aggressive",
        }
    }

    /// The gene of a codec name, if it is one.
    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|gene| gene.name() == name)
    }

    /// `byId`: the enum id, out of range reads normal (`ByIdMap` strategy ZERO).
    pub const fn by_id(id: i32) -> Self {
        match id {
            1 => Self::Lazy,
            2 => Self::Worried,
            3 => Self::Playful,
            4 => Self::Brown,
            5 => Self::Weak,
            6 => Self::Aggressive,
            _ => Self::Normal,
        }
    }

    /// `isRecessive()`: brown and weak.
    pub const fn is_recessive(self) -> bool {
        matches!(self, Self::Brown | Self::Weak)
    }

    /// `getVariantFromGenes(main, hidden)`: a recessive main shows only when both are equal,
    /// a non-recessive one always.
    pub const fn variant_from(main: Self, hidden: Self) -> Self {
        if main.is_recessive() {
            if matches!(
                (main, hidden),
                (Self::Brown, Self::Brown) | (Self::Weak, Self::Weak)
            ) {
                main
            } else {
                Self::Normal
            }
        } else {
            main
        }
    }

    /// `getRandom(random)`: one bounded draw of 16, mapped to the genes (3 and 11..15 are
    /// normal).
    pub fn random(random: &mut dyn RandomSource) -> Self {
        Self::from_draw(random.next_int_bounded(16))
    }

    /// The gene a `nextInt(16)` draw maps to: 0 lazy, 1 worried, 2 playful, 4 aggressive,
    /// 5..8 weak, 9..10 brown, else normal.
    pub const fn from_draw(draw: i32) -> Self {
        match draw {
            0 => Self::Lazy,
            1 => Self::Worried,
            2 => Self::Playful,
            4 => Self::Aggressive,
            5..=8 => Self::Weak,
            9..=10 => Self::Brown,
            _ => Self::Normal,
        }
    }
}
