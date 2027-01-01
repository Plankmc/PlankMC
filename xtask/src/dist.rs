//! `cargo xtask dist`: builds the `plank` program and packs it for a release.
//!
//! The archive holds one top folder with the program, `LICENSE`, `THIRD_PARTY_NOTICES.md`, the
//! licence texts of every crate linked into the program, the copyright notices of the Rust
//! standard library, a `README.txt` (from `packaging/README.txt`) and a `plank.example.toml`
//! (from `packaging/plank.example.toml`). Two runs over the same
//! program give the same archive: the entries are sorted and carry fixed times.
//!
//! The program must not name the machine that built it: build paths are remapped, and the
//! finished program is searched for them.
//!
//! The program names the commit it is built from (see [`source_commit`]).
//!
//! With `--pgo-profile` the program is optimised with a training profile (see [`crate::pgo`]);
//! without it nothing changes.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail, ensure};
use sha2::{Digest, Sha256};

use crate::{pgo, util};

/// The package whose program is published.
const PACKAGE: &str = "plank-server";
/// The reviewed licence texts for crates that ship none, one `<name>-<version>.txt` each.
const REVIEWED_TEXTS: &str = "packaging/license-texts";

/// The systems an archive can be made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// Linux with glibc: a `.tar.gz`.
    Linux,
    /// Windows with MSVC: a `.zip`.
    Windows,
}

/// What a build does with a training profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pgo<'a> {
    /// No profile: the release build.
    Off,
    /// The training build: every run of the program writes its counts into the folder.
    Generate(&'a Path),
    /// Optimised with the profile file, which holds this many functions.
    Use(&'a Path, usize),
}

/// The host this command builds for.
#[derive(Debug)]
pub struct Target {
    triple: String,
    arch: String,
    system: System,
}

impl Target {
    pub fn triple(&self) -> &str {
        &self.triple
    }

    pub fn is_linux(&self) -> bool {
        self.system == System::Linux
    }

    fn from_triple(triple: &str) -> Result<Self> {
        let (arch, rest) = triple
            .split_once('-')
            .with_context(|| format!("unexpected target triple {triple}"))?;
        let system = match rest {
            "unknown-linux-gnu" => System::Linux,
            "pc-windows-msvc" => System::Windows,
            _ => bail!("no release archive is defined for {triple}"),
        };
        Ok(Self {
            triple: triple.to_owned(),
            arch: arch.to_owned(),
            system,
        })
    }

    /// The host of the toolchain, from `rustc -vV`.
    pub fn host() -> Result<Self> {
        let text = util::output(Command::new("rustc").arg("-vV"))?;
        let triple = text
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .context("`rustc -vV` names no host")?;
        Self::from_triple(triple.trim())
    }

    pub fn program(&self) -> &'static str {
        match self.system {
            System::Linux => "plank",
            System::Windows => "plank.exe",
        }
    }

    /// The name of the top folder, and of the archive without its extension.
    fn folder(&self, version: &str) -> String {
        let system = match self.system {
            System::Linux => "linux",
            System::Windows => "windows",
        };
        format!("plank-{version}-{system}-{}", self.arch)
    }

    fn archive(&self, version: &str) -> String {
        let extension = match self.system {
            System::Linux => "tar.gz",
            System::Windows => "zip",
        };
        format!("{}.{extension}", self.folder(version))
    }
}

/// One file of the archive.
#[derive(Debug)]
pub struct Entry {
    name: String,
    data: Vec<u8>,
    executable: bool,
}

/// A directory of the build machine, and what the program says instead.
#[derive(Debug)]
pub struct Remap {
    from: PathBuf,
    to: &'static str,
}

