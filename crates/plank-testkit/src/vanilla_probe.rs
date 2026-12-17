//! Runs Plank's own Java probes (`xtask/probe/*.java`) against the official server runtime.
//!
//! The official server jar is a bundler: the real server jar and every library are entries in
//! it. They are extracted once under the cached runtime folder, then the probe source and the
//! server run in an `eclipse-temurin:25-jdk` container. The probe is our code; it only calls
//! the game's public API and never embeds any of its source.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use plank_data::GameVersion;

use crate::fixtures::workspace_root;
use crate::vanilla;

/// The JDK image the probes run in (the server targets Java 25).
const JDK_IMAGE: &str = "eclipse-temurin:25-jdk";

/// How long a probe may run before the test fails and names it.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// The extracted official runtime: the inner server jar and its libraries.
#[derive(Debug)]
pub struct VanillaRuntime {
    dir: PathBuf,
    inner: PathBuf,
    libraries: PathBuf,
}

impl VanillaRuntime {
    /// Extracts (once) the inner server jar and libraries of `version`.
    pub fn ensure(version: GameVersion) -> Result<Self> {
        let (dir, jar) = vanilla::runtime(version);
        let inner = extract_inner_jar(&dir, &jar, version)?;
        let libraries = extract_libraries(&dir, &jar)?;
        Ok(Self {
            dir,
            inner,
            libraries,
        })
    }

    /// The container classpath: `/work/inner/...` and every `/work/libraries/...` jar.
    fn container_classpath(&self) -> Result<String> {
        let inner = self
            .inner
            .strip_prefix(&self.dir)
            .context("the inner jar is under the runtime folder")?;
        let mut entries = vec![format!("/work/{}", inner.display())];
        collect_jars(&self.libraries, &mut |path| {
            let relative = path.strip_prefix(&self.libraries).unwrap_or(path);
            entries.push(format!("/work/libraries/{}", relative.display()));
        })?;
        Ok(entries.join(":"))
    }
}

/// A folder mounted into the probe container: `(host path, container path, read only)`.
pub type Mount<'a> = (&'a Path, &'a str, bool);

