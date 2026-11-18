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
