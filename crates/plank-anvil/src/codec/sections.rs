//! Sections, containers and palettes in chunk NBT (R13-R15 on load, R21-R23 on save).
//!
//! # The biome container since 26.4
//!
//! A section keeps its biome container under `biomes` in both versions, but the container
//! changed shape. 26.3 stores the 4×4×4 noise biomes: 64 entries, two bits per axis. Since
//! 26.4 the section's `biomes` is the block-resolution result: 4096 entries, four bits per
//! axis, with the same palette strategies as block states up to eight bits and the global
//! palette past that. The noise biomes live in a second key, `noise_biomes`, while a chunk is
//! being generated. A container is a palette of biome names plus an optional long array of
//! indices packed without an entry spanning two longs; a missing container is all plains.
//! The data version is 5141 (5136 in 26.4). The 26.4 data fixer moves an old `biomes` into `noise_biomes`,
//! sets the chunk back to the `noise_biomes` status and records a `retrogen` entry, so the
//! biomes step runs again with the chunk's neighbours: the codec reads and writes the
//! finished form and treats the old one as a pending upgrade, never as damage.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use plank_data::blocks::{self, Block};
use plank_data::registry::{Registry, synced_registry};
use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;
use plank_world::{BitStorage, Chunk, ChunkLight, ContainerKind, PalettedContainer, Section};
use tracing::error;

use super::CodecContext;
use super::light::{BLOCK_LIGHT, BLOCK_STATE, LightReader, SKY_LIGHT, SKY_STATE};
use super::parse_identifier;
use crate::error::EncodeError;

/// An error reading a section.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SectionError {
    /// The stored container is damaged; the chunk is corrupt.
    Corrupt(String),
    /// A 26.4 section whose biome container still has the 64-cell form of a pre-26.4 save.
    /// The official upgrade moves it to `noise_biomes` and reruns the biomes step, which
    /// reads the neighbouring chunks; that step is not run here. The chunk is valid and must
    /// never be written.
    NoiseBiomes,
}

impl From<String> for SectionError {
    fn from(reason: String) -> Self {
        Self::Corrupt(reason)
    }
}

/// The root key of the section list.
pub(super) const SECTIONS: &str = "sections";
/// A section's Y (Byte).
const Y: &str = "Y";
/// A section's block state container.
const BLOCK_STATES: &str = "block_states";
/// A section's biome container.
const BIOMES: &str = "biomes";
/// A container's palette list.
const PALETTE: &str = "palette";
/// A container's packed indices.
const DATA: &str = "data";

/// Section keys the codec owns (R18). Every other key of a section is carried under its `Y`.
const OWNED_SECTION_KEYS: [&str; 7] = [
    Y,
    BLOCK_STATES,
    BIOMES,
    BLOCK_LIGHT,
    SKY_LIGHT,
    BLOCK_STATE,
    SKY_STATE,
];

/// The biome registry, whose network ids are the biome container values.
fn biomes() -> Option<&'static Registry> {
    synced_registry("minecraft:worldgen/biome")
}

/// The id of `minecraft:plains`: the biome of missing containers and unknown names.
fn plains() -> u32 {
    biomes()
        .and_then(|registry| registry.id_of("minecraft:plains"))
        .unwrap_or(0)
}

/// The position of `y` in a range of `len` sections starting at section `low`.
fn index_in(y: i32, low: i32, len: usize) -> Option<usize> {
    usize::try_from(y.checked_sub(low)?)
        .ok()
        .filter(|&index| index < len)
}

/// What the section list of a FULL chunk holds.
pub(super) struct DecodedSections {
    /// One section per section of the dimension, bottom first; missing ones are air and plains.
    pub(super) sections: Vec<Section>,
    /// The stored light when the chunk is trusted (or why it cannot be), `None` otherwise.
    pub(super) light: Option<Result<ChunkLight, String>>,
    /// Section keys the codec does not own, by section `Y`.
    pub(super) carried: BTreeMap<i32, Compound>,
}

