//! `AmphibiousPathNavigation` (M11a design §5 NV, P7): the amphibious evaluator (no shallow
//! preference); it always updates its path, measures the mob at half its height, walks to the
//! node's raw height, cuts corners along a collider ray only in a liquid, takes any block over
//! a block that is not air as a stable destination, and ignores `setCanFloat`. Its searches
//! leave the mob's water malus at 0, as vanilla. The bodies live in [`super::PathNavigation`].
