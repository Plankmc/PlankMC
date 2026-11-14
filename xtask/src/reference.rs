//! Local, git-ignored porting references: a Paper clone and the decompiled vanilla server.
//!
//! These are *read-only* references for understanding behaviour and wire formats. See the
//! clean-room rules in CONTRIBUTING.md: nothing under `reference/` may be committed or copied.

use std::fs;
use std::process::Command;

use anyhow::{Context, Result};

use crate::util::{self, workspace_root};

const PAPER_REPO: &str = "https://github.com/PaperMC/Paper.git";
const VINEFLOWER_VERSION: &str = "1.12.0";
const JAVA_IMAGE: &str = "eclipse-temurin:25-jre";

/// `cargo xtask paper-ref`: shallow clone (or update) Paper into `reference/paper`.
pub fn paper(rev: &str) -> Result<()> {
    let dest = workspace_root().join("reference").join("paper");
    if dest.join(".git").exists() {
        util::run(
            Command::new("git")
                .arg("-C")
                .arg(&dest)
                .args(["fetch", "--depth", "1", "origin", rev]),
        )?;
        util::run(Command::new("git").arg("-C").arg(&dest).args([
            "checkout",
            "--detach",
            "FETCH_HEAD",
        ]))?;
    } else {
        fs::create_dir_all(dest.parent().context("reference dir")?)?;
        util::run(
            Command::new("git")
                .args(["clone", "--depth", "1", "--branch", rev, PAPER_REPO])
                .arg(&dest),
        )?;
    }
    let head = util::output(
        Command::new("git")
            .arg("-C")
            .arg(&dest)
            .args(["rev-parse", "HEAD"]),
    )?;
    println!("Paper reference at {} ({})", dest.display(), head.trim());
    Ok(())
}

/// `cargo xtask decompile`: decompile the vanilla server jar into `reference/vanilla-src`.
pub fn decompile(version: &str) -> Result<()> {
    let jar_dir = crate::extract::ensure_server_jar(version)?;
    let inner = crate::extract::extract_inner_jar(&jar_dir, version)?;

    let tools = util::cache_dir("tools")?;
    let vineflower = tools.join(format!("vineflower-{VINEFLOWER_VERSION}.jar"));
    if !vineflower.exists() {
        let base = format!(
            "https://repo1.maven.org/maven2/org/vineflower/vineflower/{VINEFLOWER_VERSION}/vineflower-{VINEFLOWER_VERSION}.jar"
        );
        util::download(&base, &vineflower)?;
        let expected = util::output(Command::new("curl").args([
            "--fail",
            "--silent",
            &format!("{base}.sha1"),
        ]))?;
        let actual = util::sha1_file(&vineflower)?;
        if !expected.trim().starts_with(&actual) {
            fs::remove_file(&vineflower)?;
            anyhow::bail!("Vineflower checksum mismatch");
        }
    }

    let out = workspace_root().join("reference").join("vanilla-src");
    fs::create_dir_all(&out)?;
    util::run(
        Command::new("docker")
            .args(["run", "--rm", "-v"])
            .arg(util::docker_volume(&tools, "/tools", true))
            .arg("-v")
            .arg(util::docker_volume(
                inner.parent().context("inner jar dir")?,
                "/in",
                true,
            ))
            .arg("-v")
            .arg(util::docker_volume(&out, "/out", false))
            .args([JAVA_IMAGE, "java", "-Xmx6G", "-jar"])
            .arg(format!("/tools/vineflower-{VINEFLOWER_VERSION}.jar"))
            .args(["-dgs=1", "-log=WARN"])
            .arg(format!(
                "/in/{}",
                inner
                    .file_name()
                    .context("inner jar name")?
                    .to_string_lossy()
            ))
            .arg("/out"),
    )?;
    println!("Decompiled vanilla {version} into {}", out.display());
    Ok(())
}
