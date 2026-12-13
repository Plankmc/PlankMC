//! `cargo xtask packet-oracle`: decodes recorded clientbound frames with the vanilla client's
//! own protocol codecs (`tools/packet-oracle/PacketOracle.java`, Plank's own program, run in a
//! JDK container against the official server jar) and reports what the real client would reject.
//!
//! The tap (`plank-net`, feature `packet-tap`) writes the frames; this command downloads and
//! verifies the 26.3 server jar from Mojang's manifest when it is not cached, extracts the inner
//! server jar and the bundled libraries, runs the oracle over the frames and prints the per
//! packet id table plus the coverage of the clientbound packet ids in `data/<version>/packets.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::extract;
use crate::util;

const JDK_IMAGE: &str = "eclipse-temurin:25-jdk";
const ORACLE_SOURCE: &str = "tools/packet-oracle/PacketOracle.java";
const REPORT: &str = "report.jsonl";

/// Runs the oracle over the frames in `frames` and prints the report.
pub fn run(
    version: &str,
    frames: &Path,
    out: Option<&Path>,
    reencode: bool,
    strict: bool,
) -> Result<()> {
    let root = util::workspace_root();
    let frames = if frames.is_absolute() {
        frames.to_path_buf()
    } else {
        root.join(frames)
    };
    ensure!(
        frames.is_dir(),
        "{} does not exist: run the suites with PLANK_PACKET_TAP pointing at it first",
        frames.display()
    );
    let out = match out {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(path) => root.join(path),
        None => root.join("target/packet-oracle").join(REPORT),
    };
    let out_dir = out.parent().context("report directory")?.to_path_buf();
    fs::create_dir_all(&out_dir)?;
    let report = out_dir.join(out.file_name().context("report name")?);
    let _ = fs::remove_file(&report);

    let dir = extract::ensure_server_jar(version)?;
    let inner = extract::extract_inner_jar(&dir, version)?;
    let libraries = ensure_libraries(&dir)?;
    let classpath = classpath(&dir, &inner, &libraries)?;

    let source_dir = root.join(ORACLE_SOURCE).parent().map(Path::to_path_buf);
    let source_dir = source_dir.context("oracle source folder")?;
    let mut docker = Command::new("docker");
    docker.args(["run", "--rm"]);
    // Run as the calling user so the report is not owned by root.
    #[cfg(unix)]
    {
        let uid = util::output(Command::new("id").arg("-u"))?;
        let gid = util::output(Command::new("id").arg("-g"))?;
        docker
            .arg("--user")
            .arg(format!("{}:{}", uid.trim(), gid.trim()));
    }
    util::run(
        docker
            .arg("-v")
            .arg(util::docker_volume(&dir, "/work", true))
            .arg("-v")
            .arg(util::docker_volume(&source_dir, "/probe", true))
            .arg("-v")
            .arg(util::docker_volume(&frames, "/frames", true))
            .arg("-v")
            .arg(util::docker_volume(&out_dir, "/out", false))
            .args(["-w", "/out", JDK_IMAGE, "java", "-Xmx3g", "-cp"])
            .arg(classpath.join(":"))
            .arg("/probe/PacketOracle.java")
            .args(["--in", "/frames", "--out"])
            .arg(format!("/out/{REPORT}"))
            .args(reencode.then_some("--reencode")),
    )?;
    ensure!(report.exists(), "the oracle wrote no report");
    let registry_ids = out_dir.join("registry_ids.txt");
    if registry_ids.exists() {
        print_registry_ids(&registry_ids)?;
    }
    summarize(&report, version, strict)
}

/// Runs a cargo command with the packet tap on and keeps its frames even when the suite
/// fails: an audit of a failing differential is still useful.
pub fn audit(frames: &Path, command: &[String]) -> Result<()> {
    ensure!(
        !command.is_empty(),
        "no cargo command: use `cargo xtask packet-audit -- <cargo args...>`"
    );
    let root = util::workspace_root();
    let frames = if frames.is_absolute() {
        frames.to_path_buf()
    } else {
        root.join(frames)
    };
    fs::create_dir_all(&frames)?;
    eprintln!(
        "$ cargo {} (packet tap in {})",
        command.join(" "),
        frames.display()
    );
    let status = Command::new("cargo")
        .args(command)
        .env("PLANK_PACKET_TAP", &frames)
        .status()
        .context("running cargo")?;
    eprintln!("packet audit: cargo exited {status}; its frames are kept");
    Ok(())
}

