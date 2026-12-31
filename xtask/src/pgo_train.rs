//! `cargo xtask pgo-train`: the training run behind `dist --pgo-profile`.
//!
//! The program is built with counters (`-Cprofile-generate`) and runs, for 26.4.1 and then for
//! 26.3: a first start, chunk generation for a joining client, the hopper, observer, TNT and
//! farm loads, a world with many mobs, 10 and then 50 walking players, and a restart of that
//! world with a save. Every start ends with `stop`: a killed program writes no counts. The
//! worlds, seeds and load files are the project's own and are not those of the benchmarks'
//! measured runs. The counts are then merged into one profile.
//!
//! Linux only: the load tools read `/proc`.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;

use crate::dist::{self, Pgo, Target};
use crate::{pgo, util};

const PASSWORD: &str = "plank-pgo";
const STOP_LIMIT: Duration = Duration::from_mins(4);
/// The releases to train, each with the seed of its generated terrain.
const RELEASES: [(&str, i64); 2] = [("26.4.1", 8_675_309), ("26.3", 424_242)];
/// The load files, below `crates/plank-worldlab/scenarios`.
const LOADS: [&str; 4] = [
    "bench/load/load-hopper-chain.txt",
    "bench/load/load-observer-clocks.txt",
    "bench/load/load-tnt-field.txt",
    "pgo/farm.txt",
];
const MOB_SEED: i64 = 987_654_321;
/// The middle of the mob area, block `x z`.
const MOB_CENTER: (f64, f64) = (600.0, -904.0);
const MOBS: u32 = 1400;
/// Fewer summoned mobs than this fail the run: the world would not train what it is meant to.
const FEWEST_MOBS: usize = 1100;
const SPECIES: [&str; 24] = [
    "sheep",
    "pig",
    "spider",
    "creeper",
    "villager",
    "wolf",
    "rabbit",
    "drowned",
    "iron_golem",
    "bee",
    "horse",
    "enderman",
    "witch",
    "fox",
    "goat",
    "cow",
    "zombie",
    "skeleton",
    "slime",
    "llama",
    "pillager",
    "piglin",
    "frog",
    "squid",
];

/// The programs and folders of a training run.
struct Training {
    root: PathBuf,
    work: PathBuf,
    /// The program with counters.
    program: PathBuf,
    /// The load tool.
    lab: PathBuf,
}

/// Builds, runs and merges; writes the profile to `out`.
pub fn run(out: Option<&Path>) -> Result<()> {
    let root = util::workspace_root();
    let target = Target::host()?;
    ensure!(
        target.is_linux(),
        "the training runs only on Linux: its load tools read /proc"
    );
    // Before the long builds: the tool the run ends with.
    let profdata = profdata_tool(&target)?;
    let target_dir = target_dir(&root)?;
    let folder = target_dir.join("pgo");
    let work = folder.join("train");
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    let raw = work.join("raw");
    fs::create_dir_all(&raw)?;
    let out = out.map_or_else(|| folder.join("plank.profdata"), Path::to_path_buf);

    let commit = dist::source_commit(&root)?;
    let instrumented = folder.join("instr");
    let program = dist::build(
        &root,
        &instrumented,
        &target,
        &dist::remaps(&root, &instrumented),
        commit.as_deref(),
        Pgo::Generate(&raw),
    )?;
    let training = Training {
        lab: build_lab(&root, &folder.join("tools"))?,
        root,
        work,
        program,
    };
    for (release, seed) in RELEASES {
        training.release(release, seed)?;
    }

    merge(&profdata, &raw, &out)?;
    let data = fs::read(&out)?;
    let meta = pgo::Meta {
        rustc: pgo::rustc_version()?,
        target: target.triple().to_owned(),
        commit,
        functions: functions(&util::output(
            Command::new(&profdata).arg("show").arg(&out),
        )?)?,
        sha256: pgo::sha256_hex(&data),
    };
    fs::write(pgo::meta_path(&out), serde_json::to_string_pretty(&meta)?)?;
    println!("Wrote {}", out.display());
    println!("{} functions, sha256 {}", meta.functions, meta.sha256);
    Ok(())
}

