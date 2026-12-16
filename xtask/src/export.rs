//! `cargo xtask export`: print the working-tree diff (or named files) gzip-compressed and
//! base64-encoded between markers, with the SHA-256 of the plain bytes.
//!
//! A run in a sandbox whose only output is the log (the cloud gate) can produce files but not
//! return them; this makes the produced diff small enough to travel in the log and be checked
//! after decoding.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};

use crate::util;

pub fn run(paths: &[PathBuf]) -> Result<()> {
    let root = util::workspace_root();
    if paths.is_empty() {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["diff", "--binary"])
            .output()
            .context("running git diff")?;
        anyhow::ensure!(
            output.status.success(),
            "git diff failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        print_block("diff", &output.stdout)?;
    } else {
        for path in paths {
            let full = root.join(path);
            let bytes = fs::read(&full).with_context(|| format!("reading {}", full.display()))?;
            print_block(&path.display().to_string(), &bytes)?;
        }
    }
    Ok(())
}

/// Prints `bytes` as one marker line, one long base64 line and a closing marker.
fn print_block(label: &str, bytes: &[u8]) -> Result<()> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes)?;
    let compressed = encoder.finish()?;
    let digest = Sha256::digest(bytes);
    let mut sha = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(sha, "{byte:02x}");
    }
    println!(
        "=== PLANK-EXPORT {label} sha256={sha} bytes={}",
        bytes.len()
    );
    println!("{}", base64(&compressed));
    println!("=== PLANK-EXPORT END {label}");
    Ok(())
}

/// Standard base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for shift in [18, 12, 6, 0] {
            out.push(char::from(ALPHABET[(n >> shift) as usize & 63]));
        }
        if chunk.len() < 3 {
            out.truncate(out.len() - (3 - chunk.len()));
            out.extend(std::iter::repeat_n('=', 3 - chunk.len()));
        }
    }
    out
}
