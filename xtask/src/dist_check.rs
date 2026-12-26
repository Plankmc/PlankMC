//! `cargo xtask dist-check`: unpacks a release archive and starts the program in it, as a new
//! user does: the start that stops at the EULA, the start that accepts it, `stop` on the
//! console, one more start on the folder the first one made, and a start in a new folder that
//! accepts with `--eula true`. The program has to name the version and the commit of this
//! checkout, in `--version` and in the first lines of a start.
//!
//! The starts that accept the Minecraft EULA, in folders under `target/dist-check`, download
//! Mojang's server jar.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use crate::{dist, util};

/// The download of the jar and a new world.
const START_LIMIT: Duration = Duration::from_mins(15);
const STOP_LIMIT: Duration = Duration::from_mins(5);

/// Unpacks `archive` into `target/dist-check` and starts the program.
pub fn run(archive: &Path) -> Result<()> {
    let work = util::workspace_root().join("target").join("dist-check");
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    fs::create_dir_all(&work)?;
    unpack(archive, &work)?;
    let folder = single_folder(&work)?;
    let program = folder.join(if cfg!(windows) { "plank.exe" } else { "plank" });
    ensure!(program.is_file(), "no {} in the archive", program.display());
    ensure!(
        folder.join("plank.example.toml").is_file(),
        "no plank.example.toml in the archive"
    );

    let product = product(dist::source_commit(&util::workspace_root())?.as_deref());
    let shown = util::output(Command::new(&program).arg("--version"))?;
    ensure!(
        shown.trim_end() == product,
        "--version says `{shown}`, not `{product}`"
    );

    println!("== First start: the EULA is not accepted");
    let mut server = Server::start(&program, &folder, &[])?;
    let console = server.wait_exit(STOP_LIMIT)?;
    check_start_lines(&console, &product).context("on the console")?;
    let log = fs::read_to_string(folder.join("logs").join("latest.log")).context("no log")?;
    let log: Vec<String> = log.lines().map(str::to_owned).collect();
    check_start_lines(&log, &product).context("in logs/latest.log")?;
    let eula = fs::read_to_string(folder.join("eula.txt")).context("no eula.txt was written")?;
    ensure!(eula.contains("eula=false"), "eula.txt: {eula}");
    ensure!(
        !folder.join("cache").exists(),
        "something was downloaded before the EULA was accepted"
    );

    fs::write(folder.join("eula.txt"), "eula=true\n")?;
    let port = TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port()
        .to_string();
    for start in ["Second start: the EULA is accepted", "Third start"] {
        println!("== {start}");
        let mut server = Server::start(&program, &folder, &["--port", &port])?;
        server.wait_line("Done (", START_LIMIT)?;
        server.say("stop")?;
        server.wait_exit(STOP_LIMIT)?;
    }

    println!("== A new folder: the EULA is accepted by --eula true");
    let fresh = work.join("eula-option");
    fs::create_dir(&fresh)?;
    let mut server = Server::start(&program, &fresh, &["--eula", "true", "--port", &port])?;
    server.wait_line("Done (", START_LIMIT)?;
    server.say("stop")?;
    server.wait_exit(STOP_LIMIT)?;
    let eula = fs::read_to_string(fresh.join("eula.txt")).context("no eula.txt was written")?;
    ensure!(eula.contains("eula=true"), "eula.txt: {eula}");
    println!("The program in {} starts and stops", archive.display());
    Ok(())
}

/// How the program names itself; `xtask` and the program share the workspace's version.
fn product(commit: Option<&str>) -> String {
    let version = env!("CARGO_PKG_VERSION");
    match commit {
        Some(commit) => format!("Plank {version} ({commit})"),
        None => format!("Plank {version}"),
    }
}

/// The first line of a start names the system, the second the product.
fn check_start_lines(lines: &[String], product: &str) -> Result<()> {
    let message = |at: usize| {
        lines
            .get(at)
            .and_then(|line| line.split_once("]: "))
            .map_or("", |(_, message)| message)
    };
    ensure!(
        message(0).starts_with("Running on "),
        "the first line does not name the system: {:?}",
        lines.first()
    );
    ensure!(
        message(1).starts_with(&format!("Loading {product} for Minecraft ")),
        "the second line does not name {product}: {:?}",
        lines.get(1)
    );
    Ok(())
}

fn unpack(archive: &Path, into: &Path) -> Result<()> {
    let file = File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    if archive.extension().is_some_and(|e| e == "zip") {
        zip::ZipArchive::new(file)?.extract(into)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(into)?;
    }
    Ok(())
}

fn single_folder(work: &Path) -> Result<PathBuf> {
    let entries = fs::read_dir(work)?.collect::<std::io::Result<Vec<_>>>()?;
    match entries.as_slice() {
        [folder] if folder.path().is_dir() => Ok(folder.path()),
        _ => bail!("the archive must hold one top folder"),
    }
}

/// A started program; it is killed when a step fails.
struct Server {
    child: Child,
    lines: Receiver<String>,
}

impl Server {
    fn start(program: &Path, folder: &Path, args: &[&str]) -> Result<Self> {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(folder)
            // The variables accept or refuse the EULA without the file.
            .env_remove("com.mojang.eula.agree")
            .env_remove("EULA")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("starting {}", program.display()))?;
        let (sender, lines) = mpsc::channel();
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|p| Box::new(p) as _),
            child.stderr.take().map(|p| Box::new(p) as _),
        ];
        for pipe in pipes.into_iter().flatten() {
            let sender = sender.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    println!("  | {line}");
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        Ok(Self { child, lines })
    }

    /// Waits for an output line that contains `text`.
    fn wait_line(&mut self, text: &str, limit: Duration) -> Result<()> {
        let deadline = Instant::now() + limit;
        loop {
            match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) if line.contains(text) => return Ok(()),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => bail!("no `{text}` after {limit:?}"),
                Err(RecvTimeoutError::Disconnected) => {
                    bail!("the program ended before `{text}`: {}", self.child.wait()?)
                }
            }
        }
    }

    fn say(&mut self, line: &str) -> Result<()> {
        let stdin = self.child.stdin.as_mut().context("no console")?;
        writeln!(stdin, "{line}")?;
        stdin.flush()?;
        Ok(())
    }

    /// Waits for a successful exit; the output lines nothing has waited for yet.
    fn wait_exit(&mut self, limit: Duration) -> Result<Vec<String>> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait()? {
                // The readers end with the pipes; what they still print belongs to this start.
                let mut rest = Vec::new();
                while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(5)) {
                    rest.push(line);
                }
                ensure!(status.success(), "the program ended with {status}");
                return Ok(rest);
            }
            ensure!(
                Instant::now() < deadline,
                "the program did not end within {limit:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Both fail only when the program has already ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_two_lines_must_name_the_system_and_the_product() {
        let lines = |texts: &[&str]| -> Vec<String> {
            texts
                .iter()
                .map(|text| format!("[10:00:00 INFO]: {text}"))
                .collect()
        };
        let product = product(Some("abc123def"));
        let loading = format!("Loading {product} for Minecraft 26.3");
        check_start_lines(&lines(&["Running on Linux (x86_64)", &loading]), &product).unwrap();
        for wrong in [
            lines(&[&loading, "Running on Linux (x86_64)"]),
            lines(&["Running on Linux (x86_64)"]),
            lines(&[
                "Running on Linux (x86_64)",
                "Loading Plank 0 for Minecraft 26.3",
            ]),
        ] {
            assert!(check_start_lines(&wrong, &product).is_err(), "{wrong:?}");
        }
    }
}
