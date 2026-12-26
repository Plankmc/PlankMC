//! `cargo xtask packet-oracle`: decodes recorded clientbound frames with the vanilla client's
//! own protocol codecs (`tools/packet-oracle/PacketOracle.java`, Plank's own program, run in a
//! JDK container against the official server jar) and reports what the real client would reject.
//!
//! The tap (`plank-net`, feature `packet-tap`) writes the frames per version family; this command
//! downloads and verifies the server jar of the chosen version from Mojang's manifest when it is
//! not cached, extracts the inner
//! server jar and the bundled libraries, runs the oracle over the frames and prints the per
//! packet id table plus the coverage of the clientbound packet ids in `data/<version>/packets.json`.
//!
//! 26.4 has its own oracle program (`tools/packet-oracle/v26_4`), which also encodes instances of
//! every serverbound packet (`--serverbound`) for the `packet-serverbound` example of
//! `plank-testkit` to decode with Plank's codecs.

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
const ORACLE_SOURCE_26_4: &str = "tools/packet-oracle/v26_4/PacketOracle.java";
const SERVERBOUND: &str = "serverbound.jsonl";
const CRYPTO: &str = "crypto.jsonl";
const REPORT: &str = "report.jsonl";

/// What the oracle does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Reads recorded frames with the version's own program.
    Frames,
    /// Writes official encodings of every serverbound packet.
    Serverbound,
    /// Reads recorded frames with the program that also checks names and ignores map order.
    Check,
}

/// The folder the oracle reads for `family`: the given one as it is, or the tap's folder
/// of that version (`target/packet-tap/<family>`) when none was given.
fn frames_dir(root: &Path, frames: Option<&Path>, family: &str) -> PathBuf {
    match frames {
        Some(frames) if frames.is_absolute() => frames.to_path_buf(),
        Some(frames) => root.join(frames),
        None => root.join("target/packet-tap").join(family),
    }
}

/// Runs the oracle over the frames of `version`'s family and prints the report. Without
/// an explicit `frames` folder it reads `target/packet-tap/<family>`, the folder the tap
/// writes that family's frames into.
pub fn run(
    version: &str,
    frames: Option<&Path>,
    out: Option<&Path>,
    reencode: bool,
    strict: bool,
    mode: Mode,
) -> Result<()> {
    let version = util::family_of(version);
    let serverbound = mode == Mode::Serverbound;
    let root = util::workspace_root();
    let frames = frames_dir(&root, frames, version);
    if serverbound {
        // This mode reads no frames; the folder is still mounted.
        fs::create_dir_all(&frames)?;
    }
    ensure!(
        frames.is_dir(),
        "{} does not exist: run the suites with PLANK_PACKET_TAP pointing at its parent first",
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

    let source = if version == "26.4" {
        ORACLE_SOURCE_26_4
    } else {
        ORACLE_SOURCE
    };
    let source_dir = if mode != Mode::Frames && version != "26.4" {
        // These modes come from one program: its 26.4-only parts are left out here.
        let dir = out_dir.join("source");
        fs::create_dir_all(&dir)?;
        let text = fs::read_to_string(root.join(ORACLE_SOURCE_26_4))?;
        fs::write(dir.join("PacketOracle.java"), without_26_4_only(&text))?;
        dir
    } else {
        let dir = root.join(source).parent().map(Path::to_path_buf);
        dir.context("oracle source folder")?
    };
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
            .args(if serverbound {
                vec![
                    "--serverbound".to_owned(),
                    format!("/out/{SERVERBOUND}"),
                    "--crypto".to_owned(),
                    format!("/out/{CRYPTO}"),
                ]
            } else {
                vec![
                    "--in".to_owned(),
                    "/frames".to_owned(),
                    "--out".to_owned(),
                    format!("/out/{REPORT}"),
                ]
            })
            .args((reencode && !serverbound).then_some("--reencode")),
    )?;
    if serverbound {
        let cases = out_dir.join(SERVERBOUND);
        ensure!(cases.exists(), "the oracle wrote no serverbound cases");
        return serverbound_coverage(&cases, version);
    }
    ensure!(report.exists(), "the oracle wrote no report");
    let registry_ids = out_dir.join("registry_ids.txt");
    if registry_ids.exists() {
        print_registry_ids(&registry_ids)?;
    }
    summarize(&report, version, strict, mode)
}

