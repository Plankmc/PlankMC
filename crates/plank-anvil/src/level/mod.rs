//! `level.dat` and the saved data Plank reads and writes (R51-R56).
//!
//! Stub: the public signatures are final; the implementation arrives with the level work
//! (M3).

use plank_nbt::Compound;
use plank_ports::{FlatSettings, StoredGenerator};

/// Reads the seed and the overworld generator from a `world_gen_settings` document's `data`.
/// `Err` only for a missing seed or overworld entry; anything else Plank cannot build reads
/// as [`StoredGenerator::Other`].
pub fn parse_world_gen_settings(data: &Compound) -> Result<(i64, StoredGenerator), String> {
    Err(format!(
        "reading world_gen_settings ({} keys) is not implemented yet",
        data.len()
    ))
}

/// The `world_gen_settings` `data` of a new world, exactly as Paper writes it (R55).
pub fn world_gen_settings_for_new_world(seed: i64, flat: &FlatSettings) -> Compound {
    unimplemented!(
        "new-world settings (seed {seed}, {} layers) are not implemented yet",
        flat.layers.len()
    )
}