/// Reads the `sections` list of a FULL chunk (R13-R15, V `SerializableChunkData.java:155-191`).
///
/// `Y` is read leniently (default 0); elements that are not compounds are skipped. Containers
/// are read for sections inside the dimension, light (only when `trusted`) for one more
/// section below and above (a section beyond them that states light makes the light
/// untrusted, as in Paper), and a later duplicate of a section replaces its containers. An
/// unreadable container fails the whole chunk, as in vanilla (`ChunkReadException`).
pub(super) fn read(
    tag: Option<Tag>,
    pos: ChunkPos,
    ctx: &CodecContext<'_>,
    trusted: bool,
) -> Result<DecodedSections, SectionError> {
    let dimension = ctx.dimension;
    let count = dimension.section_count();
    let min = dimension.min_section_y();
    let plains = plains();
    let mut sections = vec![Section::filled(0, plains); count];
    let mut light = trusted.then(|| LightReader::new(count + 2, dimension.has_skylight));
    let mut carried: BTreeMap<i32, Compound> = BTreeMap::new();
    let items = match tag {
        Some(Tag::List(items)) => items,
        _ => Vec::new(),
    };
    for item in items {
        let Tag::Compound(mut section) = item else {
            continue;
        };
        let y = i32::from(section.byte(Y).unwrap_or(0));
        let mut raw_biomes = None;
        if let Some(index) = index_in(y, min, count) {
            let (containers, unresolved) = read_containers(&section, pos, y, plains, ctx)?;
            sections[index] = containers;
            if unresolved {
                raw_biomes = section.compound(BIOMES).cloned();
            }
        }
        if let Some(reader) = light.as_mut() {
            match index_in(y, min.saturating_sub(1), count + 2) {
                Some(index) => reader.read_section(index, y, &section),
                None => reader.read_out_of_range(y, &section),
            }
        }
        section.retain(|key, _| !OWNED_SECTION_KEYS.contains(&key));
        if let Some(raw) = raw_biomes {
            // Biome names Plank does not know (a datapack's): the container is carried as
            // read, so a save writes them back (ADR 0009, see `write_biomes`).
            section.insert(BIOMES, raw);
        } else if let Some(keys) = carried.get_mut(&y) {
            // A later duplicate replaced the containers: an earlier raw container is stale.
            keys.remove(BIOMES);
        }
        if section.is_empty() {
            continue;
        }
        match carried.entry(y) {
            Entry::Vacant(slot) => {
                slot.insert(section);
            }
            Entry::Occupied(mut slot) => {
                // A duplicate section: its carried keys join (and override) the earlier ones.
                let keys = slot.get_mut();
                section.retain(|key, value| {
                    keys.insert(key, std::mem::replace(value, Tag::Byte(0)));
                    false
                });
            }
        }
    }
    Ok(DecodedSections {
        sections,
        light: light.map(LightReader::finish),
        carried,
    })
}

/// The containers of one in-range section, and whether its biome palette had entries Plank
/// could not resolve. A missing (or non-compound) container is all air or all plains, as
/// vanilla's `PalettedContainerFactory` defaults.
fn read_containers(
    section: &Compound,
    pos: ChunkPos,
    y: i32,
    plains: u32,
    ctx: &CodecContext<'_>,
) -> Result<(Section, bool), SectionError> {
    let blocks = match section.compound(BLOCK_STATES) {
        Some(container) => read_container(container, ContainerKind::BlockStates, pos, y, ctx)?.0,
        None => PalettedContainer::filled(ContainerKind::BlockStates, 0),
    };
    // The section's biome container is the one its version stores: 64 cells in 26.3, one
    // per block in 26.4 (`Strategy.createForBiomes`). `ContainerKind::section_biomes` is the
    // one place that decides.
    let biome_kind = ContainerKind::section_biomes(plank_data::game_data::current());
    let (biomes, unresolved) = match section.compound(BIOMES) {
        Some(container) => read_container(container, biome_kind, pos, y, ctx)?,
        None => (PalettedContainer::filled(biome_kind, plains), false),
    };
    Ok((Section::from_containers(blocks, biomes), unresolved))
}

