//! The chunk's `structures` compound: starts (`id`, `ChunkX`, `ChunkZ`, `references`,
//! `Children`), the invalid start and the `References` long arrays.
//!
//! * [`piece_tag`] writes one piece: the header (`id`, `BB`, `O`, `GD`) and then the type's
//!   own fields through [`Piece::save`].
//! * [`start_tag`] writes one start: in 26.3 `{id: "INVALID"}` for an invalid one, in 26.4
//!   the id-less form (the map key names the structure).
//! * [`structures_tag`] assembles `{starts, References}`, and [`read_structures`] reads one
//!   back into its parts.
//! * [`canonical_snbt`] and [`fnv1a_64`] give tests a stable text form and hash of any tag.

use std::collections::BTreeMap;
use std::fmt::Write;

use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;

use super::types::{Piece, StructureStart};

/// The `id` of a start that records a chunk tried without a result.
pub const INVALID_START: &str = "INVALID";

/// `ChunkPos.pack`: x in the low 32 bits, z in the high 32 bits.
pub fn pack_chunk(pos: ChunkPos) -> i64 {
    i64::from(pos.x.cast_unsigned()) | (i64::from(pos.z.cast_unsigned()) << 32)
}

/// The inverse of [`pack_chunk`].
#[allow(clippy::cast_possible_truncation)] // each half is exactly 32 bits
pub fn unpack_chunk(packed: i64) -> ChunkPos {
    let bits = packed.cast_unsigned();
    ChunkPos::new(
        (bits as u32).cast_signed(),
        ((bits >> 32) as u32).cast_signed(),
    )
}

/// One piece as vanilla writes it: `id`, `BB` (six ints), `O`, `GD`, then the type's fields.
pub fn piece_tag(piece: &dyn Piece) -> Compound {
    let header = piece.header();
    let mut tag = Compound::new();
    tag.insert("id", header.kind);
    tag.insert("BB", Tag::IntArray(header.bbox.to_array().to_vec()));
    tag.insert("O", header.orientation_data());
    tag.insert("GD", header.gen_depth);
    piece.save(&mut tag);
    tag
}

/// One start: in 26.3 `{id: "INVALID"}` for an invalid start, otherwise the structure id, the
/// start chunk, the reference count and the pieces (`Children`). 26.4 has no id in the start
/// (the `starts` map key names the structure): the same fields without `id`, and an empty
/// `Children` list for a start without pieces, which its reader drops.
pub fn start_tag(start: &StructureStart) -> Compound {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
        let Some(structure) = start.structure.as_ref().filter(|_| start.is_valid()) else {
            return Compound::new().with("id", INVALID_START);
        };
        let mut tag = start_body(start);
        tag.insert("id", structure.id.as_str());
        return tag;
    }
    start_body(start)
}

/// The start fields both versions write: chunk, reference count and pieces.
fn start_body(start: &StructureStart) -> Compound {
    let children = start
        .pieces
        .iter()
        .map(|piece| Tag::Compound(piece_tag(piece.as_ref())))
        .collect();
    Compound::new()
        .with("ChunkX", start.chunk.x)
        .with("ChunkZ", start.chunk.z)
        .with("references", start.references)
        .with("Children", Tag::List(children))
}

/// The chunk's `structures` compound. `starts` are keyed by structure id; `references` hold
/// the start chunks per structure id, written as packed positions (an empty list is not
/// written, like vanilla).
pub fn structures_tag<'a>(
    starts: impl IntoIterator<Item = (&'a str, &'a StructureStart)>,
    references: impl IntoIterator<Item = (&'a str, &'a [ChunkPos])>,
) -> Compound {
    let mut start_tags = Compound::new();
    for (id, start) in starts {
        start_tags.insert(id, start_tag(start));
    }
    let mut reference_tags = Compound::new();
    for (id, chunks) in references {
        // Vanilla writes no entry for an empty reference set.
        if chunks.is_empty() {
            continue;
        }
        let packed = chunks.iter().map(|&pos| pack_chunk(pos)).collect();
        reference_tags.insert(id, Tag::LongArray(packed));
    }
    Compound::new()
        .with("starts", start_tags)
        .with("References", reference_tags)
}

