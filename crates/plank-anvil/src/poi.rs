//! Points of interest: `poi/r.<x>.<z>.mca` records (ADR 0010, M7 design D11).
//!
//! A record is `{DataVersion, Sections: {"<section y>": {Valid, Records: [{pos, type,
//! free_tickets}]}}}`. Plank keeps no POI of its own; it only makes sure an edited section is
//! rebuilt: [`invalidate`] marks every stored section holding a changed block `Valid:0b`,
//! keeps the records at positions that did not change and drops the ones that did. Vanilla
//! and Paper rebuild a `Valid:0b` section from its blocks the next time the chunk becomes
//! FULL; a section without an entry needs nothing (it is built from the palette on load).
//!
//! The storage worker reads the record, applies [`invalidate`] and writes it back only when
//! something changed; a record it cannot read or whose `DataVersion` it refuses is left alone.

use std::collections::BTreeMap;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos};

/// The folder of a level's POI regions, next to `region`.
pub const FOLDER: &str = "poi";

/// The root key of the section compound.
pub const SECTIONS: &str = "Sections";

/// The section key that says whether the section's records match its blocks.
pub const VALID: &str = "Valid";

/// The section key of the record list.
pub const RECORDS: &str = "Records";

/// Applies the changed blocks of chunk `pos` to a POI record; `true` when the record changed
/// and must be written back.
///
/// Positions outside the chunk are ignored. For each stored section (by its decimal `Y` key)
/// holding a changed position: `Valid` becomes `0b` and every record whose `pos` is a changed
/// position is removed. Records are matched leniently (any numeric collection of three
/// elements); records without a readable position are kept.
pub fn invalidate(root: &mut Compound, pos: ChunkPos, changed: &[BlockPos]) -> bool {
    let mut by_section: BTreeMap<i32, Vec<[i32; 3]>> = BTreeMap::new();
    for block in changed {
        if block.chunk() == pos {
            by_section
                .entry(block.y >> 4)
                .or_default()
                .push([block.x, block.y, block.z]);
        }
    }
    let Some(sections) = root.compound_mut(SECTIONS) else {
        return false;
    };
    let mut modified = false;
    for (y, positions) in by_section {
        let Some(section) = sections.compound_mut(&y.to_string()) else {
            continue;
        };
        if section.get(VALID) != Some(&Tag::Byte(0)) {
            section.insert(VALID, false);
            modified = true;
        }
        if let Some(Tag::List(records)) = section.get_mut(RECORDS) {
            let before = records.len();
            records.retain(|record| {
                record_pos(record).is_none_or(|stored| !positions.contains(&stored))
            });
            modified |= records.len() != before;
        }
    }
    modified
}

/// The `pos` of a POI record (`BlockPos.CODEC`: an int array, or any numeric collection, of
/// three elements).
#[allow(clippy::cast_possible_truncation)] // Java's `(int) long`
fn record_pos(record: &Tag) -> Option<[i32; 3]> {
    let values: Vec<i32> = match record.as_compound()?.get("pos")? {
        Tag::IntArray(values) => values.clone(),
        Tag::List(items) => items.iter().map(Tag::to_int).collect::<Option<_>>()?,
        Tag::LongArray(values) => values.iter().map(|&v| v as i32).collect(),
        Tag::ByteArray(values) => values.iter().map(|&v| i32::from(v)).collect(),
        _ => return None,
    };
    values.try_into().ok()
}

// --- authoritative sections (M11e PO) -------------------------------------------------------

/// The record key of a point's position (`BlockPos.CODEC`).
pub const POS: &str = "pos";

/// The record key of a point's type (`point_of_interest_type` registry id).
pub const TYPE: &str = "type";

/// The record key of a point's free tickets.
pub const FREE_TICKETS: &str = "free_tickets";

/// One stored point of interest: its position, its type name and its free tickets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPoiRecord {
    /// The block position.
    pub pos: BlockPos,
    /// The `minecraft:point_of_interest_type` registry id, e.g. `minecraft:home`.
    pub kind: String,
    /// The tickets still free (the type's capacity minus the taken ones).
    pub free_tickets: i32,
}