/// One container (R14, V `PalettedContainer.java:49-63`).
///
/// The palette must be a non-empty list. Entries that cannot be resolved become air (blocks)
/// or plains (biomes) and are logged together, as vanilla's partial results are
/// (`Recoverable errors when loading section ...`). `data` is read only as a `LongArray` (a
/// value of another type counts as absent, like vanilla's lenient optional field); its length
/// and indices are checked by `PalettedContainer::from_disk`. The flag says whether any
/// palette entry was unresolved.
fn read_container(
    container: &Compound,
    kind: ContainerKind,
    pos: ChunkPos,
    y: i32,
    ctx: &CodecContext<'_>,
) -> Result<(PalettedContainer, bool), SectionError> {
    let label = match kind {
        ContainerKind::BlockStates => BLOCK_STATES,
        // The disk form of a 26.4 section (4096 block biomes) is not supported yet: a block
        // biome container is read with the 64-entry rules and is refused when its data is
        // longer than 64 entries need.
        ContainerKind::Biomes | ContainerKind::BlockBiomes => BIOMES,
    };
    let entries = container
        .list(PALETTE)
        .ok_or_else(|| format!("section {y}: {label} has no palette list"))?;
    let mut problems = Vec::new();
    let plains = plains();
    let palette: Vec<u32> = entries
        .iter()
        .map(|entry| {
            let resolved = match kind {
                ContainerKind::BlockStates => block_entry(entry).map(u32::from),
                ContainerKind::Biomes | ContainerKind::BlockBiomes => biome_entry(entry),
            };
            resolved.unwrap_or_else(|problem| {
                problems.push(problem);
                match kind {
                    ContainerKind::BlockStates => 0,
                    ContainerKind::Biomes | ContainerKind::BlockBiomes => plains,
                }
            })
        })
        .collect();
    if !problems.is_empty() {
        error!(
            file = %ctx.source.display(),
            "Recoverable errors when loading section [{}, {y}, {}]: {}",
            pos.x,
            pos.z,
            problems.join("; ")
        );
    }
    let data: Option<Vec<u64>> = container
        .long_array(DATA)
        .map(|longs| longs.iter().map(|v| v.cast_unsigned()).collect());
    // A 26.4 section stores 4096 block biomes. A container with two or more entries and the
    // length of 64 entries is a section stored before 26.4: the official upgrade moves it to
    // `noise_biomes` and reruns the biomes step, which reads the neighbouring chunks. That
    // step is not run here, so the chunk is a pending upgrade, never damage. Every other
    // length is left to `from_disk`, which decides whether it is damaged.
    if kind == ContainerKind::BlockBiomes
        && palette.len() >= 2
        && let Some(longs) = &data
    {
        // An entry never crosses two longs: 64 entries need
        // ceil(64 / floor(64 / bits)) longs, the same count vanilla's storage uses.
        let bits = kind.disk_bits(palette.len());
        if longs.len() == BitStorage::word_count(bits, 64) {
            return Err(SectionError::NoiseBiomes);
        }
    }
    PalettedContainer::from_disk(kind, palette, data)
        .map(|decoded| (decoded, !problems.is_empty()))
        .map_err(|e| SectionError::Corrupt(format!("section {y}: {label}: {e}")))
}

/// A block palette entry (V `BlockState.java:10-12`, `StateHolder.java:152-159`): a String is
/// the block's default state; `{id, properties?}` starts from the default state and applies
/// every known property with an allowed String value, ignoring the rest, like vanilla's
/// lenient properties codec.
fn block_entry(entry: &Tag) -> Result<u16, String> {
    match entry {
        Tag::String(name) => block_named(name).map(|block| block.default_state),
        Tag::Compound(compound) => {
            let name = compound
                .string("id")
                .ok_or_else(|| "palette entry has no string id".to_owned())?;
            let block = block_named(name)?;
            Ok(match compound.compound("properties") {
                Some(properties) => {
                    let pairs = properties
                        .iter()
                        .filter_map(|(key, value)| value.as_str().map(|value| (key, value)));
                    block.state_with_lenient(pairs).state
                }
                None => block.default_state,
            })
        }
        other => Err(format!(
            "palette entry of type {:?} is not a block state",
            other.tag_type()
        )),
    }
}

/// The block named `name` (default namespace `minecraft`) in the running version: vanilla
/// 26.3 resolves a palette name in its own registry and fails the chunk on an unknown one,
/// so a block 26.4 added is an error for a 26.3 session.
fn block_named(name: &str) -> Result<&'static Block, String> {
    parse_identifier(name)
        .and_then(|id| blocks::block_in_version(&id))
        .ok_or_else(|| format!("unknown block '{name}'"))
}

/// A biome palette entry: a biome name, as its synchronized registry id when the running
/// version knows it.
fn biome_entry(entry: &Tag) -> Result<u32, String> {
    let Tag::String(name) = entry else {
        return Err(format!(
            "palette entry of type {:?} is not a biome",
            entry.tag_type()
        ));
    };
    parse_identifier(name)
        .and_then(|id| plank_data::registry::id_in_version("minecraft:worldgen/biome", &id))
        .ok_or_else(|| format!("unknown biome '{name}'"))
}

