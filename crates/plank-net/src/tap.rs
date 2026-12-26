//! Opt-in recording of the clientbound frames the server sends.
//!
//! Enabled at compile time with the `packet-tap` feature: every packet is written,
//! before framing/compression/encryption, into `$PLANK_PACKET_TAP` (default
//! `target/packet-tap`) under the version family of the session the packet was written
//! for (`26.3` or `26.4`), as `<family>/tap-<pid>.frames`, one file per process and
//! family, so one process can record several versions side by side:
//!
//! * The `26.4` family covers the 26.4 (protocol 778) and 26.4.1 (779) clients: Plank
//!   writes both with the same clientbound bytes, because the one wire change between
//!   the protocols is the serverbound `set_game_rule` form, which the tap never records.
//!
//! * 4 bytes `PKTF` (magic) and 1 byte version (`1`);
//! * per record: 1 byte state (`0` login, `1` configuration, `2` play), 4 bytes
//!   big-endian length, then the packet bytes (`VarInt` id followed by the body).
//!
//! `tools/packet-oracle` reads these files and decodes every record with the
//! vanilla client's own protocol codecs. Without the feature [`record`] is an
//! empty function, so the tap costs nothing.

use plank_data::GameVersion;
use plank_protocol::State;

/// File magic and format version of a `.frames` file.
#[cfg(feature = "packet-tap")]
const MAGIC: [u8; 4] = *b"PKTF";
#[cfg(feature = "packet-tap")]
const VERSION: u8 = 1;

/// The environment variable naming the tap output directory.
#[cfg(feature = "packet-tap")]
pub const DIR_ENV: &str = "PLANK_PACKET_TAP";

/// The tap directory when [`DIR_ENV`] is unset: `target/packet-tap` under the workspace root
/// (resolved at compile time, so tests run from any directory).
#[cfg(feature = "packet-tap")]
pub fn default_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("target")
        .join("packet-tap")
}

/// The configured tap directory.
#[cfg(feature = "packet-tap")]
pub fn directory() -> std::path::PathBuf {
    std::env::var_os(DIR_ENV).map_or_else(default_dir, std::path::PathBuf::from)
}

/// The wire state number used in a `.frames` file, or `None` for states without clientbound
/// codecs.
#[cfg(feature = "packet-tap")]
fn state_number(state: State) -> Option<u8> {
    match state {
        State::Login => Some(0),
        State::Configuration => Some(1),
        State::Play => Some(2),
        State::Handshake | State::Status => None,
    }
}

/// Writes tap files (`.frames`). The corpus generator uses it too; the live tap keeps one per
/// process behind a lock.
#[cfg(feature = "packet-tap")]
pub struct FrameWriter {
    file: std::fs::File,
}

#[cfg(feature = "packet-tap")]
impl FrameWriter {
    /// Creates (or truncates) `path` and writes the header.
    pub fn create(path: &std::path::Path) -> std::io::Result<Self> {
        use std::io::Write as _;

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(path)?;
        file.write_all(&MAGIC)?;
        file.write_all(&[VERSION])?;
        Ok(Self { file })
    }

    /// Writes one packet (`VarInt` id + body) in `state`; states without clientbound codecs
    /// are skipped.
    pub fn write(&mut self, state: State, packet: &[u8]) -> std::io::Result<()> {
        use std::io::Write as _;

        let Some(state) = state_number(state) else {
            return Ok(());
        };
        let len = u32::try_from(packet.len()).unwrap_or(u32::MAX);
        self.file.write_all(&[state])?;
        self.file.write_all(&len.to_be_bytes())?;
        self.file.write_all(packet)?;
        self.file.flush()
    }
}

#[cfg(feature = "packet-tap")]
mod enabled {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    use plank_data::GameVersion;
    use plank_protocol::State;

    use super::FrameWriter;

    /// The output files of one process, one per version family, opened on first use
    /// (`None` for a family whose file could not be opened).
    pub(super) struct Sinks {
        dir: PathBuf,
        writers: Mutex<HashMap<&'static str, Option<FrameWriter>>>,
    }