/// Prints the registry ids the oracle dumped, one line per registry.
fn print_registry_ids(path: &Path) -> Result<()> {
    let text = fs::read_to_string(path)?;
    let mut registries: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let registry = parts.next().unwrap_or_default().to_owned();
        let Some(id) = parts.next() else {
            registries.entry(registry).or_default();
            continue;
        };
        let entry = parts.next().unwrap_or("?");
        if let Ok(id) = id.parse::<i64>() {
            registries
                .entry(registry)
                .or_default()
                .push((id, entry.to_owned()));
        }
    }
    for (registry, mut entries) in registries {
        entries.sort();
        let list: Vec<String> = entries
            .into_iter()
            .map(|(id, key)| format!("{id}={key}"))
            .collect();
        writeln!(
            std::io::stdout(),
            "registry {registry}: {}",
            if list.is_empty() {
                "missing".to_owned()
            } else {
                list.join(" ")
            }
        )?;
    }
    Ok(())
}

/// Extracts the libraries bundled in the server jar into `<dir>/libraries` once.
fn ensure_libraries(dir: &Path) -> Result<PathBuf> {
    let libraries = dir.join("libraries");
    let marker = libraries.join(".complete");
    if marker.exists() {
        return Ok(libraries);
    }
    if libraries.exists() {
        fs::remove_dir_all(&libraries)?;
    }
    fs::create_dir_all(&libraries)?;
    let mut archive = zip::ZipArchive::new(fs::File::open(dir.join("server.jar"))?)?;
    let names: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .map(std::borrow::Cow::into_owned)
        .collect();
    let mut count = 0;
    for name in names {
        let Some(rest) = name.strip_prefix("META-INF/libraries/") else {
            continue;
        };
        if !Path::new(rest)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        let mut entry = archive.by_name(&name)?;
        let target = libraries.join(rest);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        fs::write(&target, bytes)?;
        count += 1;
    }
    ensure!(count > 0, "server.jar bundles no libraries");
    fs::write(&marker, format!("{count} libraries\n"))?;
    eprintln!("extracted {count} libraries into {}", libraries.display());
    Ok(libraries)
}

/// The container classpath: the inner server jar and every bundled library.
fn classpath(dir: &Path, inner: &Path, libraries: &Path) -> Result<Vec<String>> {
    let mut jars = Vec::new();
    collect_jars(libraries, &mut jars)?;
    jars.sort();
    let mut classpath = vec![container_path(dir, inner)?];
    for jar in jars {
        classpath.push(container_path(dir, &jar)?);
    }
    Ok(classpath)
}

fn container_path(dir: &Path, path: &Path) -> Result<String> {
    Ok(format!(
        "/work/{}",
        path.strip_prefix(dir)?.to_string_lossy().replace('\\', "/")
    ))
}

fn collect_jars(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_jars(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "jar") {
            out.push(path);
        }
    }
    Ok(())
}