/// The `sections` list of a chunk (R21, V `SerializableChunkData.java:416-436` with Paper's
/// light keys).
///
/// Sections are visited from the light section below the world upwards (plus, last, any
/// section `Y` outside that range that still has carried keys, so they are not lost). Each
/// gets its containers when it is inside the world, then its light keys, then its carried
/// keys, then `Y` (Byte) last; a section with nothing but `Y` is not written.
pub(super) fn write(chunk: &Chunk, has_skylight: bool) -> Result<Tag, EncodeError> {
    let pos = chunk.pos();
    let min = chunk.min_section_y();
    let count = chunk.sections().len();
    let light = chunk.light();
    let carried = chunk.carried();
    let low = min.saturating_sub(1);
    let light_len = i32::try_from(light.len()).unwrap_or(i32::MAX);
    let high = low.saturating_add(light_len);
    let mut ys: Vec<i32> = (low..high).collect();
    ys.extend(
        carried
            .sections()
            .map(|(y, _)| y)
            .filter(|y| !(low..high).contains(y)),
    );
    ys.sort_unstable();

    let mut list = Vec::with_capacity(ys.len());
    for y in ys {
        let mut section = Compound::new();
        if let Some(index) = index_in(y, min, count) {
            let stored = &chunk.sections()[index];
            section.insert(BLOCK_STATES, write_container(stored.blocks(), pos, y)?);
            let raw = carried.section(y).and_then(|keys| keys.compound(BIOMES));
            let biomes = if let Some(kept) = raw.and_then(|raw| write_biomes(stored.biomes(), raw))
            {
                kept
            } else {
                // A 26.3 chunk saved as 26.4: the official form is one biome per block,
                // and the cells expand to the blocks they cover (the upscale of a
                // uniform field; the border needs neighbours).
                let mut container = stored.biomes().clone();
                if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                    container = container.to_block_biomes();
                }
                write_container(&container, pos, y)?
            };
            section.insert(BIOMES, biomes);
        }
        if let Some(index) = index_in(y, low, light.len()) {
            super::light::write_section(&mut section, light, index, has_skylight);
        }
        if let Some(keys) = carried.section(y) {
            for (key, value) in keys.iter() {
                if !OWNED_SECTION_KEYS.contains(&key) {
                    section.insert(key, value.clone());
                }
            }
        }
        if section.is_empty() {
            continue;
        }
        let y_byte = i8::try_from(y).map_err(|_| {
            EncodeError::Invalid(format!("chunk {pos}: section Y {y} does not fit in a byte"))
        })?;
        section.insert(Y, y_byte);
        list.push(Tag::Compound(section));
    }
    Ok(Tag::List(list))
}

/// The biome container of a section whose biome palette named biomes Plank does not know
/// (`raw`, carried as read), so a save never rewrites a datapack's biomes as plains (ADR 0009:
/// never drop what was read but not understood).
///
/// Every unknown entry was loaded as plains. When no cell changed since (each cell still
/// holds the id its raw entry resolved to, plains for the unknown ones), `raw` is written back
/// verbatim. Otherwise the container is rebuilt cell by cell: a cell whose raw entry is
/// unknown and that still holds plains keeps the raw entry, every other cell gets the name of
/// the biome it holds; the palette is in first-occurrence order and packed at vanilla's disk
/// width. (A cell set to plains on purpose is indistinguishable from an untouched unknown cell
/// and keeps the unknown name.)
///
/// `None` when `raw` cannot be read back (the caller then writes the container as usual).
fn write_biomes(current: &PalettedContainer, raw: &Compound) -> Option<Compound> {
    // The raw palette has the grid the section was read with; a chunk saved as another
    // version's grid is written from the container instead.
    let kind = current.kind();
    if kind != ContainerKind::section_biomes(plank_data::game_data::current()) {
        return None;
    }
    let entries = raw.list(PALETTE)?;
    let cells: Vec<&Tag> = match entries {
        [] => return None,
        [single] => vec![single; kind.size()],
        _ => {
            let words = raw.long_array(DATA)?;
            let words = words.iter().map(|v| v.cast_unsigned()).collect();
            let indices =
                BitStorage::from_words(kind.disk_bits(entries.len()), kind.size(), words).ok()?;
            indices
                .iter()
                .map(|index| entries.get(index as usize))
                .collect::<Option<_>>()?
        }
    };
    let plains = plains();
    let mut unchanged = true;
    let mut names: Vec<Tag> = Vec::with_capacity(kind.size());
    for (index, &entry) in cells.iter().enumerate() {
        let now = current.get(index);
        let known = biome_entry(entry).ok();
        unchanged &= now == known.unwrap_or(plains);
        names.push(if known.is_none() && now == plains {
            entry.clone()
        } else {
            biome_tag(now)?
        });
    }
    if unchanged {
        return Some(raw.clone());
    }
    let mut palette: Vec<Tag> = Vec::new();
    let mut indices = Vec::with_capacity(names.len());
    for name in names {
        let index = palette
            .iter()
            .position(|seen| *seen == name)
            .unwrap_or_else(|| {
                palette.push(name);
                palette.len() - 1
            });
        indices.push(u32::try_from(index).ok()?);
    }
    let bits = kind.disk_bits(palette.len());
    let mut out = Compound::new().with(PALETTE, Tag::List(palette));
    if bits > 0 {
        let mut packed = BitStorage::new(bits, kind.size());
        for (i, index) in indices.into_iter().enumerate() {
            packed.set(i, index);
        }
        let words = packed.into_words().into_iter().map(u64::cast_signed);
        out.insert(DATA, Tag::LongArray(words.collect()));
    }
    Some(out)
}

