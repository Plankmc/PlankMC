//! Interop with the Java libraries Paper uses (M3 W4-C, design §7.4 "Interop"): `LZ4Block`
//! streams Plank writes decode with lz4-java, and Plank's session lock conflicts with a Java
//! `FileChannel.tryLock` holder.
//!
//! Run with `cargo nextest run -p plank-testkit --features docker --test docker --profile docker
//! -E 'test(/^differential_interop::/)'`.
//! lz4-java comes from the Paper runtime cache (copied from `plank-paper-reference`, read only).

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Result, ensure};
use plank_anvil::{RegionCompression, inspect, lz4block_compress};
use plank_server::WorldConfig;
use plank_testkit::fixtures::workspace_root;
use plank_testkit::harness::{TempWorld, reference_settings, reference_world, start_plank_in};
use plank_testkit::paper::{RuntimeCache, docker, docker_cp_out};
use plank_types::ChunkPos;

const JDK_IMAGE: &str = "eclipse-temurin:25-jdk";
const LZ4_JAR: &str = "libraries/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar";
const OVERWORLD_REGIONS: &str = "dimensions/minecraft/overworld/region";

/// Decodes each stream with lz4-java (`Lz4Gen.java decode`) and returns the decoded bytes.
fn decode_with_lz4_java(streams: &[(&str, Vec<u8>)]) -> Vec<Vec<u8>> {
    let cache = RuntimeCache::ensure().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("work");
    fs::create_dir_all(work.join("in")).unwrap();
    fs::create_dir_all(work.join("out")).unwrap();
    fs::copy(
        workspace_root().join("xtask/fixtures/Lz4Gen.java"),
        work.join("Lz4Gen.java"),
    )
    .unwrap();
    fs::copy(cache.file(LZ4_JAR), work.join("lz4-java-1.10.1.jar")).unwrap();
    let mut script = String::from("set -e\n");
    for (name, bytes) in streams {
        fs::write(work.join("in").join(format!("{name}.lz4b")), bytes).unwrap();
        writeln!(
            script,
            "java -cp lz4-java-1.10.1.jar Lz4Gen.java decode in/{name}.lz4b out/{name}.bin\n"
        )
        .unwrap();
    }
    fs::write(work.join("decode.sh"), script).unwrap();
    let name = format!("plank-interop-{}", std::process::id());
    let id = docker([
        "create",
        "--name",
        name.as_str(),
        "--label",
        "plank.throwaway=1",
        "-w",
        "/work",
        JDK_IMAGE,
        "sh",
        "decode.sh",
    ])
    .unwrap()
    .trim()
    .to_owned();
    let result = (|| -> Result<()> {
        let source = work.join(".").to_string_lossy().into_owned();
        docker(["cp".to_owned(), source, format!("{id}:/work")])?;
        let out = docker(["start", "-a", id.as_str()])?;
        let code = docker(["inspect", "--format", "{{.State.ExitCode}}", id.as_str()])?;
        ensure!(
            code.trim() == "0",
            "lz4-java decode exited with {code}: {out}"
        );
        docker_cp_out(&id, "/work/out", &temp.path().join("decoded"))?;
        Ok(())
    })();
    docker(["rm", "-f", "-v", id.as_str()]).unwrap();
    result.unwrap();
    streams
        .iter()
        .map(|(name, _)| fs::read(temp.path().join("decoded").join(format!("{name}.bin"))).unwrap())
        .collect()
}