fn target_dir(root: &Path) -> Result<PathBuf> {
    let metadata = cargo_metadata::MetadataCommand::new()
        .current_dir(root)
        .no_deps()
        .exec()
        .context("cargo metadata")?;
    Ok(metadata.target_directory.into_std_path_buf())
}

/// `llvm-profdata` of the toolchain, or the one `LLVM_PROFDATA` names.
fn profdata_tool(target: &Target) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("LLVM_PROFDATA") {
        return Ok(path.into());
    }
    let sysroot = util::output(Command::new("rustc").args(["--print", "sysroot"]))?;
    let path = Path::new(sysroot.trim())
        .join("lib/rustlib")
        .join(target.triple())
        .join("bin/llvm-profdata");
    ensure!(
        path.is_file(),
        "no {}: run `rustup component add llvm-tools`",
        path.display()
    );
    Ok(path)
}

/// The load tool; an ordinary release build without link-time optimisation, which is enough
/// for the client side.
fn build_lab(root: &Path, target_dir: &Path) -> Result<PathBuf> {
    util::run(
        Command::new("cargo")
            .current_dir(root)
            .args(["build", "--release", "--locked", "-p", "plank-worldlab"])
            .env("CARGO_TARGET_DIR", target_dir)
            .env("CARGO_PROFILE_RELEASE_LTO", "off")
            .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "16")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS"),
    )?;
    Ok(target_dir.join("release").join("worldlab"))
}

fn merge(profdata: &Path, raw: &Path, out: &Path) -> Result<()> {
    let mut counts = fs::read_dir(raw)?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    counts.sort();
    ensure!(!counts.is_empty(), "the training wrote no counts");
    if let Some(folder) = out.parent() {
        fs::create_dir_all(folder)?;
    }
    util::run(
        Command::new(profdata)
            .arg("merge")
            .arg("-o")
            .arg(out)
            .args(counts),
    )
}

