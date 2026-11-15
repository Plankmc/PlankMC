//! Golden fixtures under `tests/fixtures/26.3/` (M3 design §7.2) and copy-to-tempdir helpers.
//!
//! Tests never open a fixture in place: anything that reads a region, a world or a player file
//! through the code under test works on a copy ([`copy_to_temp`]), so a bug that writes (pads a
//! region, rotates `level.dat`, renames a player file) can never change a committed fixture.
//! `cargo xtask fixtures verify` checks every fixture against `MANIFEST.json`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use tempfile::TempDir;

/// The Minecraft version the fixtures were captured from.
pub const FIXTURE_VERSION: &str = "26.3";

/// The workspace root (two levels above this crate's manifest).
pub fn workspace_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .map_or_else(|| manifest.to_path_buf(), Path::to_path_buf)
}

/// Cargo's target directory (`CARGO_TARGET_DIR` or `<workspace>/target`). Docker caches,
/// throwaway logs and fixture staging live there.
pub fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() {
                dir
            } else {
                workspace_root().join(dir)
            }
        }
        _ => workspace_root().join("target"),
    }
}

/// Where `fixture_pull` stages raw inputs and `cargo xtask fixtures extract` reads them.
pub fn staging_dir() -> PathBuf {
    target_dir().join("fixture-staging")
}

/// `tests/fixtures/26.3/`.
pub fn root() -> PathBuf {
    workspace_root()
        .join("tests")
        .join("fixtures")
        .join(FIXTURE_VERSION)
}

/// The path of a fixture, given relative to [`root`] with `/` separators
/// (for example `chunks/flat.full.0.0`).
pub fn path(relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(root(), |path, segment| path.join(segment))
}

/// Reads a fixture file (reading never modifies it).
pub fn read(relative: &str) -> Result<Vec<u8>> {
    let path = path(relative);
    fs::read(&path).with_context(|| format!("reading fixture {}", path.display()))
}

/// A private copy of a fixture file or directory in a temporary directory, deleted on drop.
#[derive(Debug)]
pub struct FixtureCopy {
    dir: TempDir,
    path: PathBuf,
}

impl FixtureCopy {
    /// The copy (a file or a directory, like the fixture).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The temporary directory holding the copy.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }
}

/// Copies a fixture file or directory into a fresh temporary directory, keeping its file name
/// (`worlds/flat` becomes `<tmp>/flat`).
pub fn copy_to_temp(relative: &str) -> Result<FixtureCopy> {
    let source = path(relative);
    let name = source
        .file_name()
        .with_context(|| format!("fixture path {relative:?} has no file name"))?
        .to_owned();
    let dir = tempfile::tempdir()?;
    let dest = dir.path().join(name);
    if source.is_dir() {
        copy_tree(&source, &dest)?;
    } else if source.is_file() {
        fs::copy(&source, &dest).with_context(|| format!("copying {}", source.display()))?;
    } else {
        bail!("fixture {} does not exist", source.display());
    }
    Ok(FixtureCopy { dir, path: dest })
}

/// Recursively copies a directory (`dest` and its parents are created).
pub fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    copy_tree_filtered(source, dest, &|_| true)
}

/// Recursively copies the files of `source` for which `keep(relative path)` holds.
pub fn copy_tree_filtered(source: &Path, dest: &Path, keep: &dyn Fn(&Path) -> bool) -> Result<()> {
    fn walk(base: &Path, dir: &Path, dest: &Path, keep: &dyn Fn(&Path) -> bool) -> Result<()> {
        fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
        for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(base).unwrap_or(&path);
            let target = dest.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                walk(base, &path, &target, keep)?;
            } else if keep(relative) {
                fs::copy(&path, &target).with_context(|| format!("copying {}", path.display()))?;
            }
        }
        Ok(())
    }
    walk(source, source, dest, keep)
}

/// One entry of `MANIFEST.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    /// Path relative to [`root`], `/`-separated.
    pub path: String,
    /// File size in bytes.
    pub bytes: u64,
    /// Lowercase hex SHA-256.
    pub sha256: String,
    /// `record`, `region`, `nbt-gzip`, `nbt-raw`, `lz4block`, `json` or `text`.
    pub kind: String,
    /// Staging path the fixture was cut from (`<path>#<x,z>` for records).
    pub source: String,
}

