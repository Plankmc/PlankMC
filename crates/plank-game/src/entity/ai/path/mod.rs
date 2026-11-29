//! Pathfinding (M11a design §3.5): path types, nodes, the binary heap, paths, the A* finder,
//! the path type cache and the node evaluators.
//!
//! Owners (design §5): PF owns this core and [`evaluator`]'s `mod` and `walk`; PE owns the
//! swim, fly and amphibious evaluators.

pub mod cache;
pub mod context;
pub mod evaluator;
pub mod finder;
#[cfg(test)]
pub(crate) mod fixture;
pub mod heap;
pub mod node;
#[allow(
    clippy::module_inception,
    reason = "vanilla's `Path` in the path package (design §3.5)"
)]
pub mod path;
pub mod types;