/// Builds the program and writes the archive and `SHA256SUMS.txt` into `out`.
pub fn run(out: Option<&Path>, tag: Option<&str>, pgo_profile: Option<&Path>) -> Result<()> {
    let root = util::workspace_root();
    let metadata = cargo_metadata::MetadataCommand::new()
        .current_dir(&root)
        .other_options(vec!["--locked".to_owned()])
        .exec()
        .context("cargo metadata")?;
    let version = metadata
        .packages
        .iter()
        .find(|package| package.name.as_str() == PACKAGE)
        .with_context(|| format!("no package {PACKAGE}"))?
        .version
        .to_string();
    if let Some(tag) = tag {
        check_tag(tag, &version)?;
    }
    let target = Target::host()?;
    let target_dir = metadata.target_directory.clone().into_std_path_buf();
    let commit = source_commit(&root)?;

    let Built {
        program,
        remaps,
        profile,
    } = build_release(&root, &target_dir, &target, commit.as_deref(), pgo_profile)?;
    let data = fs::read(&program).with_context(|| format!("reading {}", program.display()))?;
    check_paths(&data, &remaps, target.system)?;
    let requirement = match target.system {
        System::Linux => {
            let glibc = highest_glibc(&data)?;
            println!("The program asks for GLIBC {glibc} or newer");
            format!(
                "Linux ({}) with the GNU C library (glibc) {glibc} or newer.",
                target.arch
            )
        }
        System::Windows => {
            check_no_vc_runtime(&data)?;
            println!("The program asks for no Visual C++ runtime");
            format!(
                "64-bit Windows ({}). No Visual C++ runtime has to be installed.",
                target.arch
            )
        }
    };

    let crates = linked_crates(&root, &metadata, &target)?;
    println!("{} third-party crates are linked in", crates.len());
    let licences = licence_document(&crates, &root.join(REVIEWED_TEXTS), &target.triple)?;
    let mut readme = readme(
        &fs::read_to_string(root.join("packaging/README.txt"))?,
        &version,
        &requirement,
        target.program(),
    )?;
    if let Some(meta) = &profile {
        readme.push_str(&pgo_note(meta));
    }

    let read = |path: &Path| fs::read(path).with_context(|| format!("reading {}", path.display()));
    let entries = vec![
        Entry {
            name: target.program().to_owned(),
            data,
            executable: true,
        },
        text_entry("LICENSE", read(&root.join("LICENSE"))?),
        text_entry(
            "plank.example.toml",
            read(&root.join("packaging/plank.example.toml"))?,
        ),
        text_entry("README.txt", crlf(&readme, target.system).into_bytes()),
        text_entry(
            "THIRD_PARTY_NOTICES.md",
            read(&root.join("THIRD_PARTY_NOTICES.md"))?,
        ),
        text_entry("THIRD_PARTY_LICENSES.txt", licences.into_bytes()),
        text_entry("RUST-LIBRARY-COPYRIGHT.html", read(&rust_copyright()?)?),
    ];
    check_names(&entries, target.program())?;

    let out = out.map_or_else(|| target_dir.join("dist"), Path::to_path_buf);
    fs::create_dir_all(&out)?;
    let archive = out.join(target.archive(&version));
    for entry in &entries {
        println!("{:>12} bytes  {}", entry.data.len(), entry.name);
    }
    write_archive(&archive, &target.folder(&version), entries, target.system)?;
    let sums = write_sums(&out, &version)?;
    println!("Wrote {}", archive.display());
    print!("{sums}");
    if let Some(meta) = &profile {
        println!("PGO build, profile sha256 {}", meta.sha256);
    }
    Ok(())
}

/// The finished program, the build directories it must not name, and the profile it was
/// built with.
struct Built {
    program: PathBuf,
    remaps: Vec<Remap>,
    profile: Option<pgo::Meta>,
}

/// The release build, with the training profile at `pgo_profile` if one is given.
fn build_release(
    root: &Path,
    target_dir: &Path,
    target: &Target,
    commit: Option<&str>,
    pgo_profile: Option<&Path>,
) -> Result<Built> {
    let profile = pgo_profile
        .map(|path| stage_profile(path, target_dir, target))
        .transpose()?;
    // A build with a profile has its own build directory, so it never mixes with others.
    let build_dir = match profile {
        Some(_) => target_dir.join("pgo").join("use"),
        None => target_dir.to_path_buf(),
    };
    let remaps = remaps(root, &build_dir);
    let pgo_use = profile
        .as_ref()
        .map_or(Pgo::Off, |(path, meta)| Pgo::Use(path, meta.functions));
    let program = build(root, &build_dir, target, &remaps, commit, pgo_use)?;
    Ok(Built {
        program,
        remaps,
        profile: profile.map(|(_, meta)| meta),
    })
}

