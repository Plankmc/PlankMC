//! Growth and decay (M9b design D10–D18): what random and scheduled ticks do to plants,
//! grass, leaves, ice and snow.
//!
//! * crops ([`crops`], [`farmland`], [`berries`]; package CR);
//! * plants ([`stalks`], [`bamboo`], [`growing`], [`vines`], [`chorus`], [`mushroom`],
//!   [`sapling`], [`eggs`], [`eyeblossom`]; package PL);
//! * spread and decay ([`spread`], [`leaves`], [`ice`], [`precipitation`]; package DC).
//!
//! [`FamiliesBehaviour`](crate::blocks::families::FamiliesBehaviour) routes the hooks here by
//! the reaction table ([`crate::blocks::reactor`]); placement, survival and shape updates stay
//! with the families. Growth rolls follow Paper's form (D2): `next_float() < modifier / (100 ·
//! N)` with the Spigot modifiers at 100.

pub mod bamboo;
pub mod berries;
pub mod chorus;
pub mod crops;
pub mod eggs;
pub mod eyeblossom;
pub mod farmland;
pub mod growing;
pub mod ice;
pub mod leaves;
pub mod mushroom;
pub mod precipitation;
pub mod sapling;
pub mod spread;
pub mod stalks;
pub mod vines;
