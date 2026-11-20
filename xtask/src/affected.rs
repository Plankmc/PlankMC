//! `cargo xtask affected [BASE]`: the crates, Docker suites and policy gates a diff can break.
//!
//! The changed files are the commits since `git merge-base BASE HEAD` plus the working tree
//! (staged, unstaged, and untracked files that are not ignored). A file inside a workspace
//! member's manifest directory belongs to that member; files outside the members follow the
//! rules in [`classify`], which err on the side of testing more. The crates found are closed over
//! their reverse dependencies inside the workspace (normal, dev and build edges), so every crate
//! that compiles or tests against a changed one runs its tests too.
//!
//! Work packages run only what this prints; the full suite still runs once per batch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use cargo_metadata::MetadataCommand;
use cargo_metadata::camino::Utf8PathBuf;
use clap::ValueEnum;

use crate::util;

/// The branch work packages start from: the default `BASE`.
pub const DEFAULT_BASE: &str = "feat/foundation";

/// The crate whose `docker` feature holds the differential suites.
const TESTKIT: &str = "plank-testkit";
/// The crate whose `docker` feature holds the world lab's Docker suite.
const WORLDLAB: &str = "plank-worldlab";

/// Crates that embed or read `data/<version>/`: `cargo xtask codegen` writes the `src/generated/`
/// tables of the first four from it, `plank-app`'s tests read `version.json` in place, and
/// xtask's codegen, probe and lang commands read and write it.
const DATA_READERS: &[&str] = &[
    "plank-data",
    "plank-protocol",
    "plank-items",
    "plank-game",
    "plank-app",
    "xtask",
];

/// Crates whose tests read the golden captures in `tests/fixtures/` (by path or through
/// `plank_testkit::fixtures`); xtask's `committed_fixtures_verify` checks them against
/// `MANIFEST.json`.
const FIXTURE_READERS: &[&str] = &[
    "plank-anvil",
    "plank-app",
    "plank-protocol",
    TESTKIT,
    "xtask",
];

/// Root files that configure how every crate builds, lints or runs its tests.
const WORKSPACE_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
    "deny.toml",
    "clippy.toml",
    ".clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
];

/// xtask sources that shape `cargo xtask codegen` output (tables, constants, data file names).
const CODEGEN_SOURCES: &[&str] = &[
    "xtask/src/codegen.rs",
    "xtask/src/lang.rs",
    "xtask/src/main.rs",
    "xtask/src/probe.rs",
    "xtask/src/util.rs",
];

/// The Docker suites and the commands that run them (`docs/testing.md`, "The `docker` test
/// group").
const DOCKER_SUITES: [(&str, &str); 2] = [
    (
        TESTKIT,
        "cargo nextest run -p plank-testkit --features docker \
         -E 'binary(/^differential/) | binary(paper_smoke)'",
    ),
    (
        WORLDLAB,
        "cargo nextest run -p plank-worldlab --features docker -j 1",
    ),
];

/// What `cargo xtask affected` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Print {
    /// The changed files, the affected crates and ready-to-run commands.
    Summary,
    /// Package arguments for cargo clippy, build or nextest, one per line so both
    /// `$(...)` in sh and `(...)` in PowerShell pass them as separate arguments:
    /// `--package=<name>` lines, `--workspace` when everything is affected, nothing when no
    /// crate is.
    Packages,
    /// A nextest filterset over the affected crates (`all()` when everything is affected,
    /// `none()` when no crate is).
    Filter,
    /// The crates whose Docker suite is affected, one per line (`plank-testkit`,
    /// `plank-worldlab`); nothing when neither is.
    Docker,
}

pub fn run(base: &str, print: Print) -> Result<()> {
    let (root, graph) = load_graph()?;
    let (merge_base, files) = changed_files(root.as_std_path(), base)?;
    let classified: Vec<(String, Class)> = files
        .into_iter()
        .map(|path| {
            let class = classify(&path, &graph);
            (path, class)
        })
        .collect();
    let analysis = analyse(&classified, &graph)?;
    match print {
        Print::Summary => print_summary(base, &merge_base, &classified, &analysis),
        Print::Packages => {
            for arg in analysis.package_args() {
                println!("{arg}");
            }
        }
        Print::Filter => println!("{}", analysis.filter()),
        Print::Docker => {
            for suite in analysis.docker_suites() {
                println!("{suite}");
            }
        }
    }
    Ok(())
}