/// One stored POI section: its section Y, its `Valid` flag and its records.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredPoiSection {
    /// The section Y (the decimal key under `Sections`).
    pub y: i32,
    /// `Valid`: whether the records are known to match the section's blocks.
    pub valid: bool,
    /// `Records`, in stored order.
    pub records: Vec<StoredPoiRecord>,
}

/// Whether `name` is a point-of-interest type of this version's registry.
pub fn is_known_type(name: &str) -> bool {
    plank_data::registry::id_in_version("minecraft:point_of_interest_type", name).is_some()
}

/// The `Valid` flag of a stored section: the lenient boolean codec (`Valid` absent or of
/// another type is `false`).
fn valid_flag(section: &Compound) -> bool {
    matches!(section.get(VALID), Some(Tag::Byte(value)) if *value != 0)
}

/// A stored record as the game sees it, `None` when it has no readable position or type.
fn stored_record(record: &Tag) -> Option<StoredPoiRecord> {
    let [x, y, z] = record_pos(record)?;
    let compound = record.as_compound()?;
    let kind = compound.string(TYPE)?.to_owned();
    Some(StoredPoiRecord {
        pos: BlockPos::new(x, y, z),
        kind,
        free_tickets: compound.int(FREE_TICKETS).unwrap_or(0),
    })
}

/// The records of one stored section, in stored order.
///
/// Records without a readable position or type are skipped (they are kept on disk by
/// [`store_section`]).
fn stored_records(section: &Compound) -> Vec<StoredPoiRecord> {
    section
        .list(RECORDS)
        .unwrap_or(&[])
        .iter()
        .filter_map(stored_record)
        .collect()
}

/// One stored section, `None` when the record has no section at `y`.
pub fn section(root: &Compound, y: i32) -> Option<StoredPoiSection> {
    let section = root.compound(SECTIONS)?.compound(&y.to_string())?;
    Some(StoredPoiSection {
        y,
        valid: valid_flag(section),
        records: stored_records(section),
    })
}

/// Every stored section, sorted by section Y.
pub fn sections(root: &Compound) -> Vec<StoredPoiSection> {
    let Some(sections) = root.compound(SECTIONS) else {
        return Vec::new();
    };
    let mut ys: Vec<i32> = sections
        .iter()
        .filter_map(|(key, tag)| {
            key.parse::<i32>()
                .ok()
                .filter(|_| tag.as_compound().is_some())
        })
        .collect();
    ys.sort_unstable();
    ys.into_iter().filter_map(|y| section(root, y)).collect()
}

/// Merges `section` into the record: it becomes `Valid:1b` with exactly its records (each
/// written as `pos`, `type` and `free_tickets`), and `true` is returned when the record changed.
///
/// Lossless: the section keeps every key it had besides `Valid` and `Records`; a record at the
/// same position keeps its unknown keys; stored records of types this version does not know
/// (and records without a readable position or type) are kept as they are. Records of known
/// types at positions not listed are dropped (the caller owns those positions now). A section
/// absent from the record is created; other sections and root keys are untouched.
pub fn store_section(root: &mut Compound, section: &StoredPoiSection) -> bool {
    let key = section.y.to_string();
    let old = root
        .compound(SECTIONS)
        .and_then(|sections| sections.compound(&key))
        .cloned()
        .unwrap_or_default();
    let mut out = old;
    out.insert(VALID, section.valid);
    let old_records = match out.remove(RECORDS) {
        Some(Tag::List(records)) => records,
        _ => Vec::new(),
    };
    let mut known_by_pos: BTreeMap<[i32; 3], Tag> = BTreeMap::new();
    let mut kept: Vec<Tag> = Vec::new();
    for record in old_records {
        match stored_record(&record) {
            Some(stored) if is_known_type(&stored.kind) => {
                let key = [stored.pos.x, stored.pos.y, stored.pos.z];
                // A duplicate position keeps the last stored record, like the records map.
                known_by_pos.insert(key, record);
            }
            // Unknown type or unreadable: kept verbatim.
            _ => kept.push(record),
        }
    }
    let mut records = Vec::with_capacity(section.records.len() + kept.len());
    for record in &section.records {
        let key = [record.pos.x, record.pos.y, record.pos.z];
        let mut compound = match known_by_pos.remove(&key) {
            Some(Tag::Compound(mut compound)) => {
                compound.insert(POS, Tag::IntArray(key.to_vec()));
                compound
            }
            _ => Compound::new().with(POS, Tag::IntArray(key.to_vec())),
        };
        compound.insert(TYPE, record.kind.clone());
        compound.insert(FREE_TICKETS, record.free_tickets);
        records.push(Tag::Compound(compound));
    }
    records.extend(kept);
    out.insert(RECORDS, Tag::List(records));
    let sections = root.compound_entry(SECTIONS);
    let changed = sections.get(&key) != Some(&Tag::Compound(out.clone()));
    sections.insert(key, Tag::Compound(out));
    changed
}

