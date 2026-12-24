//! Small helpers shared by xtask commands: paths, processes, downloads, hashing.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use sha1::{Digest, Sha1};

/// The workspace root (the parent of the `xtask` crate).
pub fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    // xtask lives one level below the workspace root.
    manifest_dir.parent().unwrap_or(manifest_dir).to_path_buf()
}

/// Cache directory for downloads and generator output: `target/xtask-cache/<name>`.
pub fn cache_dir(name: &str) -> Result<PathBuf> {
    let dir = workspace_root()
        .join("target")
        .join("xtask-cache")
        .join(name);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// Runs a command, streaming its output, and fails if it exits unsuccessfully.
pub fn run(command: &mut Command) -> Result<()> {
    eprintln!("$ {}", describe(command));
    let status = command
        .status()
        .with_context(|| format!("failed to start `{}`", describe(command)))?;
    if !status.success() {
        bail!("`{}` failed with {status}", describe(command));
    }
    Ok(())
}

/// Runs a command and captures its standard output as text.
pub fn output(command: &mut Command) -> Result<String> {
    let out = command
        .output()
        .with_context(|| format!("failed to start `{}`", describe(command)))?;
    if !out.status.success() {
        bail!(
            "`{}` failed with {}: {}",
            describe(command),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn describe(command: &Command) -> String {
    let mut text = command.get_program().to_string_lossy().into_owned();
    for arg in command.get_args() {
        text.push(' ');
        text.push_str(&arg.to_string_lossy());
    }
    text
}

/// Downloads `url` to `dest` with curl (available on Windows 10+, macOS and Linux).
pub fn download(url: &str, dest: &Path) -> Result<()> {
    run(Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--output",
        ])
        .arg(dest)
        .arg(url))
}

/// Fetches `url` and parses it as JSON.
pub fn fetch_json(url: &str) -> Result<serde_json::Value> {
    let body = output(Command::new("curl").args([
        "--fail",
        "--location",
        "--silent",
        "--show-error",
        url,
    ]))?;
    serde_json::from_str(&body).with_context(|| format!("parsing JSON from {url}"))
}

/// Lowercase hex SHA-1 of a file.
pub fn sha1_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha1::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let mut hex = String::with_capacity(40);
    for byte in hasher.finalize() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Converts a host path into the form `docker run -v` expects on every platform.
pub fn docker_volume(host: &Path, container: &str, read_only: bool) -> String {
    let host = host.to_string_lossy();
    let suffix = if read_only { ":ro" } else { "" };
    format!("{host}:{container}{suffix}")
}

/// Writes `contents` to `path` only if it changed, creating parent directories.
pub fn write_if_changed(path: &Path, contents: &str) -> Result<bool> {
    if fs::read_to_string(path).is_ok_and(|old| old == contents) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents).with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

/// The family key of a Minecraft version name: the folder `data/<family>/` and the per-family
/// tables. `26.4.1` belongs to the `26.4` family; any other name is its own family.
pub fn family_of(version: &str) -> &str {
    match version {
        "26.4.1" => "26.4",
        other => other,
    }
}

/// The release id of a Minecraft version name: the id the Mojang manifest and the official
/// server jar use. The `26.4` family is served by the `26.4.1` release.
pub fn release_of(version: &str) -> &str {
    match version {
        "26.4" => "26.4.1",
        other => other,
    }
}
