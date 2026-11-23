//! Entity physics (M10 design D10, D11): `Entity.move` over [`crate::world::BlockWorld`] in
//! vanilla's order ([`movement`]), the collision of a box with the world ([`collide`]) through
//! the blocks' entity-aware shapes ([`shapes`]), the supporting block and the friction below
//! ([`support`]), the block contact pass ([`inside`]) and fluids ([`fluid`]).

pub mod collide;
pub mod fluid;
pub mod inside;
pub mod movement;
pub mod shapes;
pub mod support;