/// A start as read back from the chunk: the header and the raw piece compounds. Pieces are
/// rebuilt by the piece types that own them.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredStart {
    /// The structure id: the tag's own `id` in 26.3 (`None` for an invalid start), the
    /// `starts` map key in 26.4.
    pub id: Option<String>,
    /// The start chunk (`ChunkX`, `ChunkZ`); zero for an invalid start.
    pub chunk: ChunkPos,
    /// `references`.
    pub references: i32,
    /// The `Children` compounds, in order.
    pub children: Vec<Compound>,
}

/// What [`read_structures`] finds in a `structures` compound.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredStructures {
    /// The starts by structure id.
    pub starts: BTreeMap<String, StoredStart>,
    /// The referenced start chunks by structure id.
    pub references: BTreeMap<String, Vec<ChunkPos>>,
}

/// Reads a `structures` compound. Entries of the wrong shape are skipped.
///
/// In 26.3 the start's own `id` names its structure and an `INVALID` start is kept as a tried
/// chunk. In 26.4 the `starts` map key names it (the tag may still carry a 26.3 `id` after an
/// upgrade, ignored like `StructureStart.load` does) and a start whose pieces are all gone is
/// dropped, as its loader returns nothing for an empty piece list.
pub fn read_structures(structures: &Compound) -> StoredStructures {
    let mut stored = StoredStructures::default();
    let version_26_4 = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    if let Some(starts) = structures.compound("starts") {
        for (key, tag) in starts.iter() {
            let Tag::Compound(tag) = tag else { continue };
            let children: Vec<Compound> = tag
                .list("Children")
                .unwrap_or_default()
                .iter()
                .filter_map(|child| match child {
                    Tag::Compound(compound) => Some(compound.clone()),
                    _ => None,
                })
                .collect();
            let chunk = ChunkPos::new(
                tag.int("ChunkX").unwrap_or(0),
                tag.int("ChunkZ").unwrap_or(0),
            );
            let references = tag.int("references").unwrap_or(0);
            if version_26_4 {
                if children.is_empty() {
                    continue;
                }
                stored.starts.insert(
                    key.to_owned(),
                    StoredStart {
                        id: Some(key.to_owned()),
                        chunk,
                        references,
                        children,
                    },
                );
                continue;
            }
            let Some(id) = tag.string("id") else { continue };
            let start = if id == INVALID_START {
                StoredStart {
                    id: None,
                    chunk: ChunkPos::new(0, 0),
                    references: 0,
                    children: Vec::new(),
                }
            } else {
                StoredStart {
                    id: Some(id.to_owned()),
                    chunk,
                    references,
                    children,
                }
            };
            stored.starts.insert(key.to_owned(), start);
        }
    }
    if let Some(references) = structures.compound("References") {
        for (key, _) in references.iter() {
            if let Some(longs) = references.long_array(key) {
                stored.references.insert(
                    key.to_owned(),
                    longs.iter().map(|&l| unpack_chunk(l)).collect(),
                );
            }
        }
    }
    stored
}

/// A tag as text in the structure oracle's canonical form: every compound's keys sorted and
/// bare, numbers suffixed by type (floats and doubles as their raw bits in hex), arrays typed
/// (`[I;1,2]`) and strings quoted. The same tag always gives the same text, whatever its key order.
pub fn canonical_snbt(tag: &Tag) -> String {
    let mut out = String::new();
    write_tag(&mut out, tag);
    out
}

