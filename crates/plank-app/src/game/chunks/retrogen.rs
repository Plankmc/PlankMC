//! The 26.4 retrogen a stored chunk carries: its 64-cell noise biomes, kept in the section's
//! `noise_biomes` compound, and the record that says the biomes step reruns. The Anvil codec
//! only lets a supported record through as a loaded chunk, so the app finishes it here.
//!
//! A chunk whose step ran keeps both the record and its noise until its eight neighbours have
//! run theirs too: the official server needs a neighbour's noise at the biomes step, and a
//! chunk that dropped it first would answer with its upscaled blocks instead, making the
//! result depend on the load order (a neighbour's step could read either one). The kept form
//! is stored at status `minecraft:features`: the block biomes are filled, the `noise_biomes`
//! stay beside them and the `retrogen` record stays in the root. A `minecraft:biomes` chunk
//! makes the official 26.4 server run its terrain step again on load, overwriting what was
//! built there; at `features` the official loading pyramid only drops the noise and finishes
//! the light and full steps, keeping the blocks and the build. The older `biomes` kept form
//! is still read for compatibility.

use plank_nbt::Compound;
use plank_world::{BitStorage, Chunk, ContainerKind};

/// What a stored chunk's 26.4 retrogen record asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stored {
    /// The biomes step still has to run: the record and the stored noise are there, the
    /// status is `minecraft:noise_biomes` (or the block biomes are not filled yet).
    Owed(Vec<Vec<u32>>),
    /// The step already ran and the chunk kept its noise for its neighbours: the block
    /// biomes are stored, the status is `minecraft:features` (or the older `minecraft:biomes`)
    /// and the record is still there. Nothing runs again; the chunk is usable as it is.
    Stepped(Vec<Vec<u32>>),
}

/// The noise biome container of every section, bottom first: the stored `noise_biomes`, or all
/// plains for a section without one (the official empty noise container).
pub(crate) fn stored_noise_biomes(chunk: &Chunk) -> Vec<Vec<u32>> {
    let plains = plains();
    let min = chunk.min_section_y();
    (0..i32::try_from(chunk.sections().len()).unwrap_or(0))
        .map(|index| {
            chunk
                .carried()
                .section(min + index)
                .and_then(|keys| keys.compound("noise_biomes"))
                .and_then(noise_container)
                .unwrap_or_else(|| vec![plains; 64])
        })
        .collect()
}

/// What the 26.4 retrogen record of `chunk` asks for, if it has one: the biomes step (with
/// the stored noise biomes) or nothing more (the step ran and the noise was kept for the
/// neighbours). A `retrogen` record under any other status was kept pending by the Anvil
/// codec and is not loaded.
pub(crate) fn stored(chunk: &Chunk) -> Option<Stored> {
    let root = chunk.carried().root();
    root.get("retrogen")?;
    let status = root.string("status");
    let noise = stored_noise_biomes(chunk);
    match status {
        Some("minecraft:noise_biomes") => Some(Stored::Owed(noise)),
        // The kept form: the step ran (block biomes filled) but the noise still answers the
        // neighbours. `features` is the form Plank writes; `biomes` is the older form.
        Some("minecraft:features" | "minecraft:biomes") => Some(if chunk.has_block_biomes() {
            Stored::Stepped(noise)
        } else {
            Stored::Owed(noise)
        }),
        _ => None,
    }
}

/// Marks the chunk as having run its biomes step while keeping its noise and record for the
/// neighbours.
pub(crate) fn step_done(chunk: &mut Chunk) {
    chunk
        .carried_mut()
        .insert_root("status", "minecraft:features");
    chunk.mark_unsaved();
}

/// Records that the creature pass of a chunk that was stored at `light` ran: a record still
/// naming `light` would ask for the pass again on the next load.
pub(crate) fn creature_pass_done(chunk: &mut Chunk) {
    let Some(mut record) = chunk.carried().root().compound("retrogen").cloned() else {
        return;
    };
    record.insert("target_status", "minecraft:full");
    chunk.carried_mut().insert_root("retrogen", record);
    chunk.mark_unsaved();
}

/// Drops what the finished step leaves: the record, the old status and the stored noise biomes.
pub(crate) fn finish(chunk: &mut Chunk) {
    let sections = chunk.min_section_y()
        ..chunk.min_section_y() + i32::try_from(chunk.sections().len()).unwrap_or(0);
    let carried = chunk.carried_mut();
    carried.remove_root("retrogen");
    carried.remove_root("status");
    for y in sections {
        if let Some(keys) = carried.section_mut(y) {
            keys.remove("noise_biomes");
        }
        carried.drop_empty_section(y);
    }
}

/// The id of `minecraft:plains`: the biome of an empty noise container.
fn plains() -> u32 {
    plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.id_of("minecraft:plains"))
        .unwrap_or(0)
}

/// One `noise_biomes` compound read as 64 biome ids (palette names and packed cells).
fn noise_container(container: &Compound) -> Option<Vec<u32>> {
    let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome")?;
    let entries = container.list("palette")?;
    let palette: Vec<u32> = entries
        .iter()
        .map(|entry| entry.as_str().and_then(|name| registry.id_of(name)))
        .collect::<Option<_>>()?;
    match palette.as_slice() {
        [] => None,
        [single] => Some(vec![*single; 64]),
        _ => {
            let words = container.long_array("data")?;
            let words: Vec<u64> = words.iter().map(|v| v.cast_unsigned()).collect();
            let storage =
                BitStorage::from_words(ContainerKind::Biomes.disk_bits(palette.len()), 64, words)
                    .ok()?;
            storage
                .iter()
                .map(|index| palette.get(index as usize).copied())
                .collect()
        }
    }
}

/// The container of a 26.4 section in memory, for tests of the parsing.
#[cfg(test)]
fn container(values: &[u32]) -> plank_world::PalettedContainer {
    let mut container = plank_world::PalettedContainer::filled(ContainerKind::Biomes, values[0]);
    for (index, &value) in values.iter().enumerate() {
        container.set(index, value);
    }
    container
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_noise_container_reads_its_palette_and_cells() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let values: Vec<u32> = (0..64)
            .map(|index| u32::try_from(index % 4).unwrap())
            .collect();
        let stored = container(&values);
        let disk = stored.to_disk();
        let mut compound = Compound::new().with("data", {
            let words: Vec<i64> = disk
                .data
                .unwrap()
                .into_iter()
                .map(u64::cast_signed)
                .collect();
            plank_nbt::Tag::LongArray(words)
        });
        let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome").unwrap();
        let palette: Vec<plank_nbt::Tag> = disk
            .palette
            .iter()
            .map(|&id| plank_nbt::Tag::from(registry.entry(id).unwrap()))
            .collect();
        compound.insert("palette", plank_nbt::Tag::List(palette));
        assert_eq!(noise_container(&compound), Some(values));
    }
}