/// [`store_section`] for several sections; `true` when any changed.
pub fn store_sections(root: &mut Compound, list: &[StoredPoiSection]) -> bool {
    let mut changed = false;
    for section in list {
        changed |= store_section(root, section);
    }
    changed
}

/// Whether a palette may hold a point of interest: any state accepted by `has`.
pub fn palette_may_have_poi(palette: &plank_world::Palette, has: impl Fn(u16) -> bool) -> bool {
    let has = |id: u32| u16::try_from(id).is_ok_and(&has);
    match palette {
        plank_world::Palette::Single(id) => has(*id),
        plank_world::Palette::Indirect(ids) => ids.iter().any(|id| has(*id)),
        plank_world::Palette::Global => true,
    }
}

/// Rebuilds every invalid stored section of `root` from `chunk`'s blocks, like vanilla's
/// `PoiSection.refresh` at FULL: each point-of-interest block becomes a record, keeping the
/// stored record (type and tickets) at a surviving position, and the section becomes
/// `Valid:1b`. `type_of` maps a block state to its POI type name and ticket capacity.
///
/// Only sections of the chunk's height are rebuilt; other stored sections are untouched.
/// `true` when the record changed.
pub fn rebuild_invalid(
    root: &mut Compound,
    chunk: &plank_world::Chunk,
    type_of: impl Fn(u16) -> Option<(&'static str, i32)>,
) -> bool {
    let Some(sections) = root.compound(SECTIONS) else {
        return false;
    };
    let mut ys: Vec<i32> = sections
        .iter()
        .filter_map(|(key, tag)| {
            key.parse::<i32>()
                .ok()
                .filter(|_| tag.as_compound().is_some())
        })
        .collect();
    ys.sort_unstable();
    let min_section = chunk.min_section_y();
    let mut changed = false;
    for y in ys {
        let Some(section_tag) = root
            .compound(SECTIONS)
            .and_then(|s| s.compound(&y.to_string()))
        else {
            continue;
        };
        if valid_flag(section_tag) {
            continue;
        }
        let index = y.wrapping_sub(min_section);
        let Ok(index) = usize::try_from(index) else {
            continue;
        };
        let Some(blocks) = chunk.sections().get(index) else {
            continue;
        };
        let maybe =
            palette_may_have_poi(blocks.blocks().palette(), |state| type_of(state).is_some());
        let mut old_by_pos: BTreeMap<[i32; 3], StoredPoiRecord> = BTreeMap::new();
        for record in stored_records(section_tag) {
            old_by_pos.insert([record.pos.x, record.pos.y, record.pos.z], record);
        }
        let mut records = Vec::new();
        if maybe {
            let chunk_pos = chunk.pos();
            // `SectionPos.blocksInside`: X fastest, then Y, then Z.
            for z in 0..16usize {
                for local_y in 0..16usize {
                    for x in 0..16usize {
                        let Some((kind, max_tickets)) = type_of(blocks.block(x, local_y, z)) else {
                            continue;
                        };
                        let pos = BlockPos::new(
                            (chunk_pos.x << 4) + i32::try_from(x).unwrap_or(0),
                            (y << 4) + i32::try_from(local_y).unwrap_or(0),
                            (chunk_pos.z << 4) + i32::try_from(z).unwrap_or(0),
                        );
                        // A surviving position keeps its stored record wholesale (type and
                        // tickets), exactly like vanilla's `refresh` reusing the old record.
                        let record =
                            old_by_pos
                                .remove(&[pos.x, pos.y, pos.z])
                                .unwrap_or(StoredPoiRecord {
                                    pos,
                                    kind: kind.to_owned(),
                                    free_tickets: max_tickets,
                                });
                        records.push(record);
                    }
                }
            }
        }
        changed |= store_section(
            root,
            &StoredPoiSection {
                y,
                valid: true,
                records,
            },
        );
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(x: i32, y: i32, z: i32, kind: &str) -> Tag {
        Tag::Compound(
            Compound::new()
                .with("pos", Tag::IntArray(vec![x, y, z]))
                .with("type", kind)
                .with("free_tickets", 1i32),
        )
    }

    fn poi() -> Compound {
        let section = |valid: bool, records: Vec<Tag>| {
            Compound::new()
                .with(VALID, valid)
                .with(RECORDS, Tag::List(records))
        };
        Compound::new().with("DataVersion", 5023i32).with(
            SECTIONS,
            Compound::new()
                .with(
                    "4",
                    section(
                        true,
                        vec![
                            record(1, 70, 2, "minecraft:home"),
                            record(3, 71, 4, "minecraft:meeting"),
                        ],
                    ),
                )
                .with(
                    "-1",
                    section(true, vec![record(5, -10, 6, "minecraft:home")]),
                ),
        )
    }

    #[test]
    fn changed_sections_become_invalid_and_lose_changed_records() {
        let mut root = poi();
        let changed = [
            BlockPos::new(1, 70, 2),
            BlockPos::new(9, 72, 9),
            // Another chunk and a section without an entry: ignored.
            BlockPos::new(17, 70, 2),
            BlockPos::new(0, 100, 0),
        ];
        assert!(invalidate(&mut root, ChunkPos::new(0, 0), &changed));
        let sections = root.compound(SECTIONS).unwrap();
        let four = sections.compound("4").unwrap();
        assert_eq!(four.get(VALID), Some(&Tag::Byte(0)));
        assert_eq!(
            four.list(RECORDS).unwrap(),
            [record(3, 71, 4, "minecraft:meeting")]
        );
        assert_eq!(
            sections.compound("-1"),
            poi().compound(SECTIONS).unwrap().compound("-1")
        );
        assert!(sections.compound("6").is_none(), "nothing is created");

        // Applying the same changes again changes nothing.
        assert!(!invalidate(&mut root, ChunkPos::new(0, 0), &changed));
    }

    #[test]
    fn negative_sections_and_records_without_positions() {
        let mut root = poi();
        root.compound_mut(SECTIONS)
            .unwrap()
            .compound_mut("-1")
            .unwrap()
            .insert(
                RECORDS,
                Tag::List(vec![
                    record(5, -10, 6, "minecraft:home"),
                    Tag::Compound(Compound::new().with("type", "minecraft:home")),
                ]),
            );
        assert!(invalidate(
            &mut root,
            ChunkPos::new(0, 0),
            &[BlockPos::new(5, -10, 6)]
        ));
        let section = root.compound(SECTIONS).unwrap().compound("-1").unwrap();
        assert_eq!(section.get(VALID), Some(&Tag::Byte(0)));
        assert_eq!(section.list(RECORDS).unwrap().len(), 1);
    }

    #[test]
    fn poi_types_follow_the_running_version() {
        use plank_data::GameVersion;
        use plank_data::game_data::with_version;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            with_version(version, || {
                assert!(is_known_type("minecraft:home"));
                assert!(!is_known_type("future:poi"));
            });
        }
    }

    #[test]
    fn records_without_sections_are_left_alone() {
        let mut root = Compound::new().with("DataVersion", 5023i32);
        assert!(!invalidate(
            &mut root,
            ChunkPos::new(0, 0),
            &[BlockPos::new(1, 1, 1)]
        ));
        assert_eq!(root, Compound::new().with("DataVersion", 5023i32));
    }
}