// --- inputs ------------------------------------------------------------------------------------

/// Workspace members and their internal dependencies.
#[derive(Debug, Default)]
struct Graph {
    /// Member name to manifest directory, relative to the workspace root, `/`-separated.
    dirs: BTreeMap<String, String>,
    /// Member name to the members it depends on, with any dependency kind.
    deps: BTreeMap<String, BTreeSet<String>>,
}

impl Graph {
    /// The member whose manifest directory holds `path` (the deepest one if members nest).
    fn member_of(&self, path: &str) -> Option<&str> {
        self.dirs
            .iter()
            .filter(|(_, dir)| {
                !dir.is_empty()
                    && path
                        .strip_prefix(dir.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|(_, dir)| dir.len())
            .map(|(name, _)| name.as_str())
    }

    /// `seeds` plus every member that depends on one of them, directly or through others.
    fn closure<'a>(&'a self, seeds: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (name, deps) in &self.deps {
            for dep in deps {
                dependents
                    .entry(dep.as_str())
                    .or_default()
                    .push(name.as_str());
            }
        }
        let mut out = BTreeSet::new();
        let mut stack: Vec<&str> = seeds.into_iter().collect();
        while let Some(name) = stack.pop() {
            if out.insert(name.to_owned()) {
                stack.extend(dependents.get(name).into_iter().flatten().copied());
            }
        }
        out
    }
}

/// Reads the workspace graph from `cargo metadata` (no dependency resolution needed).
fn load_graph() -> Result<(Utf8PathBuf, Graph)> {
    let metadata = MetadataCommand::new()
        .no_deps()
        .exec()
        .context("running cargo metadata")?;
    let root = metadata.workspace_root.clone();
    let packages = metadata.workspace_packages();
    let names: BTreeSet<String> = packages.iter().map(|p| p.name.to_string()).collect();
    let mut graph = Graph::default();
    for package in packages {
        let name = package.name.to_string();
        let dir = package
            .manifest_path
            .parent()
            .and_then(|dir| dir.strip_prefix(&root).ok())
            .with_context(|| {
                format!("{} is outside the workspace {root}", package.manifest_path)
            })?;
        // Every kind counts: a normal or build edge changes what the dependent compiles, a dev
        // edge what its tests run. Workspace members are always path dependencies.
        let deps = package
            .dependencies
            .iter()
            .filter(|dep| dep.path.is_some() && dep.name != name && names.contains(&dep.name))
            .map(|dep| dep.name.clone())
            .collect();
        // `crates\plank-types` on Windows: compare in git's `/` form.
        graph.dirs.insert(name.clone(), normalize(dir.as_str()));
        graph.deps.insert(name, deps);
    }
    Ok((root, graph))
}

/// Runs git in `root` and returns its standard output.
fn git(root: &Path, args: &[&str]) -> Result<String> {
    util::output(Command::new("git").arg("-C").arg(root).args(args))
}

/// The merge-base of `base` and `HEAD`, and every file changed since then, relative to the
/// workspace root with `/` separators (sorted, without duplicates).
fn changed_files(root: &Path, base: &str) -> Result<(String, Vec<String>)> {
    let merge_base = git(root, &["merge-base", base, "HEAD"])
        .with_context(|| {
            format!("no merge-base between `{base}` and HEAD: pass a commit or branch as BASE")
        })?
        .trim()
        .to_owned();
    // The merge-base tree against the working tree: the commits since then plus staged and
    // unstaged edits. Renames count as a deletion and an addition so both crates are seen.
    let diff = git(
        root,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--no-color",
            "--relative",
            "-z",
            &merge_base,
            "--",
        ],
    )?;
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let files: BTreeSet<String> = diff
        .split('\0')
        .chain(untracked.split('\0'))
        .filter(|path| !path.is_empty())
        .map(normalize)
        .collect();
    Ok((merge_base, files.into_iter().collect()))
}

