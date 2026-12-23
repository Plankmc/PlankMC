//! The official vanilla server runtime for a [`GameVersion`], downloaded once per host.
//!
//! One variable, `PLANK_VANILLA_JAR`, cannot name two versions at once, so it is used only
//! when its SHA-1 is the official server jar of the version asked for; otherwise the jar is
//! downloaded from Mojang's version manifest, SHA-1 verified, into `target/plank-vanilla/`
//! (`target/` is ignored, so it is never committed).

// Test-support code: a failure to fetch or read the runtime is a test failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use plank_data::GameVersion;
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::fixtures::target_dir;

/// Mojang's version manifest (every released server and client version).
const VERSION_MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// The folder and jar name of the official vanilla server runtime for `version`.
///
/// `PLANK_VANILLA_JAR` wins only when its content is the official server jar of `version`.
/// Otherwise the jar is downloaded from Mojang's version manifest (SHA-1 verified) into
/// `target/plank-vanilla/`, once per host.
///
/// # Panics
///
/// When `version` is missing from `plank-mojang`'s version list, the download fails, or the
/// downloaded jar does not match Mojang's SHA-1.
pub fn runtime(version: GameVersion) -> (PathBuf, String) {
    let pinned = plank_mojang::version::game_version(version.release_name()).unwrap_or_else(|| {
        panic!(
            "Minecraft {} is not listed in plank-mojang's GAME_VERSIONS",
            version.release_name()
        )
    });
    if let Some(path) = std::env::var_os("PLANK_VANILLA_JAR").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
        if sha1_hex(&bytes) == pinned.server_sha1 {
            let name = path
                .file_name()
                .unwrap_or_else(|| panic!("PLANK_VANILLA_JAR names a file"))
                .to_string_lossy()
                .into_owned();
            let dir = path
                .parent()
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            return (dir, name);
        }
        println!(
            "PLANK_VANILLA_JAR is not the Minecraft {} server jar; downloading that one instead",
            version.release_name()
        );
    }
    let dir = target_dir().join("plank-vanilla");
    std::fs::create_dir_all(&dir).unwrap();
    let jar_name = format!("vanilla-{}.jar", version.release_name());
    let jar = dir.join(&jar_name);
    let sha_file = dir.join(format!("{jar_name}.sha1"));
    // The cached copy is only trusted against its recorded digest.
    if jar.is_file()
        && let Ok(expected) = std::fs::read_to_string(&sha_file)
        && sha1_hex(&std::fs::read(&jar).unwrap()) == expected.trim().to_ascii_lowercase()
    {
        return (dir, jar_name);
    }
    let manifest = get_json(VERSION_MANIFEST);
    let entry = manifest["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|candidate| candidate["id"].as_str() == Some(version.release_name()))
        .unwrap_or_else(|| {
            panic!(
                "Mojang's manifest lists no version {}",
                version.release_name()
            )
        });
    let details = get_json(entry["url"].as_str().expect("a version url"));
    let server = &details["downloads"]["server"];
    let url = server["url"].as_str().expect("a server download");
    let expected = server["sha1"]
        .as_str()
        .expect("the server download's SHA-1")
        .to_ascii_lowercase();
    let mut response = ureq::get(url)
        .call()
        .unwrap_or_else(|error| panic!("GET {url}: {error}"));
    // The server jar is tens of megabytes: ureq's default body limit is 10 MiB.
    let bytes = response
        .body_mut()
        .with_config()
        .limit(256 * 1024 * 1024)
        .read_to_vec()
        .expect("the vanilla server body");
    let actual = sha1_hex(&bytes);
    assert_eq!(actual, expected, "the vanilla server jar's SHA-1");
    let temp = dir.join(format!("{jar_name}.{}.tmp", std::process::id()));
    std::fs::write(&temp, &bytes).unwrap();
    std::fs::rename(&temp, &jar).unwrap();
    std::fs::write(&sha_file, &expected).unwrap();
    (dir, jar_name)
}

fn get_json(url: &str) -> Value {
    let mut response = ureq::get(url)
        .call()
        .unwrap_or_else(|error| panic!("GET {url}: {error}"));
    let text = response.body_mut().read_to_string().expect("a JSON body");
    serde_json::from_str(&text).unwrap()
}

/// Lowercase hex SHA-1 of `bytes`.
fn sha1_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    Sha1::digest(bytes)
        .iter()
        .fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}