    impl Sinks {
        pub(super) fn new(dir: PathBuf) -> Self {
            Self {
                dir,
                writers: Mutex::new(HashMap::new()),
            }
        }

        #[allow(
            clippy::print_stderr,
            reason = "the tap tells the operator where its frames go"
        )]
        pub(super) fn write(&self, version: GameVersion, state: State, packet: &[u8]) {
            let family = version.family();
            let mut writers = match self.writers.lock() {
                Ok(writers) => writers,
                Err(poisoned) => poisoned.into_inner(),
            };
            let writer = writers.entry(family).or_insert_with(|| {
                let path = self
                    .dir
                    .join(family)
                    .join(format!("tap-{}.frames", std::process::id()));
                match FrameWriter::create(&path) {
                    Ok(writer) => {
                        eprintln!("packet tap: writing {}", path.display());
                        Some(writer)
                    }
                    Err(error) => {
                        eprintln!("packet tap: cannot open {}: {error}", path.display());
                        None
                    }
                }
            });
            if let Some(writer) = writer {
                let _ = writer.write(state, packet);
            }
        }
    }

    /// The process's sinks, over the configured tap directory.
    static SINKS: OnceLock<Sinks> = OnceLock::new();

    pub(super) fn write(version: GameVersion, state: State, packet: &[u8]) {
        SINKS
            .get_or_init(|| Sinks::new(super::directory()))
            .write(version, state, packet);
    }
}

/// Records one clientbound packet (`VarInt` id + body) in `state`, into the file of
/// `version`'s family: the bytes are the session's, so they belong with that family's
/// frames even in a process that serves several versions.
pub fn record(version: GameVersion, state: State, packet: &[u8]) {
    #[cfg(feature = "packet-tap")]
    enabled::write(version, state, packet);
    #[cfg(not(feature = "packet-tap"))]
    {
        let _ = (version, state, packet);
    }
}

#[cfg(all(test, feature = "packet-tap"))]
mod tests {
    use super::enabled::Sinks;
    use super::{MAGIC, VERSION};
    use plank_data::GameVersion;
    use plank_protocol::State;

    /// A record holding one play packet of `packet` (state byte 2, big-endian length).
    fn record(packet: &[u8]) -> Vec<u8> {
        let mut bytes = vec![2];
        bytes.extend_from_slice(
            &u32::try_from(packet.len())
                .unwrap_or(u32::MAX)
                .to_be_bytes(),
        );
        bytes.extend_from_slice(packet);
        bytes
    }

    #[test]
    fn two_sessions_in_one_process_write_into_two_folders() {
        let dir = std::env::temp_dir().join(format!(
            "plank-packet-tap-test-{}-two-sessions",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let sinks = Sinks::new(dir.clone());
        // Two sessions of two versions in one process, and a second packet of the newer one.
        sinks.write(GameVersion::V26_3, State::Play, &[1, 2]);
        sinks.write(GameVersion::V26_4, State::Play, &[3, 4, 5]);
        sinks.write(GameVersion::V26_4, State::Play, &[6]);
        drop(sinks);

        let file = |family: &str| {
            dir.join(family)
                .join(format!("tap-{}.frames", std::process::id()))
        };
        let mut header = MAGIC.to_vec();
        header.push(VERSION);
        let mut expected_26_3 = header.clone();
        expected_26_3.extend_from_slice(&record(&[1, 2]));
        assert_eq!(std::fs::read(file("26.3")).unwrap(), expected_26_3);
        let mut expected_26_4 = header;
        expected_26_4.extend_from_slice(&record(&[3, 4, 5]));
        expected_26_4.extend_from_slice(&record(&[6]));
        assert_eq!(std::fs::read(file("26.4")).unwrap(), expected_26_4);
        // Nothing is written beside the family folders.
        assert!(
            !dir.join(format!("tap-{}.frames", std::process::id()))
                .exists()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