/// `source` without the lines marked `// 26.4 only` and the blocks between `// begin 26.4 only`
/// and `// end 26.4 only`.
fn without_26_4_only(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut skipping = false;
    for line in source.lines() {
        match line.trim() {
            "// begin 26.4 only" => skipping = true,
            "// end 26.4 only" => skipping = false,
            other if skipping || other.ends_with("// 26.4 only") => {}
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Stacks with components that the official codec must have read in the sessions: the packet, the
/// place in it and the component. `packet-session` sets up each one.
const SESSION_STACKS: [(&str, &str, &str); 8] = [
    ("minecraft:set_equipment", "head", "minecraft:damage"),
    ("minecraft:set_entity_data", "item", "minecraft:damage"),
    (
        "minecraft:merchant_offers",
        "cost",
        "minecraft:potion_contents",
    ),
    (
        "minecraft:merchant_offers",
        "result",
        "minecraft:enchantments",
    ),
    (
        "minecraft:update_advancements",
        "minecraft:adventure/hero_of_the_village",
        "minecraft:banner_patterns",
    ),
    (
        "minecraft:update_advancements",
        "minecraft:adventure/voluntary_exile",
        "minecraft:banner_patterns",
    ),
    (
        "minecraft:container_set_content",
        "slot",
        "minecraft:damage",
    ),
    (
        "minecraft:container_set_content",
        "slot",
        "minecraft:custom_name",
    ),
];

/// Prints how often the sessions sent each of [`SESSION_STACKS`] and returns the missing ones.
fn missing_session_stacks(report: &Path) -> Vec<String> {
    let text = fs::read_to_string(report.with_file_name("stacks.tsv")).unwrap_or_default();
    let mut missing = Vec::new();
    println!("stacks with components in the sessions:");
    for (packet, place, component) in SESSION_STACKS {
        let start = format!("{packet}\t{place}\t{component}\t");
        let count = text
            .lines()
            .find_map(|line| line.strip_prefix(&start))
            .unwrap_or("0");
        println!("  {count:>5}  {packet} {place} {component}");
        if count == "0" {
            missing.push(format!(
                "the official codec read no {packet} with {component} ({place}) in the sessions"
            ));
        }
    }
    missing
}

/// The log line of a server that refuses to translate a packet (`plank-net`'s writer).
const DROPPED: &str = "dropping a play packet ";

/// The packets a server's log says it dropped: the packet's id and name with the reason, counted.
fn logged_drops(log: &str) -> BTreeMap<String, u64> {
    let mut drops = BTreeMap::new();
    for line in log.lines() {
        if let Some((_, drop)) = line.split_once(DROPPED) {
            *drops.entry(drop.to_owned()).or_default() += 1;
        }
    }
    drops
}

/// Proves that [`logged_drops`] sees a dropped packet: `dropped-packet` makes the real writer drop
/// one `block_update` and prints the server's log. Not part of the counts.
fn drop_control(root: &Path) -> Result<()> {
    let log = util::output(Command::new("cargo").current_dir(root).args([
        "run",
        "-p",
        "plank-testkit",
        "--example",
        "dropped-packet",
    ]))?;
    let drops = logged_drops(&log);
    let found = drops.len() == 1
        && drops
            .iter()
            .all(|(drop, count)| *count == 1 && drop.contains("(minecraft:block_update)"));
    ensure!(
        found,
        "the search for dropped packets does not work: it must find one dropped block_update in \
         this log, and found {drops:?}\n{log}"
    );
    println!("control: the search finds a packet the server drops ({drops:?})");
    Ok(())
}

/// Checks everything Plank sends to a client of `version` with that version's official codecs:
/// the packet corpus and real sessions (`packet-session`) against the server binary, which runs in
/// a process of its own with nothing but what the product installs. Fails when a packet does not
/// decode, leaves bytes over, names another entry than Plank meant, re-encodes differently or was
/// dropped by the server, and when a session does not get through.
pub fn check(frames: &Path, version: &str) -> Result<()> {
    let version = util::family_of(version);
    let root = util::workspace_root();
    drop_control(&root)?;
    // The tap folder is the parent: the corpus and the server append this version's
    // family folder themselves, so this version's frames and side files land in
    // `<frames>/<version>` without nesting the family twice.
    let base = root.join(frames);
    let frames = base.join(version);
    if frames.exists() {
        fs::remove_dir_all(&frames)?;
    }
    fs::create_dir_all(&frames)?;
    let mut problems = Vec::new();

    util::run(
        Command::new("cargo")
            .current_dir(&root)
            .args(["run", "-p", "plank-testkit", "--example", "packet-corpus"])
            .args(["--features", "packet-tap", "--", version])
            .env("PLANK_PACKET_TAP", &base),
    )?;
    util::run(Command::new("cargo").current_dir(&root).args([
        "build",
        "-p",
        "plank-server",
        "--features",
        "plank-net/packet-tap",
    ]))?;
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), |dir| root.join(dir));
    let log = frames.join("server.log");
    let session = util::run(
        Command::new("cargo")
            .current_dir(&root)
            .args(["run", "-p", "plank-testkit", "--example", "packet-session"])
            .args(["--", version])
            .arg(target.join("debug").join("plank"))
            .arg(&log)
            .env("PLANK_PACKET_TAP", &base),
    );
    if let Err(error) = session {
        problems.push(format!("the session did not get through: {error:#}"));
    }
    let started = format!(
        "Starting minecraft server version {}",
        util::release_of(version)
    );
    if !fs::read_to_string(&log)
        .unwrap_or_default()
        .contains(&started)
    {
        problems.push(format!("the server's log does not say \"{started}\""));
    }

    let report = frames.join("report").join(REPORT);
    if let Err(error) = run(
        version,
        Some(&frames),
        Some(&report),
        true,
        true,
        Mode::Check,
    ) {
        problems.push(format!("{error:#}"));
    }
    problems.extend(missing_session_stacks(&report));

    let mut dropped = 0;
    let mut out = std::io::stdout();
    for line in fs::read_to_string(frames.join("corpus.drops"))?.lines() {
        let mut fields = line.splitn(3, '\t');
        let (name, count) = (fields.next().unwrap_or(""), fields.next().unwrap_or("0"));
        dropped += count.parse::<u64>()?;
        writeln!(
            out,
            "  DROPPED (corpus): {name} x{count}: {}",
            fields.next().unwrap_or("")
        )?;
    }
    // The rest of the log line: the packet's id and name, and the reason.
    let reasons = logged_drops(&fs::read_to_string(&log).unwrap_or_default());
    for (reason, count) in &reasons {
        dropped += count;
        writeln!(out, "  DROPPED (session) x{count}: {reason}")?;
    }
    if dropped > 0 {
        problems.push(format!("{dropped} packets dropped instead of sent"));
    }
    for problem in &problems {
        writeln!(out, "packet check {version}: {problem}")?;
    }
    ensure!(
        problems.is_empty(),
        "packet check {version}: {} problems",
        problems.len()
    );
    writeln!(
        out,
        "packet check {version}: clean, a client reads every packet exactly and none was dropped"
    )?;
    Ok(())
}

/// Prints how many cases each serverbound packet of the version has, and the ones with none.
fn serverbound_coverage(cases: &Path, version: &str) -> Result<()> {
    let mut counts: BTreeMap<(String, String), u64> = BTreeMap::new();
    for line in fs::read_to_string(cases)?.lines() {
        let case: Value = serde_json::from_str(line).context("serverbound case")?;
        let key = (
            case["state"].as_str().context("state")?.to_owned(),
            case["packet"].as_str().context("packet")?.to_owned(),
        );
        *counts.entry(key).or_default() += 1;
    }
    let path = util::workspace_root()
        .join("data")
        .join(version)
        .join("packets.json");
    let packets: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
    let mut missing = 0;
    for state in ["handshake", "status", "login", "configuration", "play"] {
        let Some(serverbound) = packets[state]["serverbound"].as_object() else {
            continue;
        };
        for name in serverbound.keys() {
            let count = counts
                .get(&(state.to_owned(), name.clone()))
                .copied()
                .unwrap_or(0);
            missing += u64::from(count == 0);
            writeln!(std::io::stdout(), "{state:<13} {name:<44} {count:>5}")?;
        }
    }
    writeln!(
        std::io::stdout(),
        "serverbound: {} cases, {missing} packets without one",
        counts.values().sum::<u64>()
    )?;
    Ok(())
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
fn summarize(report: &Path, version: &str, strict: bool, mode: Mode) -> Result<()> {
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
        // The 26.3 oracle does not read status frames, and its list stays short.
        let full = version == "26.4" || mode == Mode::Check;
        let states: &[&str] = if full {
            &["status", "login", "configuration", "play"]
        } else {
            &["login", "configuration", "play"]
        };
        let shown = if full { usize::MAX } else { 20 };
        for &state in states {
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
        for key in never.iter().take(shown) {
            writeln!(
                std::io::stdout(),
                "  never: {} {} {}",
                key.0,
                key.1,
                labels.get(key).map_or("", String::as_str)
            )?;
        }
        if never.len() > shown {
            writeln!(
                std::io::stdout(),
                "  ... {} more never-exercised ids",
                never.len() - shown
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
    // The check counts encodings that only order a map differently apart.
    if strict && mode == Mode::Check && !warned.is_empty() {
        anyhow::bail!("{} packet ids re-encode differently", warned.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn without_frames_the_oracle_reads_the_folder_of_its_version() {
        let root = std::path::Path::new("workspace");
        // No --frames: the tap folder of the version's family, with 26.4.1 in the 26.4 one.
        assert_eq!(
            super::frames_dir(root, None, super::util::family_of("26.3")),
            root.join("target/packet-tap/26.3")
        );
        assert_eq!(
            super::frames_dir(root, None, super::util::family_of("26.4.1")),
            root.join("target/packet-tap/26.4")
        );
        // An explicit folder is read as it is, relative to the workspace root.
        let given = Some(std::path::Path::new("target/packet-check/26.3"));
        assert_eq!(
            super::frames_dir(root, given, super::util::family_of("26.3")),
            root.join("target/packet-check/26.3")
        );
        let absolute = std::env::current_dir()
            .unwrap()
            .join("elsewhere")
            .join("frames");
        assert_eq!(
            super::frames_dir(root, Some(&absolute), super::util::family_of("26.4")),
            absolute
        );
    }

    /// The 26.3 check runs the 26.4 program with its `26.4 only` parts left out, so the section
    /// check must not be marked as one: a mark would silently disable it for 26.3.
    #[test]
    fn the_26_3_program_keeps_the_section_check() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tools/packet-oracle/v26_4/PacketOracle.java"
        ))
        .expect("the 26.4 oracle source");
        let stripped = super::without_26_4_only(&source);
        for symbol in [
            "sectionSelfTest",
            "readSections",
            "LevelChunkSection",
            "readBiomes",
        ] {
            assert!(stripped.contains(symbol), "the 26.3 program keeps {symbol}");
        }
    }
}
