//! The Minecraft releases Plank can read assets for.
//!
//! Each [`GameVersion`] pins what identifies its official server jar: the version id (the cache
//! file name and the jar's `version.json`), the SHA-1 the downloaded jar must have, and the path
//! of the real server jar inside the bundler jar (`META-INF/versions/<id>/server-<id>.jar`).
//! Adding a new supported release is one entry; every version reads its own cached jar, so two
//! checkouts targeting different releases never share one.

/// One supported Minecraft release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameVersion {
    /// The release id (`26.3`), as in `version.json` and the Mojang launcher manifest.
    pub id: &'static str,
    /// Lowercase hex SHA-1 of the official server (bundler) jar.
    pub server_sha1: &'static str,
    /// Path of the real server jar inside the bundler jar.
    pub inner_jar: &'static str,
}

/// Every release this build can read assets for.
pub static GAME_VERSIONS: &[GameVersion] = &[GameVersion {
    id: "26.3",
    // The official 26.3 server jar (62,294,556 bytes).
    server_sha1: "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c",
    inner_jar: "META-INF/versions/26.3/server-26.3.jar",
}];

/// The [`GameVersion`] named `id`.
pub fn game_version(id: &str) -> Option<&'static GameVersion> {
    GAME_VERSIONS.iter().find(|version| version.id == id)
}

/// The release this build targets (`plank_data::version::NAME`).
///
/// # Panics
///
/// When the targeted release is missing from [`GAME_VERSIONS`], which is a build error.
pub fn current() -> &'static GameVersion {
    game_version(plank_data::version::NAME).unwrap_or_else(|| {
        panic!(
            "Minecraft {} is not listed in plank-mojang's GAME_VERSIONS",
            plank_data::version::NAME
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_targeted_release_is_listed_once() {
        let current = current();
        assert_eq!(current.id, plank_data::version::NAME);
        assert_eq!(current.server_sha1.len(), 40);
        assert!(
            current
                .server_sha1
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_eq!(
            GAME_VERSIONS.iter().filter(|v| v.id == current.id).count(),
            1
        );
        assert!(game_version("not.a.version").is_none());
    }
}
