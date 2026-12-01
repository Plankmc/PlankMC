//! `WaterBoundPathNavigation` (M11a design §5 NV, P7): the swim evaluator (breaching for
//! dolphins, doors never passed); it updates its path only in a liquid (or always when it can
//! breach), measures the mob at half its height, walks to the node's raw height, cuts corners
//! along a collider ray, stops within half a block vertically, takes any block that is not a
//! full cube as a stable destination, and ignores `setCanFloat`. The bodies live in
//! [`super::PathNavigation`].