fn write_tag(out: &mut String, tag: &Tag) {
    // Writing to a `String` cannot fail.
    match tag {
        Tag::Byte(v) => drop(write!(out, "{v}b")),
        Tag::Short(v) => drop(write!(out, "{v}s")),
        Tag::Int(v) => drop(write!(out, "{v}")),
        Tag::Long(v) => drop(write!(out, "{v}L")),
        Tag::Float(v) => drop(write!(out, "{:08x}f", v.to_bits())),
        Tag::Double(v) => drop(write!(out, "{:016x}d", v.to_bits())),
        Tag::ByteArray(values) => write_array(out, "B", values),
        Tag::IntArray(values) => write_array(out, "I", values),
        Tag::LongArray(values) => write_array(out, "L", values),
        Tag::String(text) => write_string(out, text),
        Tag::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_tag(out, item);
            }
            out.push(']');
        }
        Tag::Compound(compound) => write_compound(out, compound),
    }
}

fn write_compound(out: &mut String, compound: &Compound) {
    let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    out.push('{');
    for (i, (key, value)) in entries.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(key);
        out.push(':');
        write_tag(out, value);
    }
    out.push('}');
}

fn write_array<T: std::fmt::Display>(out: &mut String, kind: &str, values: &[T]) {
    let _ = write!(out, "[{kind};");
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{value}");
    }
    out.push(']');
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