/// Checks the profile and copies it into the build directory under its own checksum: the
/// compiler flags then name the content, so a changed profile rebuilds everything, and the
/// place the profile came from does not reach the build.
fn stage_profile(path: &Path, target_dir: &Path, target: &Target) -> Result<(PathBuf, pgo::Meta)> {
    let (data, meta) = pgo::load(path, &pgo::rustc_version()?, &target.triple)?;
    let folder = target_dir.join("pgo").join("use");
    fs::create_dir_all(&folder)?;
    let staged = folder.join(format!("{}.profdata", meta.sha256));
    fs::write(&staged, data)?;
    println!(
        "PGO: profile sha256 {}, trained at commit {}",
        meta.sha256,
        meta.commit.as_deref().unwrap_or("unknown")
    );
    Ok((staged, meta))
}

/// The end of `README.txt` in an archive built with a profile.
fn pgo_note(meta: &pgo::Meta) -> String {
    format!(
        "\n\nBuild\n-----\n\nThis program was optimised with a training profile (PGO).\n\
         Profile SHA-256: {}\nProfile trained at commit: {}\n",
        meta.sha256,
        meta.commit.as_deref().unwrap_or("unknown")
    )
}

/// A release tag is `v` and the version of `Cargo.toml`.
fn check_tag(tag: &str, version: &str) -> Result<()> {
    ensure!(
        tag == format!("v{version}"),
        "the tag {tag} does not match the version {version} in Cargo.toml (expected v{version})"
    );
    Ok(())
}

/// The commit of the checkout in `root`, for the program to name. A source archive has no
/// checkout: the commit is then what `PLANK_COMMIT` says, and none without it.
pub fn source_commit(root: &Path) -> Result<Option<String>> {
    // Without this test, git would answer for a repository around the unpacked sources.
    if !root.join(".git").exists() {
        let named = std::env::var("PLANK_COMMIT").ok();
        return Ok(named.filter(|commit| !commit.is_empty()));
    }
    let git = |args: &[&str]| util::output(Command::new("git").current_dir(root).args(args));
    let head = git(&["rev-parse", "HEAD"]).context("the commit of the checkout")?;
    let changes = git(&["status", "--porcelain", "--untracked-files=normal"])?;
    Ok(Some(commit_name(&head, &changes)))
}

/// Nine hex digits, whatever the depth of the clone, and `-dirty` when the working tree holds
/// changes that are not committed.
fn commit_name(head: &str, changes: &str) -> String {
    let mut name: String = head.trim().chars().take(9).collect();
    if !changes.trim().is_empty() {
        name.push_str("-dirty");
    }
    name
}

/// The user folders of this machine. Windows names its own in `USERPROFILE`, which `cargo`
/// uses, and a shell may set `HOME` to another one.
fn homes() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = ["USERPROFILE", "HOME"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    homes.dedup();
    homes
}

/// The build directories to hide, shortest first: the compiler applies the last match, so the
/// most specific one wins.
pub fn remaps(root: &Path, target_dir: &Path) -> Vec<Remap> {
    let homes = homes();
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| homes.first().map(|home| home.join(".cargo")));
    let mut remaps = vec![
        Remap {
            from: root.to_path_buf(),
            to: "/plank",
        },
        Remap {
            from: target_dir.to_path_buf(),
            to: "/plank/target",
        },
    ];
    remaps.extend(cargo_home.map(|from| Remap { from, to: "/cargo" }));
    remaps.extend(homes.into_iter().map(|from| Remap {
        from,
        to: "/build-home",
    }));
    // A file system root is no build directory, and remapping it would rewrite every path.
    remaps.retain(|remap| remap.from.parent().is_some());
    remaps.sort_by_key(|remap| remap.from.as_os_str().len());
    remaps
}

/// The compiler flags of a build.
fn rustflags(system: System, remaps: &[Remap], pgo: Pgo<'_>) -> Vec<OsString> {
    let mut rustflags: Vec<OsString> = Vec::new();
    for remap in remaps {
        let mut flag = OsString::from("--remap-path-prefix=");
        flag.push(&remap.from);
        flag.push("=");
        flag.push(remap.to);
        rustflags.push(flag);
    }
    match system {
        // The C runtime is linked in, and the program records no directory of its `.pdb`.
        System::Windows => rustflags.extend(
            [
                "-Ctarget-feature=+crt-static",
                "-Clink-arg=/PDBALTPATH:%_PDB%",
            ]
            .map(OsString::from),
        ),
        System::Linux => {}
    }
    let profile = |option: &str, path: &Path| {
        let mut flag = OsString::from(option);
        flag.push(path);
        flag
    };
    match pgo {
        Pgo::Off => {}
        Pgo::Generate(folder) => rustflags.push(profile("-Cprofile-generate=", folder)),
        Pgo::Use(file, _) => {
            rustflags.push(profile("-Cprofile-use=", file));
            // Names every function the profile has no record for.
            rustflags.push("-Cllvm-args=-pgo-warn-missing-function".into());
        }
    }
    rustflags
}