/// Reads the `files` of `MANIFEST.json`.
pub fn manifest() -> Result<Vec<ManifestEntry>> {
    let text = fs::read_to_string(root().join("MANIFEST.json")).context("reading MANIFEST.json")?;
    parse_manifest(&text)
}

fn parse_manifest(text: &str) -> Result<Vec<ManifestEntry>> {
    let json: Value = serde_json::from_str(text).context("parsing MANIFEST.json")?;
    let files = json
        .get("files")
        .and_then(Value::as_array)
        .context("MANIFEST.json has no `files` array")?;
    files
        .iter()
        .map(|file| {
            let text = |key: &str| {
                file.get(key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .with_context(|| format!("manifest entry without `{key}`: {file}"))
            };
            Ok(ManifestEntry {
                path: text("path")?,
                bytes: file
                    .get("bytes")
                    .and_then(Value::as_u64)
                    .with_context(|| format!("manifest entry without `bytes`: {file}"))?,
                sha256: text("sha256")?,
                kind: text("kind")?,
                source: text("source")?,
            })
        })
        .collect()
}

/// Manifest paths that start with `prefix` and contain `infix`, sorted
/// (`list("chunks/", ".full.")` lists every FULL chunk record).
pub fn list(prefix: &str, infix: &str) -> Result<Vec<String>> {
    let mut paths: Vec<String> = manifest()?
        .into_iter()
        .map(|entry| entry.path)
        .filter(|path| path.starts_with(prefix) && path[prefix.len()..].contains(infix))
        .collect();
    paths.sort();
    Ok(paths)
}

/// The chunk position encoded in a record fixture name (`chunks/terrain.full.3.-2` →
/// `(3, -2)`): the last two dot-separated fields.
pub fn record_chunk(relative: &str) -> Option<(i32, i32)> {
    let name = relative.rsplit('/').next()?;
    let mut fields = name.rsplitn(3, '.');
    let z = fields.next()?.parse().ok()?;
    let x = fields.next()?.parse().ok()?;
    Some((x, z))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_paths() {
        assert!(root().ends_with(Path::new("tests").join("fixtures").join("26.3")));
        assert_eq!(
            path("chunks/flat.full.0.0"),
            root().join("chunks").join("flat.full.0.0")
        );
        assert!(staging_dir().ends_with("fixture-staging"));
    }

    #[test]
    fn record_names_carry_their_chunk() {
        assert_eq!(record_chunk("chunks/terrain.full.3.-2"), Some((3, -2)));
        assert_eq!(
            record_chunk("chunks/flat.initialize_light.13.0"),
            Some((13, 0))
        );
        assert_eq!(
            record_chunk("chunks/compression/lz4.full.0.0"),
            Some((0, 0))
        );
        assert_eq!(record_chunk("lz4/lz4java_raw.lz4b"), None);
    }

    #[test]
    fn manifest_parses_and_lists_fixtures() {
        let entries = manifest().unwrap();
        assert!(!entries.is_empty());
        assert!(
            entries
                .iter()
                .all(|e| e.sha256.len() == 64 && !e.path.contains('\\'))
        );
        let full = list("chunks/", ".full.").unwrap();
        assert!(
            full.contains(&"chunks/flat.full.0.0".to_owned()),
            "{full:?}"
        );
        assert!(full.iter().all(|p| p.contains(".full.")));
    }

    #[test]
    fn manifest_rejects_incomplete_entries() {
        assert!(parse_manifest(r#"{"files":[{"path":"a"}]}"#).is_err());
        assert!(parse_manifest("{}").is_err());
    }

    #[test]
    fn copies_are_private() {
        let copy = copy_to_temp("worlds/flat").unwrap();
        assert!(copy.path().join("level.dat").is_file());
        assert!(copy.path().starts_with(copy.dir()));
        fs::write(copy.path().join("level.dat"), b"overwritten").unwrap();
        assert_ne!(read("worlds/flat/level.dat").unwrap(), b"overwritten");

        let file = copy_to_temp("chunks/flat.full.0.0").unwrap();
        assert_eq!(
            fs::read(file.path()).unwrap(),
            read("chunks/flat.full.0.0").unwrap()
        );
        assert!(copy_to_temp("does/not/exist").is_err());
    }

    /// The block headers of an `LZ4Block` stream: (token, compressed length, decompressed length,
    /// payload).
    fn lz4_blocks(stream: &[u8]) -> Vec<(u8, usize, usize, &[u8])> {
        let le = |at: usize| {
            usize::try_from(u32::from_le_bytes(stream[at..at + 4].try_into().unwrap())).unwrap()
        };
        let mut blocks = Vec::new();
        let mut at = 0;
        while at < stream.len() {
            assert_eq!(&stream[at..at + 8], b"LZ4Block");
            let (token, compressed, decompressed) = (stream[at + 8], le(at + 9), le(at + 13));
            blocks.push((
                token,
                compressed,
                decompressed,
                &stream[at + 21..at + 21 + compressed],
            ));
            at += 21 + compressed;
        }
        blocks
    }

    /// `xorshift32` as documented in the README and `xtask/fixtures/Lz4Gen.java`.
    fn xorshift32(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x.to_le_bytes()[0]
            })
            .collect()
    }

    #[test]
    fn lz4_fixtures_match_their_documented_inputs() {
        let raw = read("lz4/lz4java_raw.lz4b").unwrap();
        let blocks = lz4_blocks(&raw);
        assert_eq!(blocks.len(), 3, "RAW block, LZ4 block, end mark");
        // A RAW block stores its input verbatim: the documented generator must reproduce it.
        assert_eq!(
            (blocks[0].0, blocks[0].1, blocks[0].2),
            (0x16, 65_536, 65_536)
        );
        assert_eq!(blocks[0].3, xorshift32(65_536, 0x1234_5678).as_slice());
        assert_eq!((blocks[1].0, blocks[1].2), (0x26, 4464));
        assert_eq!((blocks[2].0, blocks[2].1, blocks[2].2), (0x16, 0, 0));

        let pattern = read("lz4/lz4java_200000.lz4b").unwrap();
        let blocks = lz4_blocks(&pattern);
        let sizes: Vec<usize> = blocks.iter().map(|b| b.2).collect();
        assert_eq!(sizes, [65_536, 65_536, 65_536, 3392, 0]);
        assert!(blocks[..4].iter().all(|b| b.0 == 0x26), "only LZ4 blocks");
    }

    #[test]
    fn probe_fixtures_agree() {
        let (_, saved) =
            plank_nbt::from_file_bytes(&read("block_entities/probe_be.saved.nbt").unwrap())
                .unwrap();
        assert_eq!(
            saved.get("DataVersion").and_then(plank_nbt::Tag::as_i64),
            Some(5023)
        );
        let Some(plank_nbt::Tag::List(chunks)) = saved.get("chunks") else {
            panic!("chunks list");
        };
        let mut saved_total = 0;
        for chunk in chunks {
            let chunk = chunk.as_compound().unwrap();
            let Some(plank_nbt::Tag::List(entities)) = chunk.get("block_entities") else {
                panic!("block_entities list");
            };
            for entity in entities {
                let entity = entity.as_compound().unwrap();
                assert!(entity.get("id").and_then(plank_nbt::Tag::as_str).is_some());
                assert_eq!(entity.get("keepPacked"), Some(&plank_nbt::Tag::Byte(0)));
            }
            saved_total += entities.len();
        }
        assert_eq!(saved_total, 32);

        let tags: Value =
            serde_json::from_slice(&read("block_entities/probe_be.update_tags.json").unwrap())
                .unwrap();
        let captured: usize = tags["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["block_entities"].as_array().unwrap().len())
            .sum();
        assert_eq!(captured, 31, "chunk-packet captures");
        assert_eq!(tags["be_data"].as_array().unwrap().len(), 1);
        for entity in tags["chunks"][0]["block_entities"].as_array().unwrap() {
            let (x, z) = (entity["x"].as_i64().unwrap(), entity["z"].as_i64().unwrap());
            assert_eq!(
                entity["packed_xz"].as_i64(),
                Some(((x & 15) << 4) | (z & 15))
            );
            assert_eq!(entity["raw_hex"].as_str().unwrap().len() % 2, 0);
        }
    }

    #[test]
    fn filtered_copies_skip_files() {
        let src = tempfile::tempdir().unwrap();
        fs::create_dir_all(src.path().join("a")).unwrap();
        fs::write(src.path().join("session.lock"), b"x").unwrap();
        fs::write(src.path().join("a").join("b.dat"), b"y").unwrap();
        let dest = tempfile::tempdir().unwrap();
        let out = dest.path().join("copy");
        copy_tree_filtered(src.path(), &out, &|rel| rel != Path::new("session.lock")).unwrap();
        assert!(!out.join("session.lock").exists());
        assert_eq!(fs::read(out.join("a").join("b.dat")).unwrap(), b"y");
    }
}
