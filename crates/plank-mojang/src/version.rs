//! The Minecraft releases Plank can read assets for.
//!
//! Each [`GameVersion`] pins what identifies its official server jar: the version id (the cache
//! file name and the jar's `version.json`), the SHA-1 the downloaded jar must have, the path
//! of the real server jar inside the bundler jar (`META-INF/versions/<id>/server-<id>.jar`) and
//! the SHA-1 of that inner jar, which every start checks.
//! Adding a new supported release is one entry; every version reads its own cached jar, so two
//! checkouts targeting different releases never share one.

/// One supported Minecraft release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameVersion {
    /// The release id (`26.3`), as in `version.json` and the Mojang launcher manifest.
    pub id: &'static str,
    /// Lowercase hex SHA-1 of the official server (bundler) jar.
    pub server_sha1: &'static str,
    /// Lowercase hex SHA-1 of the real server jar inside it.
    pub inner_sha1: &'static str,
    /// Path of the real server jar inside the bundler jar.
    pub inner_jar: &'static str,
}

/// Every release this build can read assets for.
pub static GAME_VERSIONS: &[GameVersion] = &[
    GameVersion {
        id: "26.3",
        // The official 26.3 server jar (62,294,556 bytes).
        server_sha1: "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c",
        // The server jar inside it (26,652,008 bytes).
        inner_sha1: "cc3964451a3b32a0488110d5e3e6ad8d75fe6a66",
        inner_jar: "META-INF/versions/26.3/server-26.3.jar",
    },
    GameVersion {
        id: "26.4.1",
        // The official 26.4.1 server jar (64,187,408 bytes).
        server_sha1: "20079a472e74225dc17f924ae69eb7710b372f58",
        // The server jar inside it (27,255,092 bytes).
        inner_sha1: "02a06e10db9a4f714e4e1ea2d77b68fa41cbc615",
        inner_jar: "META-INF/versions/26.4.1/server-26.4.1.jar",
    },
];

/// The [`GameVersion`] named `id`.
pub fn game_version(id: &str) -> Option<&'static GameVersion> {
    GAME_VERSIONS.iter().find(|version| version.id == id)
}

/// The release the running server is configured for.
///
/// # Panics
///
/// When the configured release is missing from [`GAME_VERSIONS`], which is a build error.
pub fn current() -> &'static GameVersion {
    let version = plank_data::game_data::current();
    game_version(version.release_name()).unwrap_or_else(|| {
        panic!(
            "Minecraft {} is not listed in plank-mojang's GAME_VERSIONS",
            version.release_name()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_release_is_listed_once() {
        for version in plank_data::game_version::ALL {
            let entry =
                game_version(version.release_name()).expect("the supported release is listed");
            assert_eq!(GAME_VERSIONS.iter().filter(|v| v.id == entry.id).count(), 1);
            for sha1 in [entry.server_sha1, entry.inner_sha1] {
                assert_eq!(sha1.len(), 40);
                assert!(
                    sha1.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                );
            }
            assert_eq!(
                entry.inner_jar,
                format!("META-INF/versions/{0}/server-{0}.jar", entry.id)
            );
        }
        assert_eq!(
            current().id,
            plank_data::game_data::current().release_name()
        );
        assert!(game_version("not.a.version").is_none());
    }
}