/// `cargo build --release --locked` with the remapped paths; the path of the program.
pub fn build(
    root: &Path,
    target_dir: &Path,
    target: &Target,
    remaps: &[Remap],
    commit: Option<&str>,
    pgo: Pgo<'_>,
) -> Result<PathBuf> {
    let rustflags = rustflags(target.system, remaps, pgo);
    let mut command = Command::new("cargo");
    command
        .current_dir(root)
        .args(["build", "--release", "--locked", "-p", PACKAGE, "--target"])
        .arg(&target.triple)
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags.join("\u{1f}".as_ref()));
    if pgo != Pgo::Off {
        command.env("CARGO_TARGET_DIR", target_dir);
    }
    match commit {
        Some(commit) => command.env("PLANK_COMMIT", commit),
        None => command.env_remove("PLANK_COMMIT"),
    };
    if target.system == System::Linux {
        // The C and assembly sources of dependencies record their directories too. GCC before
        // 12 does not hand `-ffile-prefix-map` on to the assembler, but it does hand on
        // `-fdebug-prefix-map`, so both are given (Ubuntu 22.04 has GCC 11).
        let flags: Vec<String> = remaps
            .iter()
            .flat_map(|remap| {
                ["-ffile-prefix-map", "-fdebug-prefix-map"].map(|option| {
                    shell_quoted(&format!("{option}={}={}", remap.from.display(), remap.to))
                })
            })
            .collect();
        // The flags are quoted, so that a directory with a space stays one flag.
        command.env("CC_SHELL_ESCAPED_FLAGS", "1").env(
            format!("CFLAGS_{}", target.triple.replace('-', "_")),
            flags.join(" "),
        );
    }
    match pgo {
        Pgo::Use(_, functions) => run_counting(&mut command, functions)?,
        Pgo::Off | Pgo::Generate(_) => util::run(&mut command)?,
    }
    Ok(target_dir
        .join(&target.triple)
        .join("release")
        .join(target.program()))
}

/// Runs the build with a profile: passes its messages on, except the warnings about functions
/// without a record, and fails when those are too many (see [`pgo::check_unmatched`]).
fn run_counting(command: &mut Command, functions: usize) -> Result<()> {
    // Without colour codes, so that the names are read as they are.
    command
        .env("CARGO_TERM_COLOR", "never")
        .stderr(Stdio::piped());
    let mut child = command.spawn().context("failed to start cargo")?;
    let messages = child.stderr.take().context("cargo has no error output")?;
    let mut unmatched = BTreeSet::new();
    for line in BufReader::new(messages).split(b'\n') {
        let line = String::from_utf8_lossy(&line?).into_owned();
        match pgo::unmatched_function(&line) {
            Some(function) => {
                unmatched.insert(function.to_owned());
            }
            None => eprintln!("{line}"),
        }
    }
    let status = child.wait()?;
    ensure!(
        status.success(),
        "the build with the profile failed with {status}"
    );
    pgo::check_unmatched(&unmatched, functions)
}