/// 64-bit FNV-1a of `bytes`.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The FNV-1a hash of a tag's [`canonical_snbt`].
pub fn canonical_hash(tag: &Tag) -> u64 {
    fnv1a_64(canonical_snbt(tag).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_matches_the_reference_vectors() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn canonical_snbt_sorts_keys_and_types_numbers() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let a = Compound::new()
            .with("b", 1i32)
            .with("a", Tag::LongArray(vec![1, -2]))
            .with("c", Tag::List(vec![Tag::Byte(1), Tag::Byte(2)]))
            .with("d", "q\"x");
        let b = Compound::new()
            .with("d", "q\"x")
            .with("c", Tag::List(vec![Tag::Byte(1), Tag::Byte(2)]))
            .with("a", Tag::LongArray(vec![1, -2]))
            .with("b", 1i32);
        let text = canonical_snbt(&Tag::Compound(a.clone()));
        assert_eq!(text, r#"{a:[L;1,-2],b:1,c:[1b,2b],d:"q\"x"}"#);
        assert_eq!(
            canonical_snbt(&Tag::Compound(
                Compound::new().with("f", 1.0f32).with("g", 0.5f64)
            )),
            "{f:3f800000f,g:3fe0000000000000d}"
        );
        assert_eq!(text, canonical_snbt(&Tag::Compound(b.clone())));
        assert_eq!(
            canonical_hash(&Tag::Compound(a)),
            canonical_hash(&Tag::Compound(b))
        );
    }

    #[test]
    fn chunk_positions_pack_like_vanilla() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let pos = ChunkPos::new(-3, 7);
        assert_eq!(pack_chunk(pos), 0x0000_0007_ffff_fffd);
        assert_eq!(unpack_chunk(pack_chunk(pos)), pos);
    }

    #[test]
    fn invalid_start_and_references_round_trip() {
        plank_mojang::testing::install_templates().expect("official server jar");
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let invalid = StructureStart::invalid(ChunkPos::new(1, 2));
            let chunks = [ChunkPos::new(-1, 5), ChunkPos::new(4, -4)];
            let tag = structures_tag(
                [("minecraft:village_plains", &invalid)],
                [("minecraft:mineshaft", chunks.as_slice())],
            );
            assert_eq!(
                tag.compound("starts")
                    .and_then(|s| s.compound("minecraft:village_plains"))
                    .and_then(|s| s.string("id")),
                Some("INVALID")
            );
            let stored = read_structures(&tag);
            assert_eq!(stored.starts["minecraft:village_plains"].id, None);
            assert_eq!(stored.references["minecraft:mineshaft"], chunks);
        });
    }

    /// A start with one piece of structure `minecraft:test`.
    fn test_start() -> StructureStart {
        let structure = std::sync::Arc::new(crate::structure::Structure {
            id: "minecraft:test".to_owned(),
            index: 0,
            kind: crate::structure::StructureType::DesertPyramid,
            biomes: crate::structure::types::BiomeSet::new(Vec::new()),
            step: crate::structure::GenerationStep::SurfaceStructures,
            terrain_adaptation: crate::structure::TerrainAdaptation::None,
            config: serde_json::Value::Null,
            generator: None,
        });
        let piece = Dummy(crate::structure::PieceHeader::new(
            "minecraft:test",
            7,
            crate::structure::BoundingBox::new(0, 1, 2, 3, 4, 5),
        ));
        StructureStart::new(structure, ChunkPos::new(1, 2), 0, vec![Box::new(piece)])
    }

    #[test]
    fn a_26_4_start_saves_without_its_structure_id() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let start = test_start();
        for (version, has_id) in [
            (plank_data::GameVersion::V26_3, true),
            (plank_data::GameVersion::V26_4, false),
        ] {
            plank_data::game_data::with_version(version, || {
                let tag = start_tag(&start);
                assert_eq!(
                    tag.string("id").is_some(),
                    has_id,
                    "{version}: the start's own id field"
                );
                assert_eq!(tag.int("ChunkX"), Some(1));
                assert_eq!(tag.int("ChunkZ"), Some(2));
            });
        }
    }

    /// 26.4 saves a start without its id; reading it back takes the id from the `starts` map
    /// key, so a saved and reloaded chunk keeps the start. A start without pieces is written
    /// id-less too and dropped on load.
    #[test]
    fn a_26_4_start_keeps_its_id_through_save_and_load() {
        plank_mojang::testing::install_templates().expect("official server jar");
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let start = test_start();
            let tag = structures_tag([("minecraft:swamp_hut", &start)], []);
            let saved = tag
                .compound("starts")
                .and_then(|starts| starts.compound("minecraft:swamp_hut"))
                .expect("the saved start");
            assert_eq!(saved.string("id"), None);
            assert_eq!(saved.int("ChunkX"), Some(1));
            let stored = read_structures(&tag);
            let reloaded = &stored.starts["minecraft:swamp_hut"];
            assert_eq!(reloaded.id.as_deref(), Some("minecraft:swamp_hut"));
            assert_eq!(reloaded.chunk, ChunkPos::new(1, 2));
            assert_eq!(reloaded.children.len(), 1);

            let empty = StructureStart::invalid(ChunkPos::new(3, 4));
            let tag = structures_tag([("minecraft:monument", &empty)], []);
            let saved = tag
                .compound("starts")
                .and_then(|starts| starts.compound("minecraft:monument"))
                .expect("the empty start");
            assert_eq!(saved.string("id"), None);
            assert_eq!(saved.int("ChunkX"), Some(3));
            assert_eq!(saved.int("ChunkZ"), Some(4));
            assert_eq!(saved.list("Children"), Some([].as_slice()));
            assert!(read_structures(&tag).starts.is_empty());
        });
    }

    #[test]
    fn an_empty_reference_list_is_not_written() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let tag = structures_tag([], [("minecraft:monument", [].as_slice())]);
        assert_eq!(tag.compound("References"), Some(&Compound::new()));
    }

    #[derive(Debug)]
    struct Dummy(crate::structure::PieceHeader);

    impl Piece for Dummy {
        fn header(&self) -> &crate::structure::PieceHeader {
            &self.0
        }
        fn header_mut(&mut self) -> &mut crate::structure::PieceHeader {
            &mut self.0
        }
        fn post_process(&mut self, _: &mut crate::structure::PostProcessContext<'_, '_>) {}
        fn save(&self, tag: &mut Compound) {
            tag.insert("Extra", 5i32);
        }
    }

    #[test]
    fn piece_tag_writes_the_header_then_the_type_fields() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let bbox = crate::structure::BoundingBox::new(0, 1, 2, 3, 4, 5);
        let piece = Dummy(crate::structure::PieceHeader::new(
            "minecraft:test",
            7,
            bbox,
        ));
        let tag = piece_tag(&piece);
        assert_eq!(
            canonical_snbt(&Tag::Compound(tag)),
            r#"{BB:[I;0,1,2,3,4,5],Extra:5,GD:7,O:-1,id:"minecraft:test"}"#
        );
    }
}
