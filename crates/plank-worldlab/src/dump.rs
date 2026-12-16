//! The normalized dump: `worldlab plank-gen` output, readable by `compare-disk`.
//!
//! A directory with:
//!
//! * [`MANIFEST`] (`worldlab-normalized.json`): [`DumpManifest`];
//! * [`CHUNKS`] (`chunks.jsonl.gz`): gzip of one JSON [`crate::model::NormalizedChunk`] per
//!   line, sorted by position.
//!
//! The chunk file is written first and the manifest last, so an interrupted write is not
//! mistaken for a dump. Light arrays are base64 strings (see [`crate::model::LightState`]).
//!
//! **Owner: WP-B.**

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use crate::model::{
    COLUMNS, LIGHT_BYTES, LightState, NormalizedChunk, NormalizedWorld, SECTION_BIOMES,
    SECTION_BLOCKS, SkippedChunk, SourceInfo, SourceKind,
};
use crate::settings::WorldSpec;

/// Manifest file name.
pub const MANIFEST: &str = "worldlab-normalized.json";
/// Chunk file name.
pub const CHUNKS: &str = "chunks.jsonl.gz";
/// Current format version.
pub const FORMAT: u32 = 1;

/// Everything but the chunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpManifest {
    /// [`FORMAT`].
    pub format: u32,
    /// Source of the chunks.
    pub source: SourceInfo,
    /// Dimension identifier.
    pub dimension: String,
    /// Section Y of the lowest section.
    pub min_section_y: i32,
    /// Sections per chunk.
    pub section_count: usize,
    /// The square that was generated, if known.
    pub spec: Option<WorldSpec>,
    /// Number of lines in [`CHUNKS`].
    pub chunk_count: usize,
    /// Chunks that could not be normalized.
    pub skipped: Vec<SkippedChunk>,
}

/// Whether `dir` holds a dump.
pub fn is_dump(dir: &Path) -> bool {
    dir.join(MANIFEST).is_file()
}

/// Writes `world` to `dir` (created if needed).
pub fn write(world: &NormalizedWorld, spec: Option<&WorldSpec>, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Re-writing a dump: drop the old manifest first so a failure leaves no stale dump.
    let manifest_path = dir.join(MANIFEST);
    if manifest_path.exists() {
        std::fs::remove_file(&manifest_path)
            .with_context(|| format!("removing {}", manifest_path.display()))?;
    }
    let chunks_path = dir.join(CHUNKS);
    let file = File::create(&chunks_path)
        .with_context(|| format!("creating {}", chunks_path.display()))?;
    let mut encoder = GzEncoder::new(BufWriter::new(file), Compression::default());
    // `BTreeMap` iteration is sorted by position.
    for chunk in world.chunks.values() {
        serde_json::to_writer(&mut encoder, chunk)
            .with_context(|| format!("serializing chunk {}", chunk.pos))?;
        encoder.write_all(b"\n")?;
    }
    encoder
        .finish()
        .and_then(|mut w| w.flush())
        .with_context(|| format!("writing {}", chunks_path.display()))?;
    let manifest = DumpManifest {
        format: FORMAT,
        source: world.source.clone(),
        dimension: world.dimension.clone(),
        min_section_y: world.min_section_y,
        section_count: world.section_count,
        spec: spec.cloned(),
        chunk_count: world.chunks.len(),
        skipped: world.skipped.clone(),
    };
    let json = serde_json::to_string_pretty(&manifest)?;
    std::fs::write(&manifest_path, json + "\n")
        .with_context(|| format!("writing {}", manifest_path.display()))?;
    Ok(())
}

/// Reads only the manifest of a dump (checks the format version).
pub fn read_manifest(dir: &Path) -> Result<DumpManifest> {
    let manifest_path = dir.join(MANIFEST);
    let text = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("reading {}", manifest_path.display()))?;
    let manifest: DumpManifest = serde_json::from_str(&text)
        .with_context(|| format!("parsing {}", manifest_path.display()))?;
    ensure!(
        manifest.format == FORMAT,
        "{}: dump format {} (this worldlab reads format {FORMAT})",
        manifest_path.display(),
        manifest.format
    );
    Ok(manifest)
}