/// `text` as one word of a POSIX shell.
fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The first place of `needle` in `haystack`; ASCII case is ignored when `fold` is set.
fn find(haystack: &[u8], needle: &[u8], fold: bool) -> Option<usize> {
    let same = |a: &u8, b: &u8| a == b || (fold && a.eq_ignore_ascii_case(b));
    let (first, rest) = needle.split_first()?;
    let last_start = haystack.len().checked_sub(needle.len())?;
    let mut from = 0;
    while from <= last_start {
        let at = from
            + haystack[from..=last_start]
                .iter()
                .position(|b| same(b, first))?;
        if haystack[at + 1..].iter().zip(rest).all(|(a, b)| same(a, b)) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// Fails when the program still names a build directory.
fn check_paths(program: &[u8], remaps: &[Remap], system: System) -> Result<()> {
    let windows = system == System::Windows;
    let mut found = Vec::new();
    for remap in remaps {
        let native = remap.from.to_string_lossy().into_owned();
        let mut spellings = BTreeSet::from([native.clone()]);
        if windows {
            spellings.insert(native.replace('\\', "/"));
        }
        for spelling in spellings {
            if let Some(at) = find(program, spelling.as_bytes(), windows) {
                let end = program[at..]
                    .iter()
                    .take(160)
                    .position(|b| !b.is_ascii_graphic() && *b != b' ')
                    .map_or(program.len().min(at + 160), |n| at + n);
                found.push(format!(
                    "{spelling} (at byte {at}: {})",
                    String::from_utf8_lossy(&program[at..end])
                ));
            }
        }
    }
    ensure!(
        found.is_empty(),
        "the program names directories of this machine:\n{}",
        found.join("\n")
    );
    println!(
        "The program names none of the {} build directories",
        remaps.len()
    );
    Ok(())
}

/// Fails when the program loads a DLL of the Visual C++ redistributable.
fn check_no_vc_runtime(program: &[u8]) -> Result<()> {
    for dll in ["vcruntime", "msvcp", "msvcr1"] {
        for suffix in ["0.dll", "0_1.dll", "0d.dll"] {
            let name = format!("{dll}{}{suffix}", if dll == "msvcr1" { "" } else { "14" });
            ensure!(
                find(program, name.as_bytes(), true).is_none(),
                "the program asks for {name}: the C runtime is not linked in"
            );
        }
    }
    Ok(())
}

fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    let bytes = data.get(at..at + 2).context("truncated ELF file")?;
    Ok(u16::from_le_bytes(bytes.try_into()?))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).context("truncated ELF file")?;
    Ok(u32::from_le_bytes(bytes.try_into()?))
}

fn usize_at(data: &[u8], at: usize) -> Result<usize> {
    let bytes = data.get(at..at + 8).context("truncated ELF file")?;
    Ok(usize::try_from(u64::from_le_bytes(bytes.try_into()?))?)
}

/// The highest `GLIBC_x.y` in the version needs (`SHT_GNU_verneed`) of a 64-bit little-endian
/// ELF file.
fn highest_glibc(elf: &[u8]) -> Result<String> {
    const SHT_GNU_VERNEED: u32 = 0x6fff_fffe;
    ensure!(
        elf.starts_with(b"\x7fELF\x02\x01"),
        "not a 64-bit little-endian ELF file"
    );
    let headers = usize_at(elf, 0x28)?;
    let header_size = usize::from(u16_at(elf, 0x3a)?);
    let count = usize::from(u16_at(elf, 0x3c)?);
    let header = |index: usize| headers + index * header_size;
    let mut highest: Option<(Vec<u32>, String)> = None;
    for section in 0..count {
        let at = header(section);
        if u32_at(elf, at + 4)? != SHT_GNU_VERNEED {
            continue;
        }
        let strings = usize_at(elf, header(usize::try_from(u32_at(elf, at + 40)?)?) + 24)?;
        let mut need = usize_at(elf, at + 24)?;
        for _ in 0..u32_at(elf, at + 44)? {
            let mut aux = need + usize::try_from(u32_at(elf, need + 8)?)?;
            for _ in 0..u16_at(elf, need + 2)? {
                let name_at = strings + usize::try_from(u32_at(elf, aux + 8)?)?;
                let tail = elf.get(name_at..).context("truncated ELF file")?;
                let name = tail.split(|b| *b == 0).next().unwrap_or_default();
                if let Some(version) = std::str::from_utf8(name)?.strip_prefix("GLIBC_") {
                    // `GLIBC_PRIVATE` and `GLIBC_ABI_*` are no release numbers.
                    let numbers: Result<Vec<u32>, _> = version.split('.').map(str::parse).collect();
                    if let Ok(numbers) = numbers
                        && highest.as_ref().is_none_or(|(best, _)| numbers > *best)
                    {
                        highest = Some((numbers, version.to_owned()));
                    }
                }
                aux += usize::try_from(u32_at(elf, aux + 12)?)?;
            }
            need += usize::try_from(u32_at(elf, need + 12)?)?;
        }
    }
    highest
        .map(|(_, version)| version)
        .context("the program names no glibc version")
}

/// A third-party crate linked into the program.
#[derive(Debug)]
struct Linked {
    name: String,
    version: String,
    licence: String,
    directory: PathBuf,
    licence_file: Option<PathBuf>,
}

