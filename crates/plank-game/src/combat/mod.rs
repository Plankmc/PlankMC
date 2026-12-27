//! Melee combat (M10 design D35–D38): attack strength and swings ([`strength`]), the melee
//! resolver ([`attack`]) and the sweep ([`sweep`]). The application validates the packets and
//! applies the resolver's effects (`game/combat`).
//!
//! M10b (design B40–B48) adds shields ([`shield`]), the mace ([`mace`]) and spears
//! ([`spear`]).

pub mod attack;
pub mod harm;
pub mod mace;
pub mod shield;
pub mod spear;
pub mod strength;
pub mod sweep;
