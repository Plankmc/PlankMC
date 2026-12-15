//! Loader, validation and precedence tests for `plank.toml`.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use plank_config::{ConfigError, PlankConfig, TomlErrorKind};

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "plank-config-toml-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir)
            .unwrap_or_else(|error| panic!("creating {}: {error}", dir.display()));
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn toml_path(&self) -> PathBuf {
        self.0.join("plank.toml")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const FULL: &str = r#"
[proxies]
proxy-protocol = true

[proxies.velocity]
enabled = true
online-mode = false
secret = "file-secret"

[proxies.bungee-cord]
enabled = true
online-mode = false

[auth]
discovery-url = "https://example.invalid/discovery"
"#;

fn load(dir: &TempDir, env: impl Fn(&str) -> Option<String>) -> Result<PlankConfig, ConfigError> {
    PlankConfig::load_with_env(dir.path(), env)
}

fn toml_error(dir: &TempDir, env: impl Fn(&str) -> Option<String>) -> ConfigError {
    match load(dir, env) {
        Ok(config) => panic!("expected a load error, got {config:?}"),
        Err(error) => error,
    }
}

#[test]
fn absent_file_uses_defaults_and_is_not_created() {
    let dir = TempDir::new("absent");
    let config = load(&dir, |_| None).unwrap();
    assert_eq!(config, PlankConfig::default());
    assert!(!dir.toml_path().exists(), "the loader must not create it");
}

#[test]
fn empty_file_uses_defaults_and_is_not_rewritten() {
    let dir = TempDir::new("empty");
    fs::write(dir.toml_path(), "").unwrap();
    let config = load(&dir, |_| None).unwrap();
    assert_eq!(config, PlankConfig::default());
    assert_eq!(fs::read_to_string(dir.toml_path()).unwrap(), "");
}

#[test]
fn a_full_valid_file_maps_every_key() {
    let dir = TempDir::new("full");
    fs::write(dir.toml_path(), FULL).unwrap();
    let config = load(&dir, |_| None).unwrap();
    assert!(config.proxies.velocity.enabled);
    assert!(!config.proxies.velocity.online_mode);
    assert_eq!(config.proxies.velocity.secret, "file-secret");
    assert!(config.proxies.proxy_protocol);
    assert!(config.proxies.bungee_cord.enabled);
    assert!(!config.proxies.bungee_cord.online_mode);
    assert_eq!(
        config.auth.discovery_url.as_deref(),
        Some("https://example.invalid/discovery")
    );
}

#[test]
fn proxy_protocol_defaults_to_false_and_is_read_from_the_proxies_table() {
    let dir = TempDir::new("proxy-protocol");
    fs::write(dir.toml_path(), "").unwrap();
    assert!(!load(&dir, |_| None).unwrap().proxies.proxy_protocol);
    fs::write(dir.toml_path(), "[proxies]\nproxy-protocol = true\n").unwrap();
    assert!(load(&dir, |_| None).unwrap().proxies.proxy_protocol);
    fs::write(dir.toml_path(), "[proxies]\nproxy-protocol = \"yes\"\n").unwrap();
    assert!(matches!(
        load(&dir, |_| None),
        Err(ConfigError::Toml {
            kind: TomlErrorKind::InvalidValue,
            ..
        })
    ));
}

#[test]
fn an_empty_discovery_url_is_none() {
    for text in [
        "[auth]\ndiscovery-url = \"\"\n",
        "[auth]\ndiscovery-url = \"\"\n[proxies.velocity]\nenabled = true\n",
    ] {
        let dir = TempDir::new("discovery");
        fs::write(dir.toml_path(), text).unwrap();
        let config = load(&dir, |_| None).unwrap();
        assert_eq!(config.auth.discovery_url, None, "{text}");
    }
    // An absent `[auth]` table uses the same default.
    let dir = TempDir::new("discovery-absent");
    fs::write(dir.toml_path(), "[proxies.velocity]\nenabled = true\n").unwrap();
    assert_eq!(load(&dir, |_| None).unwrap().auth.discovery_url, None);
}

#[test]
fn unknown_keys_wrong_types_and_malformed_toml_are_toml_errors_with_the_path() {
    for (tag, text) in [
        ("unknown", "[proxies.velocity]\nsurprise = true\n"),
        ("wrong-type", "[proxies.velocity]\nenabled = \"yes\"\n"),
        ("malformed", "[proxies.velocity\nenabled = true\n"),
    ] {
        let dir = TempDir::new(tag);
        fs::write(dir.toml_path(), text).unwrap();
        let error = toml_error(&dir, |_| None);
        let ConfigError::Toml { path, .. } = &error else {
            panic!("{tag}: expected ConfigError::Toml, got {error:?}");
        };
        assert_eq!(path, &dir.toml_path().display().to_string(), "{tag}");
        assert!(
            error
                .to_string()
                .contains(&dir.toml_path().display().to_string()),
            "{tag}: {error}"
        );
        let category = match tag {
            "unknown" => "unknown configuration key",
            "wrong-type" => "invalid configuration value",
            _ => "invalid TOML syntax",
        };
        assert!(
            error.to_string().contains(category),
            "{tag}: expected `{category}` in {error}"
        );
    }
}

#[test]
fn an_unreadable_file_is_an_io_error() {
    let dir = TempDir::new("io");
    // A directory at the file's path cannot be read as text, on every platform.
    fs::create_dir(dir.toml_path()).unwrap();
    let error = toml_error(&dir, |_| None);
    let ConfigError::Io { path, .. } = &error else {
        panic!("expected ConfigError::Io, got {error:?}");
    };
    assert_eq!(path, &dir.toml_path().display().to_string());
}

#[test]
fn a_non_empty_environment_secret_overrides_the_file_when_velocity_is_enabled() {
    let dir = TempDir::new("env-override");
    fs::write(dir.toml_path(), FULL).unwrap();
    let reads = Cell::new(0);
    let config = load(&dir, |key| {
        reads.set(reads.get() + 1);
        assert_eq!(key, "PAPER_VELOCITY_SECRET");
        Some("env-secret".to_owned())
    })
    .unwrap();
    assert_eq!(config.proxies.velocity.secret, "env-secret");
    assert_eq!(reads.get(), 1);
}

#[test]
fn an_empty_or_absent_environment_secret_keeps_the_file_secret() {
    let dir = TempDir::new("env-empty");
    fs::write(dir.toml_path(), FULL).unwrap();
    for env in [Some(String::new()), None] {
        let config = load(&dir, |_| env.clone()).unwrap();
        assert_eq!(config.proxies.velocity.secret, "file-secret");
    }
}

#[test]
fn a_disabled_velocity_does_not_read_the_environment() {
    let dir = TempDir::new("env-disabled");
    fs::write(
        dir.toml_path(),
        "[proxies.velocity]\nenabled = false\nsecret = \"file-secret\"\n",
    )
    .unwrap();
    let reads = Cell::new(0);
    let config = load(&dir, |_| {
        reads.set(reads.get() + 1);
        Some("env-secret".to_owned())
    })
    .unwrap();
    assert_eq!(config.proxies.velocity.secret, "file-secret");
    assert_eq!(reads.get(), 0);
}

#[test]
fn a_malformed_secret_line_never_appears_in_public_error_formats() {
    const MARKER: &str = "W0-6-SECRET-MARKER-12345";
    let dir = TempDir::new("secret-redaction");
    fs::write(
        dir.toml_path(),
        format!("[proxies.velocity]\nsecret = \"{MARKER}\n"),
    )
    .unwrap();
    let error = toml_error(&dir, |_| None);
    assert!(matches!(error, ConfigError::Toml { .. }));
    let display = error.to_string();
    assert!(
        !display.contains(MARKER),
        "the public error leaked the secret: {display}"
    );
    assert!(
        display.contains(&dir.toml_path().display().to_string()),
        "the full path must stay diagnosable: {display}"
    );
    assert!(
        display.contains("line 2"),
        "the location must stay diagnosable: {display}"
    );
    assert!(
        display.contains("invalid TOML syntax"),
        "the category must stay diagnosable: {display}"
    );
    let debug = format!("{error:?}");
    assert!(!debug.contains(MARKER), "Debug leaked the secret: {debug}");
    assert!(
        debug.contains("plank.toml") && debug.contains("line 2") && debug.contains("Syntax"),
        "Debug must stay diagnosable: {debug}"
    );
    assert!(
        std::error::Error::source(&error).is_none(),
        "the raw toml error must not be in the source chain"
    );
}