/// Prints the per packet table and the coverage against `data/<version>/packets.json`.
#[allow(
    clippy::too_many_lines,
    reason = "the table, the registry dump and the coverage"
)]
fn summarize(report: &Path, version: &str, strict: bool) -> Result<()> {
    let text = fs::read_to_string(report)?;
    let mut seen: BTreeMap<(String, i64), (u64, u64, u64, u64)> = BTreeMap::new();
    let mut names: BTreeMap<(String, i64), String> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut warned = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry: Value =
            serde_json::from_str(line).with_context(|| format!("report line {line}"))?;
        let state = entry["state"].as_str().context("state")?.to_owned();
        let id = entry["id"].as_i64().context("id")?;
        let count = entry["count"].as_u64().unwrap_or(0);
        let errors = entry["errors"].as_u64().unwrap_or(0);
        let trailing = entry["trailing"].as_u64().unwrap_or(0);
        let warnings = entry["warnings"].as_u64().unwrap_or(0);
        seen.insert((state.clone(), id), (count, errors, trailing, warnings));
        let name = entry["packet"].as_str().unwrap_or("").to_owned();
        if !name.is_empty() {
            names.insert((state.clone(), id), name);
        }
        if errors > 0 {
            failures.push((state.clone(), id, entry["first_error"].clone()));
        }
        if warnings > 0 {
            warned.push((state.clone(), id, entry["first_warning"].clone()));
        }
    }

    writeln!(
        std::io::stdout(),
        "{:<13} {:>4} {:<44} {:>6} {:>6} {:>8} {:>8}",
        "state",
        "id",
        "packet",
        "frames",
        "errors",
        "trailing",
        "warn"
    )?;
    for ((state, id), (count, errors, trailing, warnings)) in &seen {
        writeln!(
            std::io::stdout(),
            "{state:<13} {id:>4} {:<44} {count:>6} {errors:>6} {trailing:>8} {warnings:>8}",
            names.get(&(state.clone(), *id)).map_or("", String::as_str)
        )?;
    }

    // Coverage: every clientbound id the version defines, seen or not.
    let packets_path = util::workspace_root()
        .join("data")
        .join(version)
        .join("packets.json");
    if packets_path.exists() {
        let packets: Value = serde_json::from_str(&fs::read_to_string(&packets_path)?)?;
        let mut expected: BTreeSet<(String, i64)> = BTreeSet::new();
        let mut labels: BTreeMap<(String, i64), String> = BTreeMap::new();
        for state in ["login", "configuration", "play"] {
            let Some(clientbound) = packets[state]["clientbound"].as_object() else {
                continue;
            };
            for (name, entry) in clientbound {
                let Some(id) = entry["protocol_id"].as_i64() else {
                    continue;
                };
                expected.insert((state.to_owned(), id));
                labels.insert((state.to_owned(), id), name.clone());
            }
        }
        let never: Vec<&(String, i64)> = expected
            .iter()
            .filter(|key| !seen.contains_key(*key))
            .collect();
        let failed = failures.len();
        writeln!(
            std::io::stdout(),
            "\ncoverage: {} of {} clientbound packet ids seen, {} never exercised, {} with decode errors",
            expected.len() - never.len(),
            expected.len(),
            never.len(),
            failed
        )?;
        for key in never.iter().take(20) {
            writeln!(
                std::io::stdout(),
                "  never: {} {} {}",
                key.0,
                key.1,
                labels.get(key).map_or("", String::as_str)
            )?;
        }
        if never.len() > 20 {
            writeln!(
                std::io::stdout(),
                "  ... {} more never-exercised ids",
                never.len() - 20
            )?;
        }
        for (state, id, error) in &failures {
            writeln!(
                std::io::stdout(),
                "  FAILED: {state} {id} {}: {}",
                labels.get(&(state.clone(), *id)).map_or("", String::as_str),
                error["message"].as_str().unwrap_or("?")
            )?;
            if let Some(hex) = error["hex"].as_str() {
                writeln!(std::io::stdout(), "    first example: {hex}")?;
            }
        }
        for (state, id, warning) in &warned {
            writeln!(
                std::io::stdout(),
                "  WARNED: {state} {id} {}: {}",
                labels.get(&(state.clone(), *id)).map_or("", String::as_str),
                warning["message"].as_str().unwrap_or("?")
            )?;
            if let Some(hex) = warning["hex"].as_str() {
                writeln!(std::io::stdout(), "    first example: {hex}")?;
            }
        }
    } else {
        writeln!(
            std::io::stdout(),
            "no {} to compute coverage against",
            packets_path.display()
        )?;
    }
    if strict && !failures.is_empty() {
        anyhow::bail!("{} packet ids failed to decode", failures.len());
    }
    Ok(())
}