/// `/` separators and no leading `./` (git prints `/` on every platform; this keeps paths
/// typed with Windows separators working too).
fn normalize(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_owned()
}

// --- classification ----------------------------------------------------------------------------

/// What one changed file can break.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Class {
    /// A file of this workspace member.
    Member(String),
    /// A file outside the members that these crates' tests read (or embed), and the
    /// plank-testkit Docker suite when `docker` is set.
    Readers {
        crates: &'static [&'static str],
        docker: bool,
        why: &'static str,
    },
    /// Nothing compiles it and no test reads it.
    Nothing(&'static str),
    /// Anything may break: build configuration, or a path no rule knows.
    Everything(&'static str),
}

/// Maps a changed file (relative to the workspace root) to what it can break.
///
/// The rules for files outside the members are conservative: a path no rule names affects
/// everything. Only documentation, CI workflows and repository metadata are known to need no
/// tests; `docs/known-differences.md` is the exception, because the world lab's tests parse it.
fn classify(path: &str, graph: &Graph) -> Class {
    let path = normalize(path);
    // Inside the xtask member, but run by plank-testkit's Docker interop tests (the Java LZ4
    // vector generator): the member rule alone would miss them.
    if path.starts_with("xtask/fixtures/") {
        return Class::Readers {
            crates: &["xtask"],
            docker: true,
            why: "run by the plank-testkit Docker interop tests",
        };
    }
    if let Some(name) = graph.member_of(&path) {
        return Class::Member(name.to_owned());
    }
    if WORKSPACE_FILES.contains(&path.as_str())
        || path.starts_with(".cargo/")
        || path.starts_with(".config/")
    {
        return Class::Everything("workspace build or test configuration");
    }
    if path == ".gitattributes" {
        return Class::Everything("checkout attributes (line endings of sources and fixtures)");
    }
    if path == "docs/known-differences.md" {
        return Class::Readers {
            crates: &[WORLDLAB],
            docker: false,
            why: "the world lab's tests parse it",
        };
    }
    if path.starts_with("data/") {
        return Class::Readers {
            crates: DATA_READERS,
            docker: false,
            why: "extracted game data: embedded by codegen, read by tests",
        };
    }
    if path.starts_with("tests/fixtures/") {
        return Class::Readers {
            crates: FIXTURE_READERS,
            docker: false,
            why: "golden fixtures read by tests",
        };
    }
    if path.starts_with("docker/") {
        return Class::Readers {
            crates: &[],
            docker: true,
            why: "the Paper reference containers",
        };
    }
    if path.starts_with("docs/") {
        return Class::Nothing("documentation");
    }
    if path.starts_with(".github/") {
        return Class::Nothing("CI workflows");
    }
    if matches!(path.as_str(), "LICENSE" | ".editorconfig" | ".gitignore") {
        return Class::Nothing("repository metadata");
    }
    if path.starts_with("crates/") {
        return Class::Everything("under crates/ but in no workspace member");
    }
    if Path::new(&path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        return Class::Nothing("Markdown outside the crates");
    }
    Class::Everything("no rule for this path")
}

/// A check of the CI `policy` job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gate {
    Deny,
    CheckArch,
    Codegen,
    Fixtures,
}

impl Gate {
    const ALL: [Self; 4] = [Self::Deny, Self::CheckArch, Self::Codegen, Self::Fixtures];

    fn command(self) -> &'static str {
        match self {
            Self::Deny => "cargo deny check",
            Self::CheckArch => "cargo xtask check-arch",
            Self::Codegen => "cargo xtask codegen --check",
            Self::Fixtures => "cargo xtask fixtures verify",
        }
    }
}

