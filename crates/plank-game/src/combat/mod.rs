//! Melee combat (M10 design D35–D38): attack strength and swings ([`strength`]), the melee
//! resolver ([`attack`]) and the sweep ([`sweep`]). The application validates the packets and
//! applies the resolver's effects (`game/combat`).

pub mod attack;
pub mod strength;
pub mod sweep;
