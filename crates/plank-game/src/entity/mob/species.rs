//! The species of a mob and their own fields (M11a design §3.1, MB): data and codec only,
//! the behaviour lives in [`super::kinds`].
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

use plank_nbt::Compound;

/// The species of a mob, with the fields of its subclasses.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Species {
    /// A mob type without species fields of its own (or not simulated yet).
    #[default]
    Generic,
    /// `minecraft:zombie`.
    Zombie(ZombieData),
    /// `minecraft:husk`.
    Husk(ZombieData),
    /// `minecraft:skeleton`.
    Skeleton(SkeletonData),
    /// `minecraft:cow`.
    Cow(CowData),
    /// `minecraft:chicken`.
    Chicken(ChickenData),
    /// `minecraft:armadillo`.
    Armadillo(ArmadilloData),
}

impl Species {
    /// The species of `minecraft:entity_type` id `type_id`, with fresh fields.
    pub fn for_type(type_id: i32) -> Self {
        Self::Generic
    }

    /// Reads the species keys of `nbt` into this species.
    pub fn load(&mut self, nbt: &Compound) {}

    /// Writes the species keys into `out`, in vanilla's order.
    pub fn save(&self, out: &mut Compound) {}
}

/// `Zombie`'s fields (also the husk's).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZombieData {}

/// `AbstractSkeleton` and `Skeleton`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkeletonData {}

/// `Cow`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CowData {}

/// `Chicken`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChickenData {}

/// `Armadillo`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArmadilloData {}
