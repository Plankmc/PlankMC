//! How Plank names itself: the two first lines of a start, `--version` and `/version`.

use std::sync::LazyLock;

/// The commit the program was built from, when the build named one (`cargo xtask dist`).
const COMMIT: Option<&str> = option_env!("PLANK_COMMIT");

/// The system the program runs on, for bug reports.
pub fn system() -> String {
    system_of(std::env::consts::OS, std::env::consts::ARCH)
}

fn system_of(os: &str, arch: &str) -> String {
    let name = match os {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        other => other,
    };
    format!("Running on {name} ({arch})")
}

/// The product, for the release of Minecraft this start runs.
pub fn loading(minecraft: &str) -> String {
    format!("Loading {}", product(minecraft))
}

/// Plank's name, version and commit, and the release of Minecraft it runs.
pub fn product(minecraft: &str) -> String {
    product_of(COMMIT, minecraft)
}

fn product_of(commit: Option<&str>, minecraft: &str) -> String {
    format!("Plank {} for Minecraft {minecraft}", version_of(commit))
}

/// What `--version` shows after the name.
pub fn version() -> &'static str {
    static VERSION: LazyLock<String> = LazyLock::new(|| version_of(COMMIT));
    &VERSION
}

/// The version of Plank, with the commit when the build named one.
fn version_of(commit: Option<&str>) -> String {
    let version = env!("CARGO_PKG_VERSION");
    match commit.filter(|commit| !commit.is_empty()) {
        Some(commit) => format!("{version} ({commit})"),
        None => version.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_line_names_the_system_and_the_architecture() {
        assert_eq!(system_of("linux", "x86_64"), "Running on Linux (x86_64)");
        assert_eq!(
            system_of("windows", "x86_64"),
            "Running on Windows (x86_64)"
        );
        assert_eq!(
            system_of("freebsd", "aarch64"),
            "Running on freebsd (aarch64)"
        );
    }

    #[test]
    fn the_product_line_has_the_commit_only_when_the_build_named_one() {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            product_of(Some("abc123def"), "26.4.1"),
            format!("Plank {version} (abc123def) for Minecraft 26.4.1")
        );
        for none in [None, Some("")] {
            assert_eq!(
                product_of(none, "26.3"),
                format!("Plank {version} for Minecraft 26.3")
            );
        }
    }
}
