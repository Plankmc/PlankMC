//! Melee combat in the game loop (M10 design D35–D38): packet validation and the strength
//! and swing state ([`handlers`]), and applying the melee resolver's effects ([`apply`]).

mod apply;
mod handlers;

pub(in crate::game) use handlers::is_combat_packet;
