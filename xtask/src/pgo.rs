//! Profile-guided optimisation (PGO) of the release build: the training run that makes a
//! profile (`cargo xtask pgo-train`) and the checks of `cargo xtask dist --pgo-profile`.
//!
//! A profile is two files: `<name>.profdata` and `<name>.profdata.json`, which says which
//! compiler, target and sources it was made with. `dist` refuses a profile of another
//! compiler or target, a file that was changed, and a profile that no longer fits the sources
//! (see [`MAX_UNMATCHED_PERMILLE`]).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The most functions, in thousandths of the functions of the profile, that may have no
/// matching record when the program is built with it. A function changed after the training
/// has no usable counts, and the compiler then treats it as never run: it is optimised for
/// size. A profile made from the same sources has none; a few appear after small changes.
pub const MAX_UNMATCHED_PERMILLE: usize = 10;

/// What `pgo-train` records next to a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    /// The full output of `rustc -vV`.
    pub rustc: String,
    /// The target triple.
    pub target: String,
    /// The commit the training program was built from, if the sources name one.
    pub commit: Option<String>,
    /// The functions the profile holds.
    pub functions: usize,
    /// The SHA-256 of the profile.
    pub sha256: String,
}

/// The file that describes the profile at `profile`.
pub fn meta_path(profile: &Path) -> PathBuf {
    let mut name = profile.as_os_str().to_owned();
    name.push(".json");
    PathBuf::from(name)
}

/// The SHA-256 of `data` in hex.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut text = String::new();
    for byte in Sha256::digest(data) {
        // Writing to a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The output of `rustc -vV`.
pub fn rustc_version() -> Result<String> {
    Ok(crate::util::output(Command::new("rustc").arg("-vV"))?
        .trim()
        .to_owned())
}

/// Reads the profile and its description, and fails when it cannot be used for `target`
/// with the compiler `rustc`.
pub fn load(profile: &Path, rustc: &str, target: &str) -> Result<(Vec<u8>, Meta)> {
    let data = fs::read(profile).with_context(|| {
        format!(
            "no profile at {}: make one with `cargo xtask pgo-train`",
            profile.display()
        )
    })?;
    let path = meta_path(profile);
    let text = fs::read_to_string(&path).with_context(|| {
        format!(
            "no description of the profile at {}: `cargo xtask pgo-train` writes it next to \
             the profile",
            path.display()
        )
    })?;
    let meta: Meta = serde_json::from_str(&text)
        .with_context(|| format!("{} is not a profile description", path.display()))?;
    check(&meta, &sha256_hex(&data), rustc, target)?;
    Ok((data, meta))
}

fn check(meta: &Meta, sha256: &str, rustc: &str, target: &str) -> Result<()> {
    ensure!(
        meta.sha256 == sha256,
        "the profile is not the file its description names (sha256 {sha256}, expected {})",
        meta.sha256
    );
    ensure!(
        meta.rustc == rustc,
        "the profile was made with another compiler.\nprofile:\n{}\nthis build:\n{rustc}\n\
         Make a new profile with `cargo xtask pgo-train`.",
        meta.rustc
    );
    ensure!(
        meta.target == target,
        "the profile was made for {}, this build is for {target}: a profile does not carry \
         over to another system",
        meta.target
    );
    ensure!(meta.functions > 0, "the profile holds no function");
    Ok(())
}

/// The function a compiler warning says has no matching record, if `line` is such a warning.
pub fn unmatched_function(line: &str) -> Option<&str> {
    [
        "no profile data available for function ",
        "function control flow change detected (hash mismatch) ",
    ]
    .iter()
    .find_map(|marker| {
        let at = line.find(marker)?;
        line[at + marker.len()..].split_whitespace().next()
    })
}

/// Fails when too many functions have no matching record.
pub fn check_unmatched(unmatched: &BTreeSet<String>, functions: usize) -> Result<()> {
    let count = unmatched.len();
    ensure!(
        count * 1000 <= functions * MAX_UNMATCHED_PERMILLE,
        "the profile does not fit these sources: {count} functions have no matching record, \
         of {functions} in the profile; at most {MAX_UNMATCHED_PERMILLE} in 1000 are accepted. \
         Make a new profile with `cargo xtask pgo-train`."
    );
    println!(
        "PGO: {count} functions without a matching record (limit {} of {functions})",
        functions * MAX_UNMATCHED_PERMILLE / 1000
    );
    Ok(())
}

#[cfg(test)]
mod tests;
