//! Pregeneration (D18): when a start creates a world with a reproducible generator, the
//! chunks around the spawn are generated on worker threads and handed to storage before the
//! network binds, never overwriting a stored chunk.
//!
//! Stub: pregeneration arrives with the level and player work (M3).