/// Runs `source` (a file name under `xtask/probe`) in the JDK container for `version`.
///
/// `mounts` are extra folders (the world, an output folder); `args` are the probe's arguments.
/// The runtime and the probe sources are mounted read-only; the working directory is `/out`,
/// which the caller mounts read-write.
pub fn run_probe(
    version: GameVersion,
    source: &str,
    mounts: &[Mount<'_>],
    args: &[&str],
) -> Result<()> {
    let runtime = VanillaRuntime::ensure(version)?;
    let classpath = runtime.container_classpath()?;
    let probe_dir = workspace_root().join("xtask").join("probe");
    ensure!(
        probe_dir.join(source).is_file(),
        "{} does not exist",
        probe_dir.join(source).display()
    );
    let name = format!("plank-probe-{}", std::process::id());
    let mut docker = Command::new("docker");
    docker.args(["run", "--rm"]);
    // Run as the calling user so the output is not owned by root.
    #[cfg(unix)]
    {
        let uid = std::process::Command::new("id").arg("-u").output()?.stdout;
        let gid = std::process::Command::new("id").arg("-g").output()?.stdout;
        docker.arg("--user").arg(format!(
            "{}:{}",
            String::from_utf8_lossy(&uid).trim(),
            String::from_utf8_lossy(&gid).trim()
        ));
    }
    docker
        .arg("-v")
        .arg(mount(&runtime.dir, "/work", true))
        .arg("-v")
        .arg(mount(&probe_dir, "/probe", true));
    for (host, container, read_only) in mounts {
        docker.arg("-v").arg(mount(host, container, *read_only));
    }
    docker.args(["--name", &name, "--memory", "2g"]);
    docker
        .args(["-w", "/out", JDK_IMAGE, "java", "-cp"])
        .arg(classpath)
        .arg(format!("/probe/{source}"));
    for arg in args {
        docker.arg(*arg);
    }
    // Never wait forever, and never block on an unread pipe: both streams go to files,
    // which are read when the probe ends. The container has a name so a timeout can remove
    // it (killing the docker client does not stop the container).
    let log_dir = mounts
        .iter()
        .find(|(_, container, read_only)| !*read_only && *container == "/out")
        .map(|(host, _, _)| host.to_path_buf())
        .unwrap_or_else(std::env::temp_dir);
    let stdout_path = log_dir.join("probe.stdout.log");
    let stderr_path = log_dir.join("probe.stderr.log");
    let stdout_file = std::fs::File::create(&stdout_path)?;
    let stderr_file = std::fs::File::create(&stderr_path)?;
    let mut child = docker
        .stdout(stdout_file)
        .stderr(stderr_file)
        .spawn()
        .context("starting the probe container")?;
    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "the probe failed ({status}):\n{}\n{}",
                fs::read_to_string(&stdout_path).unwrap_or_default(),
                fs::read_to_string(&stderr_path).unwrap_or_default()
            );
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = Command::new("docker").args(["rm", "-f", &name]).status();
            bail!(
                "the probe {source} did not finish within {PROBE_TIMEOUT:?}; it waited for the \
                 JDK container {name} to run it (its log is in {})",
                stdout_path.display()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    println!("{}", fs::read_to_string(&stdout_path).unwrap_or_default());
    Ok(())
}

/// A docker volume argument, with `:ro` for read-only.
fn mount(host: &Path, container: &str, read_only: bool) -> String {
    let suffix = if read_only { ":ro" } else { "" };
    format!("{}:{container}{suffix}", host.display())
}

/// Extracts the real server jar from the bundler jar, once.
fn extract_inner_jar(dir: &Path, jar: &str, version: GameVersion) -> Result<PathBuf> {
    let inner_dir = dir.join("inner");
    fs::create_dir_all(&inner_dir)?;
    let name = format!("server-{}.jar", version.name());
    let inner = inner_dir.join(&name);
    if !inner.exists() {
        let bytes = read_jar_entry(
            &dir.join(jar),
            &format!("META-INF/versions/{}/{name}", version.name()),
        )?;
        // Several test processes share this cache: write aside, then rename; a rename that
        // loses the race leaves the winner's copy.
        let temp = inner_dir.join(format!(".{name}.{}.tmp", std::process::id()));
        fs::write(&temp, bytes)?;
        match fs::rename(&temp, &inner) {
            Ok(()) => {}
            Err(_) if inner.exists() => {
                let _ = fs::remove_file(&temp);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(inner)
}

/// Extracts the libraries bundled in the server jar into `<dir>/libraries`, once.
fn extract_libraries(dir: &Path, jar: &str) -> Result<PathBuf> {
    let libraries = dir.join("libraries");
    let marker = libraries.join(".complete");
    if marker.exists() {
        return Ok(libraries);
    }
    // Several test processes share this cache: extract aside and rename; never remove a
    // folder another process is reading.
    let temp = dir.join(format!(".libraries-{}", std::process::id()));
    if temp.exists() {
        fs::remove_dir_all(&temp)?;
    }
    fs::create_dir_all(&temp)?;
    let mut archive = zip::ZipArchive::new(fs::File::open(dir.join(jar))?)?;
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
            .is_some_and(|extension| extension.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        let mut entry = archive.by_name(&name)?;
        let target = temp.join(rest);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        fs::write(&target, bytes)?;
        count += 1;
    }
    ensure!(count > 0, "{jar} bundles no libraries");
    fs::write(temp.join(".complete"), format!("{count} libraries\n"))?;
    match fs::rename(&temp, &libraries) {
        Ok(()) => {}
        Err(_) if marker.exists() => {
            let _ = fs::remove_dir_all(&temp);
        }
        Err(error) => return Err(error.into()),
    }
    Ok(libraries)
}

fn read_jar_entry(jar: &Path, name: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(jar)?)?;
    let mut entry = archive
        .by_name(name)
        .with_context(|| format!("{name} not found in {}", jar.display()))?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Calls `f` for every `.jar` under `root`, sorted.
fn collect_jars(root: &Path, f: &mut impl FnMut(&Path)) -> Result<()> {
    let mut paths = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "jar") {
                out.push(path);
            }
        }
    }
    walk(root, &mut paths);
    paths.sort();
    ensure!(!paths.is_empty(), "no libraries under {}", root.display());
    for path in paths {
        f(&path);
    }
    Ok(())
}