/// One container in its disk form (R22: `PalettedContainer::to_disk` alone decides the
/// palette order and packing), with names for ids (R23): block states as a bare String when
/// they are the block's default state, otherwise `{id, properties}` with every property as a
/// String; biomes as Strings. `data` is omitted for a single-entry palette.
fn write_container(
    container: &PalettedContainer,
    pos: ChunkPos,
    y: i32,
) -> Result<Compound, EncodeError> {
    let disk = container.to_disk();
    let palette = disk
        .palette
        .iter()
        .map(|&id| match container.kind() {
            ContainerKind::BlockStates => block_tag(id),
            ContainerKind::Biomes | ContainerKind::BlockBiomes => biome_tag(id),
        })
        .collect::<Option<Vec<Tag>>>()
        .ok_or_else(|| {
            EncodeError::Invalid(format!(
                "chunk {pos}: section {y} holds an id the static data does not know"
            ))
        })?;
    let mut out = Compound::new().with(PALETTE, Tag::List(palette));
    if let Some(data) = disk.data {
        out.insert(
            DATA,
            Tag::LongArray(data.into_iter().map(u64::cast_signed).collect()),
        );
    }
    Ok(out)
}

/// A block state id as a palette entry (R23); `None` for an id without a block.
fn block_tag(id: u32) -> Option<Tag> {
    let state = u16::try_from(id).ok()?;
    let block = blocks::block_of_state(state)?;
    if state == block.default_state {
        return Some(Tag::String(block.name.to_owned()));
    }
    let mut properties = Compound::new();
    for (name, value) in plank_data::blocks::property_values_in_version(state) {
        properties.insert(name, value);
    }
    Some(Tag::Compound(
        Compound::new()
            .with("id", block.name)
            .with("properties", properties),
    ))
}