/// The policy gates a changed file can fail.
fn gates(path: &str) -> impl Iterator<Item = Gate> {
    let path = normalize(path);
    let manifest = path == "Cargo.toml" || path.ends_with("/Cargo.toml");
    [
        (
            manifest || matches!(path.as_str(), "Cargo.lock" | "deny.toml"),
            Gate::Deny,
        ),
        (manifest || path == "xtask/src/arch.rs", Gate::CheckArch),
        (
            path.starts_with("data/")
                || path.contains("/src/generated/")
                || CODEGEN_SOURCES.contains(&path.as_str()),
            Gate::Codegen,
        ),
        (
            path.starts_with("tests/fixtures/") || path == "xtask/src/fixtures.rs",
            Gate::Fixtures,
        ),
    ]
    .into_iter()
    .filter_map(|(hit, gate)| hit.then_some(gate))
}

// --- verdict -----------------------------------------------------------------------------------

/// What a set of changed files can break.
#[derive(Debug, Default, PartialEq, Eq)]
struct Analysis {
    /// Set when everything is affected: the first file that said so, and why.
    everything: Option<String>,
    /// The crates a file belongs to or a rule names, before the closure.
    seeds: BTreeSet<String>,
    /// `seeds` plus their reverse dependencies (every member when everything is affected).
    crates: BTreeSet<String>,
    /// The plank-testkit differential suites (`--features docker`).
    docker_testkit: bool,
    /// The world lab's Docker suite (`--features docker`).
    docker_worldlab: bool,
    gates: BTreeSet<Gate>,
}

fn analyse(classified: &[(String, Class)], graph: &Graph) -> Result<Analysis> {
    let mut analysis = Analysis::default();
    let mut docker = false;
    for (path, class) in classified {
        analysis.gates.extend(gates(path));
        match class {
            Class::Member(name) => {
                analysis.seeds.insert(name.clone());
            }
            Class::Readers {
                crates,
                docker: runs_docker,
                ..
            } => {
                for name in *crates {
                    ensure!(
                        graph.dirs.contains_key(*name),
                        "xtask/src/affected.rs names `{name}` for {path}, but it is not a \
                         workspace member"
                    );
                    analysis.seeds.insert((*name).to_owned());
                }
                docker |= runs_docker;
            }
            Class::Nothing(_) => {}
            Class::Everything(why) => {
                if analysis.everything.is_none() {
                    analysis.everything = Some(format!("{path}: {why}"));
                }
            }
        }
    }
    if analysis.everything.is_some() {
        analysis.crates = graph.dirs.keys().cloned().collect();
        analysis.docker_testkit = true;
        analysis.docker_worldlab = true;
        analysis.gates = Gate::ALL.into();
    } else {
        analysis.crates = graph.closure(analysis.seeds.iter().map(String::as_str));
        analysis.docker_testkit = docker || analysis.crates.contains(TESTKIT);
        analysis.docker_worldlab = analysis.crates.contains(WORLDLAB);
    }
    Ok(analysis)
}

impl Analysis {
    fn is_empty(&self) -> bool {
        self.everything.is_none()
            && self.crates.is_empty()
            && !self.docker_testkit
            && self.gates.is_empty()
    }

    /// One argument per affected crate (`--package=<name>`), `--workspace`, or nothing.
    fn package_args(&self) -> Vec<String> {
        if self.everything.is_some() {
            return vec!["--workspace".to_owned()];
        }
        self.crates
            .iter()
            .map(|name| format!("--package={name}"))
            .collect()
    }

    /// The same selection for a command line typed by hand: `-p a -p b`, or `--workspace`.
    fn packages(&self) -> String {
        if self.everything.is_some() {
            return "--workspace".to_owned();
        }
        let flags: Vec<String> = self
            .crates
            .iter()
            .map(|name| format!("-p {name}"))
            .collect();
        flags.join(" ")
    }

    /// A nextest filterset selecting exactly the tests of the affected crates.
    fn filter(&self) -> String {
        if self.everything.is_some() {
            return "all()".to_owned();
        }
        if self.crates.is_empty() {
            return "none()".to_owned();
        }
        let sets: Vec<String> = self
            .crates
            .iter()
            .map(|name| format!("package({name})"))
            .collect();
        sets.join(" | ")
    }