/// The crates linked into the program for `target`: normal dependencies of the server, without
/// build dependencies and without procedural macros (they run in the compiler).
fn linked_crates(
    root: &Path,
    metadata: &cargo_metadata::Metadata,
    target: &Target,
) -> Result<Vec<Linked>> {
    let tree = util::output(Command::new("cargo").current_dir(root).args([
        "tree",
        "--locked",
        "-p",
        PACKAGE,
        "--edges",
        "normal,no-proc-macro",
        "--target",
        &target.triple,
        "--prefix",
        "none",
        "--format",
        "{p}",
    ]))?;
    let linked: BTreeSet<(&str, &str)> = tree
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?, words.next()?.strip_prefix('v')?))
        })
        .collect();
    let packages: BTreeMap<(String, String), &cargo_metadata::Package> = metadata
        .packages
        .iter()
        .map(|p| ((p.name.to_string(), p.version.to_string()), p))
        .collect();
    let mut crates = Vec::new();
    for (name, version) in linked {
        let package = packages
            .get(&(name.to_owned(), version.to_owned()))
            .with_context(|| format!("{name} {version} is not in `cargo metadata`"))?;
        // The workspace's own crates are covered by LICENSE and THIRD_PARTY_NOTICES.md.
        if package.source.is_none() {
            continue;
        }
        let directory = package
            .manifest_path
            .parent()
            .context("a manifest has a directory")?
            .as_std_path()
            .to_path_buf();
        crates.push(Linked {
            name: name.to_owned(),
            version: version.to_owned(),
            licence: package
                .license
                .clone()
                .unwrap_or_else(|| "see the text".to_owned()),
            licence_file: package
                .license_file
                .as_ref()
                .map(|file| directory.join(file.as_std_path())),
            directory,
        });
    }
    ensure!(!crates.is_empty(), "no linked crate was found");
    Ok(crates)
}

fn is_licence_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    Path::new(&name).extension().is_none_or(|e| e != "rs")
        && [
            "license",
            "licence",
            "copying",
            "copyright",
            "notice",
            "unlicense",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// A folder that holds nothing but licence texts, under whatever names.
fn is_licence_folder(name: &str) -> bool {
    ["licenses", ".licenses", "licences"]
        .iter()
        .any(|folder| name.eq_ignore_ascii_case(folder))
}

fn is_source_code(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["rs", "c", "h", "cc", "cpp", "hpp", "s", "asm", "py"]
            .iter()
            .any(|code| extension.eq_ignore_ascii_case(code))
    })
}

/// The licence files anywhere in a crate, so that bundled C sources keep theirs: every file
/// named like one, and every file in a licence folder.
fn licence_files(directory: &Path, all: bool, found: &mut BTreeSet<PathBuf>) -> Result<()> {
    for entry in
        fs::read_dir(directory).with_context(|| format!("reading {}", directory.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            licence_files(&path, all || is_licence_folder(&name), found)?;
        } else if is_licence_name(&name) || (all && !is_source_code(&path)) {
            found.insert(path);
        }
    }
    Ok(())
}

/// Every linked crate with its licence texts; fails and names the crates that have none.
fn licence_document(crates: &[Linked], reviewed: &Path, triple: &str) -> Result<String> {
    let mut document = format!(
        "Third-party crates linked into this build of Plank ({triple}).\n\
         Plank itself: see LICENSE and THIRD_PARTY_NOTICES.md.\n"
    );
    let mut missing = Vec::new();
    for linked in crates {
        let mut files = BTreeSet::new();
        licence_files(&linked.directory, false, &mut files)?;
        files.extend(linked.licence_file.clone());
        let mut texts: Vec<(String, PathBuf)> = files
            .into_iter()
            .map(|path| {
                let name = path.strip_prefix(&linked.directory).unwrap_or(&path);
                (name.to_string_lossy().replace('\\', "/"), path)
            })
            .collect();
        texts.sort();
        // A reviewed text completes what a crate ships, so it is added in every case.
        let file = format!("{}-{}.txt", linked.name, linked.version);
        let path = reviewed.join(&file);
        if path.is_file() {
            texts.push((file, path));
        }
        if texts.is_empty() {
            missing.push(format!("{} {}", linked.name, linked.version));
            continue;
        }
        let rule = "=".repeat(78);
        write!(
            document,
            "\n{rule}\n{} {}\nLicence: {}\n{rule}\n",
            linked.name, linked.version, linked.licence
        )?;
        for (name, path) in texts {
            let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
            ensure!(
                !text.trim().is_empty(),
                "the licence text {name} of {} {} is empty",
                linked.name,
                linked.version
            );
            write!(document, "\n--- {name} ---\n\n{}\n", text.trim_end())?;
        }
    }
    if !missing.is_empty() {
        return Err(anyhow!(
            "no licence text for: {}. Add a reviewed text as {}/<name>-<version>.txt",
            missing.join(", "),
            REVIEWED_TEXTS
        ));
    }
    Ok(document)
}