/// The function count in the output of `llvm-profdata show`.
fn functions(shown: &str) -> Result<usize> {
    shown
        .lines()
        .find_map(|line| line.strip_prefix("Total functions: "))
        .context("`llvm-profdata show` names no function count")?
        .trim()
        .parse()
        .context("the function count")
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// A running program with counters.
struct Server {
    child: Child,
    game: String,
    rcon: String,
}

impl Server {
    fn pid(&self) -> String {
        self.child.id().to_string()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // After a clean stop the process is gone and this does nothing.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Training {
    fn release(&self, release: &str, seed: i64) -> Result<()> {
        let work = self.work.join(release);
        println!("== {release}: first start");
        let template = work.join("template");
        let server = self.start(&template, release, None, "")?;
        self.stop(server, &work)?;

        println!("== {release}: chunk generation");
        let dir = work.join("terrain");
        let terrain = format!(
            "level-seed={seed}\nlevel-type=minecraft\\:normal\ngenerate-structures=true\n\
             view-distance=22\n"
        );
        let server = self.start(&dir, release, Some(&template), &terrain)?;
        self.lab(
            &work,
            "terrain",
            &[
                "chunkgen",
                "view",
                "--rcon",
                &server.rcon,
                "--rcon-password",
                PASSWORD,
                "--game",
                &server.game,
                "--pid",
                &server.pid(),
                "--client-version",
                release,
                "--server",
                "plank",
                "--machine",
                "train",
                "--workload",
                "train",
                "--view-distance",
                "22",
                "--limit",
                "300",
                "--quiet",
                "5",
                "--out",
                &text(&work.join("terrain.json")),
            ],
        )?;
        self.stop(server, &work)?;

        for (number, load) in LOADS.iter().enumerate() {
            println!("== {release}: {load}");
            let name = format!("load-{number}");
            let flat = "level-seed=55\nlevel-type=minecraft\\:flat\n\
                        generate-structures=false\nview-distance=10\n";
            let server = self.start(&work.join(&name), release, Some(&template), flat)?;
            let scenario = self.root.join("crates/plank-worldlab/scenarios").join(load);
            self.lab(
                &work,
                &name,
                &[
                    "load",
                    "--scenario",
                    &text(&scenario),
                    "--rcon",
                    &server.rcon,
                    "--rcon-password",
                    PASSWORD,
                    "--pid",
                    &server.pid(),
                    "--server",
                    "plank",
                    "--machine",
                    "train",
                    "--window",
                    "100",
                    "--warmup",
                    "5",
                    "--out",
                    &text(&work.join(format!("{name}.json"))),
                ],
            )?;
            self.stop(server, &work)?;
        }
        self.mobs(release, &work, &template)
    }

    fn mobs(&self, release: &str, work: &Path, template: &Path) -> Result<()> {
        println!("== {release}: mob world");
        let dir = work.join("mobs");
        let normal = format!(
            "level-seed={MOB_SEED}\nlevel-type=minecraft\\:normal\n\
             generate-structures=true\n"
        );
        let server = self.start(
            &dir,
            release,
            Some(template),
            &format!("{normal}view-distance=8\n"),
        )?;
        self.fill_mob_world(&server, work)?;
        self.stop(server, work)?;

        for players in [10, 50] {
            println!("== {release}: {players} walking players");
            let name = format!("players-{players}");
            let bench = work.join(&name);
            copy_tree(&dir.join("world"), &bench.join("world"))?;
            let plan = serde_json::to_string_pretty(&bench_plan(players))?;
            fs::write(bench.join("bench-plan.json"), plan)?;
            let results = work.join(format!("{name}-results"));
            self.lab(
                work,
                &name,
                &[
                    "bench",
                    "run",
                    "--bench",
                    &text(&bench),
                    "--server",
                    "plank",
                    "--machine",
                    "train",
                    "--plank-bin",
                    &text(&self.program),
                    "--client-version",
                    release,
                    "--warmup",
                    "20",
                    "--windows",
                    "10",
                    "--out",
                    &text(&results),
                ],
            )?;
            let log = fs::read_to_string(results.join("work-plank/plank/stdout.log"))?;
            let joined = joined_players(&log);
            ensure!(
                joined >= players,
                "only {joined} of {players} players joined; see {}",
                results.display()
            );
        }

        println!("== {release}: restart of the saved world");
        let server = self.start(&dir, release, None, &format!("{normal}view-distance=10\n"))?;
        self.rcon(
            &server,
            work,
            "restart",
            &["gamerule spawn_mobs true".to_owned()],
        )?;
        thread::sleep(Duration::from_secs(20));
        self.rcon(&server, work, "restart", &["save-all flush".to_owned()])?;
        self.stop(server, work)
    }

    /// Summons the mobs and items with commands, away from the middle of the world.
    fn fill_mob_world(&self, server: &Server, work: &Path) -> Result<()> {
        let (x, z) = MOB_CENTER;
        let mut setup: Vec<String> = [
            "spawn_mobs false",
            "spawn_monsters false",
            "advance_time false",
            "mob_griefing false",
        ]
        .iter()
        .map(|rule| format!("gamerule {rule}"))
        .collect();
        setup.push("time set 18000".to_owned());
        setup.push("difficulty normal".to_owned());
        setup.push(format!(
            "forceload add {} {} {} {}",
            x - 96.0,
            z - 96.0,
            x + 95.0,
            z + 95.0
        ));
        self.rcon(server, work, "mob-setup", &setup)?;
        // The forced area is generated before anything is put into it.
        thread::sleep(Duration::from_secs(45));

        let commands = summon_commands();
        let mut summoned = 0;
        for (number, batch) in commands.chunks(100).enumerate() {
            // A log of its own for each batch: a log is written anew by every call.
            let replies = self.rcon(server, work, &format!("mob-summon-{number}"), batch)?;
            summoned += replies.matches(": Summoned ").count();
        }
        // The items count as summoned entities too.
        ensure!(
            summoned >= FEWEST_MOBS,
            "only {summoned} entities were summoned; see the mob-summon logs in {}",
            work.display()
        );
        self.rcon(server, work, "mob-save", &["save-all flush".to_owned()])?;
        Ok(())
    }

    fn start(
        &self,
        dir: &Path,
        release: &str,
        template: Option<&Path>,
        properties: &str,
    ) -> Result<Server> {
        fs::create_dir_all(dir)?;
        // Mojang's jar and what comes out of it are downloaded once for each release.
        if let Some(cache) = template.map(|t| t.join("cache"))
            && cache.is_dir()
            && !dir.join("cache").exists()
        {
            copy_tree(&cache, &dir.join("cache"))?;
        }
        let (game, rcon) = (free_port()?, free_port()?);
        fs::write(dir.join("eula.txt"), "eula=true\n")?;
        fs::write(dir.join("plank.toml"), "[levels]\nallow-end = false\n")?;
        fs::write(
            dir.join("server.properties"),
            format!(
                "online-mode=false\nwhite-list=false\nenforce-secure-profile=false\n\
                 server-ip=127.0.0.1\nserver-port={game}\nenable-rcon=true\n\
                 rcon.port={rcon}\nrcon.password={PASSWORD}\nlevel-name=world\n\
                 allow-nether=false\nspawn-protection=0\nallow-flight=true\n\
                 max-players=60\npause-when-empty-seconds=-1\n\
                 network-compression-threshold=256\nsimulation-distance=10\n{properties}"
            ),
        )?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("stdout.log"))?;
        let child = Command::new(&self.program)
            .arg("--dir")
            .arg(dir)
            .args(["--game-version", release, "--nogui"])
            .env_remove("LLVM_PROFILE_FILE")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .with_context(|| format!("starting {}", self.program.display()))?;
        Ok(Server {
            child,
            game: format!("127.0.0.1:{game}"),
            rcon: format!("127.0.0.1:{rcon}"),
        })
    }

    /// `stop`, and the wait for the program to end by itself.
    fn stop(&self, mut server: Server, work: &Path) -> Result<()> {
        self.rcon(&server, work, "stop", &["stop".to_owned()])?;
        let deadline = Instant::now() + STOP_LIMIT;
        loop {
            if let Some(status) = server.child.try_wait()? {
                ensure!(status.success(), "the program ended with {status}");
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "the program did not stop: its counts are lost"
            );
            thread::sleep(Duration::from_millis(250));
        }
    }

    /// Runs RCON commands, waiting for the program to accept them; returns the replies.
    fn rcon(
        &self,
        server: &Server,
        work: &Path,
        name: &str,
        commands: &[String],
    ) -> Result<String> {
        let mut args = vec![
            "chunkgen",
            "rcon",
            "--rcon",
            &server.rcon,
            "--rcon-password",
            PASSWORD,
        ];
        args.extend(commands.iter().map(String::as_str));
        self.lab(work, name, &args)
    }

    /// Runs the load tool; its output goes to `<name>.log` in `work` and is returned.
    fn lab(&self, work: &Path, name: &str, args: &[&str]) -> Result<String> {
        fs::create_dir_all(work)?;
        let path = work.join(format!("{name}.log"));
        let log = File::create(&path)?;
        let status = Command::new(&self.lab)
            .args(args)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()
            .with_context(|| format!("starting {}", self.lab.display()))?;
        let output = fs::read_to_string(&path)?;
        if !status.success() {
            let tail: Vec<&str> = output.lines().rev().take(8).collect();
            bail!(
                "the load tool failed with {status} ({name}): {}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
        }
        Ok(output)
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The distinct training players a log says joined.
fn joined_players(log: &str) -> usize {
    log.lines()
        .filter_map(|line| {
            let (before, _) = line.split_once(" joined the game")?;
            before
                .split_whitespace()
                .next_back()
                .filter(|name| name.starts_with("Train"))
        })
        .collect::<BTreeSet<_>>()
        .len()
}

/// Numbers in `0.0..1.0`, the same in every run (`SplitMix64`).
struct Placement(u64);

impl Placement {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        f64::from(u32::try_from(z >> 32).unwrap_or(0)) / 4_294_967_296.0
    }

    /// A column at most `reach` blocks from the middle of the mob area.
    fn column(&mut self, reach: f64) -> (f64, f64) {
        let x = MOB_CENTER.0 + reach * (2.0 * self.next() - 1.0);
        let z = MOB_CENTER.1 + reach * (2.0 * self.next() - 1.0);
        (x, z)
    }
}

fn summon_commands() -> Vec<String> {
    let mut placement = Placement(777);
    let mut command = |reach: f64, what: &str| {
        let (x, z) = placement.column(reach);
        format!(
            "execute positioned {x:.1} 0 {z:.1} positioned over motion_blocking_no_leaves \
             run summon minecraft:{what}"
        )
    };
    let mut commands: Vec<String> = SPECIES
        .iter()
        .cycle()
        .take(usize::try_from(MOBS).unwrap_or(0))
        .map(|species| command(90.0, &format!("{species} ~ ~ ~")))
        .collect();
    commands.extend((0..60).map(|_| {
        command(
            60.0,
            "item ~ ~1 ~ {Item:{id:\"minecraft:cobblestone\",count:3}}",
        )
    }));
    commands
}

/// The plan of a `bench run` with walking players and the mobs the world already holds.
fn bench_plan(players: usize) -> serde_json::Value {
    let count = u32::try_from(players).unwrap_or(0);
    let columns: u32 = if count <= 10 { 5 } else { 10 };
    let items = [
        "minecraft:wheat",
        "minecraft:carrot",
        "minecraft:wheat_seeds",
    ];
    let (x, z) = MOB_CENTER;
    let bots: Vec<_> = (0..count)
        .map(|i| {
            let column = f64::from(i % columns) * (240.0 / f64::from(columns));
            let row = f64::from(i / columns) * 35.0;
            json!({
                "name": format!("Train{i:02}"),
                "stand": [x - 119.5 + column, 140.0, z - 69.5 + row],
                "item": items[usize::try_from(i % 3).unwrap_or(0)],
                "direction": [1.0, 0.0],
            })
        })
        .collect();
    let settings = [
        "gamerule spawn_mobs true",
        "gamerule spawn_monsters true",
        "gamerule advance_time true",
        "gamerule advance_weather true",
        "gamerule random_tick_speed 3",
        "gamerule mob_griefing true",
        "time set 17000",
        "difficulty normal",
    ];
    json!({
        "scenario": {
            "name": "pgo-train", "seed": MOB_SEED, "placement_seed": 5,
            "center": [600, -904], "radius": 8, "bots": count, "grid": 5, "spacing": 30,
            "walk_length": 24.0, "walk_speed": 0.15, "wanderers": 0,
            "wander_species": ["minecraft:sheep"], "wander_min": 12.0, "pathers_per_bot": 0,
            "pather_kinds": [["minecraft:sheep", "minecraft:wheat"]], "pather_ring": [3.0, 7.0],
            "view_distance": 8, "simulation_distance": 6, "memory": "2G",
            "warmup": 20, "windows": 10, "settings": settings,
        },
        "spawn": [600, 140, -904],
        "bots": bots,
        "mobs": [],
        "land_share": 0.0,
    })
}

#[cfg(test)]
mod tests;