    fn docker_suites(&self) -> Vec<&'static str> {
        let mut suites = Vec::new();
        if self.docker_testkit {
            suites.push(TESTKIT);
        }
        if self.docker_worldlab {
            suites.push(WORLDLAB);
        }
        suites
    }

    /// `--features` for clippy so the Docker test code of the affected crates is linted too.
    fn docker_features(&self) -> String {
        let features: Vec<String> = [TESTKIT, WORLDLAB]
            .into_iter()
            .filter(|name| self.crates.contains(*name))
            .map(|name| format!("{name}/docker"))
            .collect();
        if features.is_empty() {
            String::new()
        } else {
            format!(" --features {}", features.join(","))
        }
    }
}

fn describe(class: &Class) -> String {
    match class {
        Class::Member(name) => name.clone(),
        Class::Readers {
            crates,
            docker,
            why,
        } => {
            let mut parts = crates.to_vec();
            if *docker {
                parts.push("plank-testkit Docker suite");
            }
            format!("{} ({why})", parts.join(", "))
        }
        Class::Nothing(why) => format!("no tests ({why})"),
        Class::Everything(why) => format!("everything ({why})"),
    }
}

fn files(count: usize) -> String {
    if count == 1 {
        "1 file".to_owned()
    } else {
        format!("{count} files")
    }
}

