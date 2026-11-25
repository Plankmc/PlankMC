//! Melee combat in the game loop (M10 design D35–D38): packet validation and the strength
//! and swing state ([`handlers`]), and applying the melee resolver's effects ([`apply`]).
//! M10b (design B45, B48) adds the spear's jab and the attack on a redirectable projectile
//! ([`stab`]).

mod apply;
mod handlers;
mod stab;

pub(in crate::game) use handlers::is_combat_packet;
