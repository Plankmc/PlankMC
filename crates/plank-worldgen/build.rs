//! Fingerprints the sources the stronghold ring search runs, for the stored ring positions
//! (`structure::ring_cache`): a build whose version number did not change between two commits
//! must not reuse positions found by older search code. The hash covers what
//! `build_sources.rs` lists: this crate, the data crate, the shared types, the noise and random
//! sources of `plank-game`, the manifests and the lock file. Any change to one of them gives
//! new keys, and the positions are searched again. The worldgen tables are not sources: they
//! are read from the server jar at start-up and are in the key by value.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

include!("build_sources.rs");

fn files(path: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            files(&entry?.path(), found)?;
        }
    } else if path.is_file() {
        // Nothing else is source: an editor's lock is a link to nowhere.
        found.push(path.to_owned());
    }
    Ok(())
}

#[allow(clippy::print_stdout, reason = "how a build script talks to cargo")]
fn main() -> std::io::Result<()> {
    let mut hasher = DefaultHasher::new();
    std::env::var("TARGET")
        .unwrap_or_default()
        .hash(&mut hasher);
    for source in SOURCES {
        println!("cargo:rerun-if-changed={source}");
        let mut found = Vec::new();
        files(Path::new(source), &mut found)?;
        found.sort();
        for file in found {
            file.to_string_lossy().replace('\\', "/").hash(&mut hasher);
            std::fs::read(&file)?.hash(&mut hasher);
        }
    }
    println!(
        "cargo:rustc-env=PLANK_RING_SOURCE_HASH={:016x}",
        hasher.finish()
    );
    Ok(())
}