/// Reads a dump.
pub fn read(dir: &Path) -> Result<(NormalizedWorld, Option<WorldSpec>)> {
    let manifest = read_manifest(dir)?;
    let chunks_path = dir.join(CHUNKS);
    let file =
        File::open(&chunks_path).with_context(|| format!("opening {}", chunks_path.display()))?;
    let mut source = manifest.source;
    // The original kind (e.g. in-process) stays in the details.
    source
        .details
        .insert("generated_as".to_owned(), source.kind.name().to_owned());
    source
        .details
        .insert("dump".to_owned(), dir.display().to_string());
    source.kind = SourceKind::PlankDump;
    let mut world = NormalizedWorld::new(
        source,
        manifest.dimension,
        manifest.min_section_y,
        manifest.section_count,
    );
    world.skipped = manifest.skipped;
    for (number, line) in BufReader::new(GzDecoder::new(file)).lines().enumerate() {
        let line =
            line.with_context(|| format!("{}: line {}", chunks_path.display(), number + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let chunk: NormalizedChunk = serde_json::from_str(&line)
            .with_context(|| format!("{}: line {}", chunks_path.display(), number + 1))?;
        check_chunk(&chunk, manifest.min_section_y, manifest.section_count).map_err(|e| {
            anyhow!(
                "{}: line {}: chunk {}: {e}",
                chunks_path.display(),
                number + 1,
                chunk.pos
            )
        })?;
        world.chunks.insert(chunk.pos, chunk);
    }
    ensure!(
        world.chunks.len() == manifest.chunk_count,
        "{}: {} chunks, the manifest says {}",
        chunks_path.display(),
        world.chunks.len(),
        manifest.chunk_count
    );
    Ok((world, manifest.spec))
}

/// Checks the shape of a chunk read from a dump, so a malformed dump fails loudly instead of
/// comparing as equal (a short `indices` list, for example, would read as palette slot 0).
fn check_chunk(
    chunk: &NormalizedChunk,
    min_section_y: i32,
    section_count: usize,
) -> std::result::Result<(), String> {
    if chunk.min_section_y != min_section_y {
        return Err(format!(
            "min_section_y {} (the manifest says {min_section_y})",
            chunk.min_section_y
        ));
    }
    if chunk.sections.len() != section_count {
        return Err(format!(
            "{} sections (the manifest says {section_count})",
            chunk.sections.len()
        ));
    }
    for (expected_y, section) in (min_section_y..).zip(&chunk.sections) {
        if section.y != expected_y {
            return Err(format!(
                "section Y {} where {expected_y} belongs",
                section.y
            ));
        }
        section
            .blocks
            .check(SECTION_BLOCKS)
            .map_err(|e| format!("section {expected_y} blocks: {e}"))?;
        // 26.3 dumps hold 4x4x4 cells; a 26.4 dump holds the per-block 16x16x16 container.
        let biome_values = if section.biomes.indices.len() > SECTION_BIOMES {
            SECTION_BLOCKS
        } else {
            SECTION_BIOMES
        };
        section
            .biomes
            .check(biome_values)
            .map_err(|e| format!("section {expected_y} biomes: {e}"))?;
    }
    for (kind, values) in &chunk.heightmaps {
        if values.len() != COLUMNS {
            return Err(format!(
                "heightmap {} has {} columns",
                kind.disk_name(),
                values.len()
            ));
        }
    }
    if let Some(light) = &chunk.light {
        for (name, layers) in [("sky", &light.sky), ("block", &light.block)] {
            if layers.len() != section_count + 2 {
                return Err(format!("{} {name} light sections", layers.len()));
            }
            if let Some(i) = layers
                .iter()
                .position(|l| matches!(l, LightState::Data(bytes) if bytes.len() != LIGHT_BYTES))
            {
                return Err(format!(
                    "{name} light section {i} is not {LIGHT_BYTES} bytes"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChunkCoord;
    use crate::plank_source::generate_in_process;
    use crate::settings::{LevelType, OVERWORLD};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("plank-worldlab-dump-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn spec() -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: 42,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(-1, 1),
            radius: 2,
        }
    }

    #[test]
    fn round_trip() {
        let dir = temp_dir("round-trip");
        let mut world = generate_in_process(&spec(), OVERWORLD).unwrap();
        world.skipped.push(SkippedChunk {
            pos: ChunkCoord::new(9, 9),
            reason: "test".to_owned(),
            unfinished: false,
        });
        world.skipped.push(SkippedChunk {
            pos: ChunkCoord::new(9, 10),
            reason: "status minecraft:biomes".to_owned(),
            unfinished: true,
        });
        assert!(!is_dump(&dir));
        write(&world, Some(&spec()), &dir).unwrap();
        assert!(is_dump(&dir));
        let (read_back, read_spec) = read(&dir).unwrap();
        assert_eq!(read_spec, Some(spec()));
        assert_eq!(read_back.chunks, world.chunks);
        assert_eq!(read_back.skipped, world.skipped);
        assert_eq!(read_back.dimension, world.dimension);
        assert_eq!(
            (read_back.min_section_y, read_back.section_count),
            (world.min_section_y, world.section_count)
        );
        assert_eq!(read_back.source.kind, SourceKind::PlankDump);
        assert_eq!(read_back.source.details["generated_as"], "plank_in_process");
        assert_eq!(read_back.source.label, world.source.label);
        // Writing again over the same directory replaces the dump.
        let single = generate_in_process(
            &WorldSpec {
                version: "26.3".to_owned(),
                radius: 0,
                ..spec()
            },
            OVERWORLD,
        )
        .unwrap();
        write(&single, None, &dir).unwrap();
        let (again, again_spec) = read(&dir).unwrap();
        assert_eq!(again.chunks.len(), 1);
        assert_eq!(again_spec, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_inconsistent_dumps() {
        let dir = temp_dir("bad");
        let world = generate_in_process(&spec(), OVERWORLD).unwrap();
        write(&world, Some(&spec()), &dir).unwrap();
        let manifest_path = dir.join(MANIFEST);
        let text = std::fs::read_to_string(&manifest_path).unwrap();
        std::fs::write(
            &manifest_path,
            text.replace("\"chunk_count\": 25", "\"chunk_count\": 3"),
        )
        .unwrap();
        assert!(read(&dir).is_err());
        std::fs::write(
            &manifest_path,
            text.replace("\"format\": 1", "\"format\": 99"),
        )
        .unwrap();
        assert!(read(&dir).is_err());
        std::fs::remove_file(dir.join(CHUNKS)).unwrap();
        std::fs::write(&manifest_path, &text).unwrap();
        assert!(read(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A malformed chunk must fail the read: otherwise, e.g., missing palette indices would
    /// read as slot 0 and could hide a difference.
    #[test]
    fn rejects_malformed_chunks() {
        type Mutation = fn(&mut NormalizedChunk);
        let dir = temp_dir("malformed");
        let world = generate_in_process(
            &WorldSpec {
                version: "26.3".to_owned(),
                radius: 0,
                ..spec()
            },
            OVERWORLD,
        )
        .unwrap();
        let good = world.chunks.values().next().unwrap().clone();
        let cases: [(&str, Mutation); 8] = [
            ("short indices", |c| {
                c.sections[0].blocks.indices.truncate(10);
            }),
            ("index outside", |c| c.sections[0].blocks.indices[7] = 99),
            ("biome indices", |c| {
                c.sections[0].biomes.palette.push("minecraft:desert".into());
            }),
            ("empty palette", |c| c.sections[5].blocks.palette.clear()),
            ("section count", |c| {
                c.sections.pop();
            }),
            ("section y", |c| c.sections[3].y = 99),
            ("heightmap", |c| {
                c.heightmaps.values_mut().next().unwrap().pop();
            }),
            ("light bytes", |c| {
                c.light.as_mut().unwrap().sky[0] = LightState::Data(vec![0; 7]);
            }),
        ];
        for (what, mutate) in cases {
            let mut bad = world.clone();
            let mut chunk = good.clone();
            mutate(&mut chunk);
            bad.chunks.insert(chunk.pos, chunk);
            write(&bad, None, &dir).unwrap();
            let error = format!("{:#}", read(&dir).unwrap_err());
            assert!(error.contains("chunk (-1, 1)"), "{what}: {error}");
        }
        write(&world, None, &dir).unwrap();
        assert_eq!(read(&dir).unwrap().0.chunks, world.chunks);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
