//! The 26.4 retrogen a stored chunk carries: its 64-cell noise biomes, kept in the section's
//! `noise_biomes` compound, and the record that says the biomes step reruns. The Anvil codec
//! only lets a supported record through as a loaded chunk, so the app finishes it here.

use plank_nbt::Compound;
use plank_world::{BitStorage, Chunk, ContainerKind};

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

/// Whether `chunk` still owes the 26.4 biomes step, and its stored noise biomes if so: a
/// `retrogen` record under a stored `noise_biomes` status (the Anvil codec kept every other
/// record pending).
pub(crate) fn pending(chunk: &Chunk) -> Option<Vec<Vec<u32>>> {
    let root = chunk.carried().root();
    let pending =
        root.get("retrogen").is_some() && root.string("status") == Some("minecraft:noise_biomes");
    pending.then(|| stored_noise_biomes(chunk))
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