/// A biome id as a palette entry; `None` for an id outside the registry.
fn biome_tag(id: u32) -> Option<Tag> {
    biomes()?.entry(id).map(|name| Tag::String(name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
        blocks::block(name).unwrap().state_with(properties).unwrap()
    }

    #[test]
    fn block_entries_follow_the_string_or_compound_form() {
        let stone = state("minecraft:stone", &[]);
        assert_eq!(
            block_entry(&Tag::String("minecraft:stone".into())),
            Ok(stone)
        );
        assert_eq!(block_entry(&Tag::String("stone".into())), Ok(stone));
        let compound = |c: Compound| Tag::Compound(c);
        assert_eq!(
            block_entry(&compound(Compound::new().with("id", "minecraft:stone"))),
            Ok(stone)
        );
        let props = Compound::new()
            .with("age", "25")
            .with("unknown", "x")
            .with("bogus", 3i32);
        let vines = compound(
            Compound::new()
                .with("id", "minecraft:weeping_vines")
                .with("properties", props),
        );
        assert_eq!(
            block_entry(&vines),
            Ok(state("minecraft:weeping_vines", &[("age", "25")]))
        );
        // An invalid value keeps the default.
        let bad_value = compound(
            Compound::new()
                .with("id", "minecraft:weeping_vines")
                .with("properties", Compound::new().with("age", "99")),
        );
        assert_eq!(
            block_entry(&bad_value),
            Ok(blocks::default_state("minecraft:weeping_vines").unwrap())
        );
        assert!(block_entry(&Tag::String("minecraft:nope".into())).is_err());
        assert!(block_entry(&Tag::String("Minecraft:Stone".into())).is_err());
        assert!(block_entry(&compound(Compound::new())).is_err());
        assert!(block_entry(&compound(Compound::new().with("id", 1i32))).is_err());
        assert!(block_entry(&Tag::Int(1)).is_err());
    }

    #[test]
    fn block_tags_are_strings_for_default_states_only() {
        let stone = u32::from(state("minecraft:stone", &[]));
        assert_eq!(
            block_tag(stone),
            Some(Tag::String("minecraft:stone".into()))
        );
        let chest = state(
            "minecraft:chest",
            &[("type", "left"), ("waterlogged", "true")],
        );
        let Some(Tag::Compound(entry)) = block_tag(u32::from(chest)) else {
            panic!("expected a compound entry");
        };
        assert_eq!(entry.string("id"), Some("minecraft:chest"));
        let properties = entry.compound("properties").unwrap();
        let keys: Vec<&str> = properties.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["facing", "type", "waterlogged"]);
        assert_eq!(properties.string("type"), Some("left"));
        assert_eq!(block_entry(&Tag::Compound(entry)), Ok(chest));
        assert_eq!(block_tag(u32::from(u16::MAX)), None);
        assert_eq!(block_tag(1 << 20), None);
    }

    /// A palette block follows the running version: vanilla 26.3 resolves the name in its
    /// own registry and fails the chunk on an unknown block, so 26.4's `brittle_ice` is an
    /// error for a 26.3 session and a normal entry for 26.4.
    #[test]
    fn palette_blocks_follow_the_running_version() {
        let entry = Tag::String("minecraft:brittle_ice".into());
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert!(block_entry(&entry).is_ok());
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert_eq!(
                block_entry(&entry).unwrap_err(),
                "unknown block 'minecraft:brittle_ice'"
            );
        });
    }

    /// A palette property 26.4 added reads leniently (ignored) in a 26.3 session and is
    /// never written there.
    #[test]
    fn palette_properties_follow_the_running_version() {
        let entry = Tag::Compound(
            Compound::new().with("id", "minecraft:jukebox").with(
                "properties",
                Tag::Compound(
                    Compound::new()
                        .with("has_record", Tag::String("true".into()))
                        .with("playlist_mode", Tag::String("true".into())),
                ),
            ),
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let state = block_entry(&entry).unwrap();
            assert_eq!(
                plank_data::blocks::property_of(state, "playlist_mode"),
                Some("true")
            );
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let state = block_entry(&entry).unwrap();
            // Ignored: the canonical default stays.
            assert_eq!(
                plank_data::blocks::property_of(state, "playlist_mode"),
                Some("false")
            );
            let Tag::Compound(written) = block_tag(u32::from(state)).unwrap() else {
                panic!("a compound entry");
            };
            let properties = written.compound("properties").unwrap();
            assert!(properties.get("playlist_mode").is_none());
            assert_eq!(properties.string("has_record"), Some("true"));
        });
    }

    #[test]
    fn biome_entries_use_registry_names() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let plains_id = plains();
        let registry = biomes().unwrap();
        assert_eq!(
            plains_id,
            registry.id_of("minecraft:plains").unwrap(),
            "plains in the canonical biome registry"
        );
        assert_eq!(
            biome_entry(&Tag::String("minecraft:plains".into())),
            Ok(plains_id)
        );
        assert_eq!(biome_entry(&Tag::String("plains".into())), Ok(plains_id));
        assert!(biome_entry(&Tag::String("minecraft:moon".into())).is_err());
        assert!(biome_entry(&Tag::Int(i32::try_from(plains_id).unwrap())).is_err());
        assert_eq!(
            biome_tag(plains_id),
            Some(Tag::String("minecraft:plains".into()))
        );
        assert_eq!(biome_tag(100_000), None);
    }

    #[test]
    fn index_ranges() {
        assert_eq!(index_in(-4, -4, 24), Some(0));
        assert_eq!(index_in(19, -4, 24), Some(23));
        assert_eq!(index_in(20, -4, 24), None);
        assert_eq!(index_in(-5, -4, 24), None);
        assert_eq!(index_in(i32::MIN, 1, 24), None);
    }
}