/// The notices of the standard library, which ships with the toolchain.
fn rust_copyright() -> Result<PathBuf> {
    let sysroot = util::output(Command::new("rustc").args(["--print", "sysroot"]))?;
    let path = Path::new(sysroot.trim()).join("share/doc/rust/COPYRIGHT-library.html");
    ensure!(path.is_file(), "the toolchain has no {}", path.display());
    Ok(path)
}

/// Fills `packaging/README.txt`.
fn readme(template: &str, version: &str, requirement: &str, program: &str) -> Result<String> {
    let run = if Path::new(program).extension().is_some_and(|e| e == "exe") {
        r".\plank.exe"
    } else {
        "./plank"
    };
    let text = template
        .replace("\r\n", "\n")
        .replace("{version}", version)
        .replace("{requirement}", requirement)
        .replace("{run}", run);
    ensure!(
        !text.contains(['{', '}']),
        "packaging/README.txt has an unfilled placeholder"
    );
    Ok(text)
}

fn crlf(text: &str, system: System) -> String {
    match system {
        System::Linux => text.to_owned(),
        System::Windows => text.replace('\n', "\r\n"),
    }
}

fn text_entry(name: &str, data: Vec<u8>) -> Entry {
    Entry {
        name: name.to_owned(),
        data,
        executable: false,
    }
}

/// The archive holds exactly the expected files, so nothing of Mojang's can slip in.
fn check_names(entries: &[Entry], program: &str) -> Result<()> {
    let names: BTreeSet<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    let expected = BTreeSet::from([
        program,
        "LICENSE",
        "plank.example.toml",
        "README.txt",
        "THIRD_PARTY_NOTICES.md",
        "THIRD_PARTY_LICENSES.txt",
        "RUST-LIBRARY-COPYRIGHT.html",
    ]);
    ensure!(
        names == expected && entries.len() == expected.len(),
        "the archive would hold {names:?}, expected {expected:?}"
    );
    Ok(())
}

/// Writes the entries under `folder`, sorted by name, with fixed times and owners.
fn write_archive(path: &Path, folder: &str, mut entries: Vec<Entry>, system: System) -> Result<()> {
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    match system {
        System::Linux => {
            let gzip = flate2::GzBuilder::new().write(file, flate2::Compression::best());
            let mut tar = tar::Builder::new(gzip);
            for entry in entries {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(u64::try_from(entry.data.len())?);
                header.set_mode(if entry.executable { 0o755 } else { 0o644 });
                header.set_mtime(0);
                header.set_uid(0);
                header.set_gid(0);
                tar.append_data(
                    &mut header,
                    format!("{folder}/{}", entry.name),
                    entry.data.as_slice(),
                )?;
            }
            tar.into_inner()?.finish()?;
        }
        System::Windows => {
            let mut zip = zip::ZipWriter::new(file);
            for entry in entries {
                let options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .last_modified_time(zip::DateTime::default())
                    .unix_permissions(if entry.executable { 0o755 } else { 0o644 });
                zip.start_file(format!("{folder}/{}", entry.name), options)?;
                zip.write_all(&entry.data)?;
            }
            zip.finish()?;
        }
    }
    Ok(())
}

/// Writes `SHA256SUMS.txt` for the archives of `version` in `out`, and returns its text.
fn write_sums(out: &Path, version: &str) -> Result<String> {
    let prefix = format!("plank-{version}-");
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(out)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let archive =
            name.ends_with(".tar.gz") || Path::new(&name).extension().is_some_and(|e| e == "zip");
        if name.starts_with(&prefix) && archive {
            names.insert(name);
        }
    }
    let mut sums = String::new();
    for name in names {
        let digest = Sha256::digest(fs::read(out.join(&name))?);
        for byte in digest {
            write!(sums, "{byte:02x}")?;
        }
        writeln!(sums, "  {name}")?;
    }
    fs::write(out.join("SHA256SUMS.txt"), &sums)?;
    Ok(sums)
}

#[cfg(test)]
mod tests;