#[test]
fn lz4_records_decode_with_lz4_java() {
    // A world written with LZ4Block records (pregeneration radius 1: 9 chunks).
    let world = TempWorld::empty().unwrap();
    let config = WorldConfig {
        compression: RegionCompression::Lz4,
        pregen_radius: 1,
        pregen_threads: 1,
        ..reference_world(Path::new("unused"))
    };
    let world = start_plank_in(world, reference_settings(), config, None)
        .unwrap()
        .shutdown();
    let regions = world.path().join(OVERWORLD_REGIONS);
    let origin = ChunkPos::new(0, 0);
    let record = inspect::read_raw_record(&regions, origin).unwrap().unwrap();
    assert_eq!(record.compression, 4, "the record is LZ4Block");
    let plank_bytes = inspect::read_chunk_bytes(&regions, origin)
        .unwrap()
        .unwrap();
    // Plank's own parse of the same bytes succeeds.
    assert!(inspect::read_chunk_nbt(&regions, origin).unwrap().is_some());

    // An incompressible payload forces RAW (0x16) blocks.
    let mut state: u32 = 0x1234_5678;
    let noise: Vec<u8> = (0..150_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect();
    let raw_stream = lz4block_compress(&noise);

    let decoded = decode_with_lz4_java(&[("chunk", record.bytes), ("raw", raw_stream)]);
    assert_eq!(
        decoded[0], plank_bytes,
        "lz4-java decodes Plank's chunk record"
    );
    assert_eq!(decoded[1], noise, "lz4-java decodes Plank's RAW blocks");
}

/// A Java process holding `session.lock` with `FileChannel.tryLock` and Plank's lock exclude
/// each other. Linux only: bind mounts from Docker Desktop on Windows do not propagate locks.
#[cfg(target_os = "linux")]
#[test]
fn session_lock_conflicts_with_java() {
    use plank_anvil::{LockError, SessionLock};
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    const HOLDER: &str = r#"
import java.nio.channels.FileChannel;
import java.nio.file.*;
public class Holder {
  public static void main(String[] a) throws Exception {
    Path p = Path.of("/world/session.lock");
    try (FileChannel c = FileChannel.open(p, StandardOpenOption.CREATE, StandardOpenOption.WRITE)) {
      var lock = c.tryLock();
      if (a[0].equals("probe")) { System.out.println(lock == null ? "LOCKED" : "FREE"); return; }
      System.out.println(lock == null ? "LOCKED" : "HOLDING");
      Thread.sleep(Long.parseLong(a[1]));
    }
  }
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    fs::create_dir_all(&world).unwrap();
    // The lock file exists before Java opens it, owned by this user: created by the container
    // it would belong to the container's root, and where the tests run as another user
    // Plank's read-write open would fail with EACCES instead of meeting the lock.
    fs::write(world.join("session.lock"), b"").unwrap();
    fs::write(dir.path().join("Holder.java"), HOLDER).unwrap();
    let mount_world = format!("{}:/world", world.display());
    let mount_src = format!("{}:/src", dir.path().display());
    let holder_name = format!("plank-lock-holder-{}", std::process::id());
    let java = |name: &str, args: &[&str]| {
        let mut cmd = Command::new("docker");
        cmd.args(["run", "--rm", "--label", "plank.throwaway=1", "--name"])
            .arg(name)
            .arg("-v")
            .arg(&mount_world)
            .args(["-v"])
            .arg(&mount_src)
            .args([JDK_IMAGE, "java", "/src/Holder.java"])
            .args(args);
        cmd
    };

    // Java holds the lock: Plank must see AlreadyLocked. Plank tries only once Java said it
    // holds the lock: trying earlier (in a loop) could hold the lock itself just when Java
    // tries, and Java would then give up and exit.
    let mut holder = java(&holder_name, &["hold", "30000"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(holder.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
    });
    // The first start may pull the image and compile the source.
    let said = rx.recv_timeout(Duration::from_secs(240));
    let holding = matches!(said.as_ref().map(|line| line.trim()), Ok("HOLDING"));
    let acquired = holding.then(|| SessionLock::acquire(&world));
    let refused = matches!(acquired, Some(Err(LockError::AlreadyLocked(_))));
    let acquired = format!("{acquired:?}");
    // Killing the `docker run` client leaves the container (and its lock) alive: remove it.
    let _ = Command::new("docker")
        .args(["rm", "-f"])
        .arg(&holder_name)
        .output();
    holder.wait().ok();
    assert!(
        refused,
        "Plank was not refused the lock Java was holding (Java said {said:?}, Plank's acquire gave {acquired})"
    );

    // Plank holds the lock: Java's tryLock must return null.
    let lock = SessionLock::acquire(&world).unwrap();
    // Another name: the first container's `--rm` removal may still be going on.
    let out = java(&format!("{holder_name}-probe"), &["probe"])
        .output()
        .unwrap();
    drop(lock);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("LOCKED"), "{text}");
}