fn print_summary(base: &str, merge_base: &str, classified: &[(String, Class)], a: &Analysis) {
    let short = merge_base.get(..10).unwrap_or(merge_base);
    println!(
        "Changes since {base} (merge-base {short}) plus the working tree: {}",
        files(classified.len())
    );
    // One line per member, then one per rule; a long list of paths shrinks to a count.
    let mut groups: BTreeMap<(bool, String), Vec<&str>> = BTreeMap::new();
    for (path, class) in classified {
        let key = (!matches!(class, Class::Member(_)), describe(class));
        groups.entry(key).or_default().push(path);
    }
    for ((_, label), paths) in groups {
        if paths.len() <= 3 {
            println!("  {label}: {}", paths.join(", "));
        } else {
            println!("  {label}: {}", files(paths.len()));
        }
    }
    println!();

    if a.is_empty() {
        println!("Nothing to test.");
        return;
    }
    if let Some(why) = &a.everything {
        println!("Everything is affected ({why}).");
    } else if a.crates.is_empty() {
        println!("No crate is affected.");
    } else {
        let seeds: Vec<&str> = a.seeds.iter().map(String::as_str).collect();
        let dependents: Vec<&str> = a
            .crates
            .iter()
            .filter(|name| !a.seeds.contains(*name))
            .map(String::as_str)
            .collect();
        println!("Affected crates ({}):", a.crates.len());
        println!("  changed or reading the changes: {}", seeds.join(", "));
        if !dependents.is_empty() {
            println!("  depending on them: {}", dependents.join(", "));
        }
    }
    if !a.crates.is_empty() {
        let packages = a.packages();
        println!();
        println!(
            "  cargo clippy {packages} --all-targets{} -- -D warnings",
            a.docker_features()
        );
        println!("  cargo nextest run {packages}");
        println!("  nextest filterset: {}", a.filter());
    }

    println!();
    let suites = a.docker_suites();
    if suites.is_empty() {
        println!("Docker suites: not affected.");
    } else {
        println!("Docker suites (one container at a time):");
        for (name, command) in DOCKER_SUITES {
            if suites.contains(&name) {
                println!("  {command}");
            }
        }
    }
    if !a.gates.is_empty() {
        println!();
        println!("Policy gates:");
        for gate in &a.gates {
            println!("  {}", gate.command());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small workspace shaped like Plank's (names matter: the rules name real crates).
    fn fake() -> Graph {
        let mut graph = Graph::default();
        let mut add = |name: &str, dir: &str, deps: &[&str]| {
            graph.dirs.insert(name.to_owned(), dir.to_owned());
            graph.deps.insert(
                name.to_owned(),
                deps.iter().map(|d| (*d).to_owned()).collect(),
            );
        };
        add("plank-types", "crates/plank-types", &[]);
        add("plank-data", "crates/plank-data", &["plank-types"]);
        // plank-items is a dev-dependency of the real plank-protocol: edges of every kind count.
        add(
            "plank-protocol",
            "crates/plank-protocol",
            &["plank-types", "plank-items"],
        );
        add("plank-items", "crates/plank-items", &["plank-data"]);
        add("plank-game", "crates/plank-game", &["plank-items"]);
        add("plank-world", "crates/plank-world", &["plank-types"]);
        add("plank-anvil", "crates/plank-anvil", &["plank-world"]);
        add(
            "plank-app",
            "crates/plank-app",
            &["plank-protocol", "plank-game", "plank-anvil"],
        );
        add("plank-server", "crates/plank-server", &["plank-app"]);
        add("plank-testkit", "crates/plank-testkit", &["plank-server"]);
        add(
            "plank-worldlab",
            "crates/plank-worldlab",
            &["plank-testkit"],
        );
        add("xtask", "xtask", &[]);
        graph
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn analyse_paths(paths: &[&str]) -> Analysis {
        let graph = fake();
        let classified: Vec<(String, Class)> = paths
            .iter()
            .map(|p| (normalize(p), classify(p, &graph)))
            .collect();
        analyse(&classified, &graph).unwrap()
    }

    #[test]
    fn member_files_map_by_manifest_directory() {
        let graph = fake();
        let member = |name: &str| Class::Member(name.to_owned());
        assert_eq!(
            classify("crates/plank-types/src/lib.rs", &graph),
            member("plank-types")
        );
        // A directory name that is a prefix of another's must not capture it.
        assert_eq!(
            classify("crates/plank-worldlab/src/main.rs", &graph),
            member("plank-worldlab")
        );
        assert_eq!(
            classify("crates/plank-world/benches/light.rs", &graph),
            member("plank-world")
        );
        // Windows separators.
        assert_eq!(
            classify(r"crates\plank-anvil\tests\common\mod.rs", &graph),
            member("plank-anvil")
        );
        assert_eq!(classify("./xtask/src/main.rs", &graph), member("xtask"));
        // Markdown inside a crate is that crate's (READMEs can hold doctests).
        assert_eq!(
            classify("crates/plank-worldlab/README.md", &graph),
            member("plank-worldlab")
        );
    }

    #[test]
    fn nested_members_map_to_the_deepest_one() {
        let mut graph = fake();
        graph.dirs.insert(
            "plank-app-fuzz".to_owned(),
            "crates/plank-app/fuzz".to_owned(),
        );
        assert_eq!(
            graph.member_of("crates/plank-app/fuzz/src/main.rs"),
            Some("plank-app-fuzz")
        );
        assert_eq!(
            graph.member_of("crates/plank-app/src/lib.rs"),
            Some("plank-app")
        );
        assert_eq!(graph.member_of("crates/plank-app"), None);
    }

    #[test]
    fn files_outside_members_follow_the_rules() {
        let graph = fake();
        let kind = |path: &str| match classify(path, &graph) {
            Class::Member(_) => "member",
            Class::Readers { docker: true, .. } => "readers+docker",
            Class::Readers { .. } => "readers",
            Class::Nothing(_) => "nothing",
            Class::Everything(_) => "everything",
        };
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            ".config/nextest.toml",
            "deny.toml",
            "clippy.toml",
            "rustfmt.toml",
            ".gitattributes",
            "crates/plank-gone/src/lib.rs",
            "tests/other/thing.bin",
            "scripts/run.sh",
        ] {
            assert_eq!(kind(path), "everything", "{path}");
        }
        for path in [
            "docs/roadmap.md",
            "docs/adr/0001-hexagonal.md",
            "docs/diagram.svg",
            "README.md",
            "CONTRIBUTING.md",
            "THIRD_PARTY_NOTICES.md",
            "LICENSE",
            ".gitignore",
            ".editorconfig",
            ".github/workflows/ci.yml",
        ] {
            assert_eq!(kind(path), "nothing", "{path}");
        }
        for path in [
            "data/26.3/tags.json",
            "tests/fixtures/26.3/m7/set_slot.bin",
            "tests/fixtures/26.3/README.md",
            "docs/known-differences.md",
        ] {
            assert_eq!(kind(path), "readers", "{path}");
        }
        for path in ["docker/paper/compose.yml", "xtask/fixtures/Lz4Gen.java"] {
            assert_eq!(kind(path), "readers+docker", "{path}");
        }
        assert_eq!(kind("xtask/probe/DataProbe.java"), "member");
    }

    #[test]
    fn closure_follows_reverse_edges_of_every_kind() {
        let graph = fake();
        assert_eq!(
            graph.closure(["plank-world"]),
            set(&[
                "plank-world",
                "plank-anvil",
                "plank-app",
                "plank-server",
                "plank-testkit",
                "plank-worldlab",
            ])
        );
        assert!(graph.closure(["plank-items"]).contains("plank-protocol"));
        assert_eq!(graph.closure(["xtask"]), set(&["xtask"]));
        assert_eq!(graph.closure(["plank-worldlab"]), set(&["plank-worldlab"]));
        let all_but_xtask: BTreeSet<String> = graph
            .dirs
            .keys()
            .filter(|n| *n != "xtask")
            .cloned()
            .collect();
        assert_eq!(graph.closure(["plank-types"]), all_but_xtask);
        assert_eq!(graph.closure([]), BTreeSet::new());
    }

    #[test]
    fn closure_terminates_on_cycles() {
        // Dev-dependency cycles are legal (a crate's tests using a crate that depends on it).
        let mut graph = Graph::default();
        graph.deps.insert("a".to_owned(), set(&["b"]));
        graph.deps.insert("b".to_owned(), set(&["a"]));
        graph.deps.insert("c".to_owned(), set(&["b"]));
        assert_eq!(graph.closure(["a"]), set(&["a", "b", "c"]));
    }

    #[test]
    fn documentation_only_needs_nothing() {
        let analysis = analyse_paths(&["docs/roadmap.md", "README.md", ".github/workflows/ci.yml"]);
        assert!(analysis.is_empty());
        assert!(analysis.package_args().is_empty());
        assert_eq!(analysis.packages(), "");
        assert_eq!(analysis.filter(), "none()");
        assert!(analysis.docker_suites().is_empty());
        assert_eq!(analyse_paths(&[]), Analysis::default());
    }

    #[test]
    fn a_crate_change_runs_its_dependents_and_their_docker_suites() {
        let analysis = analyse_paths(&["crates/plank-world/src/light.rs", "docs/testing.md"]);
        assert_eq!(analysis.seeds, set(&["plank-world"]));
        assert_eq!(
            analysis.packages(),
            "-p plank-anvil -p plank-app -p plank-server -p plank-testkit -p plank-world \
             -p plank-worldlab"
        );
        assert_eq!(
            analysis.filter(),
            "package(plank-anvil) | package(plank-app) | package(plank-server) | \
             package(plank-testkit) | package(plank-world) | package(plank-worldlab)"
        );
        assert_eq!(analysis.package_args()[0], "--package=plank-anvil");
        assert_eq!(analysis.package_args().len(), 6);
        assert_eq!(analysis.docker_suites(), [TESTKIT, WORLDLAB]);
        assert_eq!(
            analysis.docker_features(),
            " --features plank-testkit/docker,plank-worldlab/docker"
        );
        assert!(analysis.gates.is_empty());

        let leaf = analyse_paths(&["crates/plank-game/src/loot/mod.rs"]);
        assert!(leaf.crates.contains("plank-testkit"));
        assert!(!leaf.crates.contains("plank-world"));

        let xtask = analyse_paths(&["xtask/src/affected.rs"]);
        assert_eq!(xtask.packages(), "-p xtask");
        assert_eq!(xtask.package_args(), ["--package=xtask"]);
        assert_eq!(xtask.filter(), "package(xtask)");
        assert!(xtask.docker_suites().is_empty());
        assert_eq!(xtask.docker_features(), "");
    }

    #[test]
    fn workspace_configuration_affects_everything() {
        let analysis = analyse_paths(&["docs/roadmap.md", "Cargo.lock"]);
        assert_eq!(
            analysis.everything.as_deref(),
            Some("Cargo.lock: workspace build or test configuration")
        );
        assert_eq!(analysis.packages(), "--workspace");
        assert_eq!(analysis.package_args(), ["--workspace"]);
        assert_eq!(analysis.filter(), "all()");
        assert_eq!(analysis.docker_suites(), [TESTKIT, WORLDLAB]);
        assert_eq!(analysis.gates, Gate::ALL.into());
        assert_eq!(analysis.crates.len(), fake().dirs.len());
    }

    #[test]
    fn files_outside_the_crates_seed_their_readers() {
        let docker = analyse_paths(&["docker/paper/compose.yml"]);
        assert!(docker.crates.is_empty());
        assert_eq!(docker.docker_suites(), [TESTKIT]);
        assert_eq!(docker.packages(), "");
        assert_eq!(docker.filter(), "none()");
        assert!(!docker.is_empty());

        let data = analyse_paths(&["data/26.3/recipes.json"]);
        assert_eq!(data.seeds, set(DATA_READERS));
        assert!(data.gates.contains(&Gate::Codegen));
        assert!(data.docker_testkit);

        let fixtures = analyse_paths(&["tests/fixtures/26.3/MANIFEST.json"]);
        assert_eq!(fixtures.seeds, set(FIXTURE_READERS));
        assert_eq!(fixtures.gates, [Gate::Fixtures].into());

        let known = analyse_paths(&["docs/known-differences.md"]);
        assert_eq!(known.crates, set(&[WORLDLAB]));
        assert_eq!(known.docker_suites(), [WORLDLAB]);
    }

    #[test]
    fn gates_follow_their_inputs() {
        let of = |path: &str| gates(path).collect::<BTreeSet<_>>();
        assert_eq!(
            of("crates/plank-app/Cargo.toml"),
            [Gate::Deny, Gate::CheckArch].into()
        );
        assert_eq!(of("deny.toml"), [Gate::Deny].into());
        assert_eq!(
            of("crates/plank-data/src/generated/blocks.rs"),
            [Gate::Codegen].into()
        );
        assert_eq!(of("xtask/src/main.rs"), [Gate::Codegen].into());
        assert_eq!(of("xtask/src/arch.rs"), [Gate::CheckArch].into());
        assert_eq!(of("xtask/src/fixtures.rs"), [Gate::Fixtures].into());
        assert!(of("crates/plank-app/src/lib.rs").is_empty());
    }

    /// The rules and the real workspace agree (cheap: `cargo metadata --no-deps`).
    #[test]
    fn the_real_workspace_matches_the_rules() {
        let (root, graph) = load_graph().unwrap();
        for name in DATA_READERS
            .iter()
            .chain(FIXTURE_READERS)
            .chain(&[TESTKIT, WORLDLAB, "xtask"])
        {
            assert!(graph.dirs.contains_key(*name), "{name} is not a member");
        }
        for (name, dir) in &graph.dirs {
            assert!(root.join(dir).join("Cargo.toml").is_file(), "{name}: {dir}");
            assert_eq!(
                classify(&format!("{dir}/src/lib.rs"), &graph),
                Class::Member(name.clone())
            );
        }
        assert_eq!(graph.dirs.get("xtask").map(String::as_str), Some("xtask"));
        assert_eq!(
            graph.dirs.get("plank-types").map(String::as_str),
            Some("crates/plank-types")
        );
        // The only path from plank-items to plank-protocol is a dev-dependency.
        assert!(graph.closure(["plank-items"]).contains("plank-protocol"));
        assert!(graph.closure(["plank-world"]).contains(TESTKIT));
        assert!(graph.closure([TESTKIT]).contains(WORLDLAB));
        assert_eq!(graph.closure(["xtask"]), set(&["xtask"]));
    }
}
