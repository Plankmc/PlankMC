//! Opt-in recording of the clientbound frames the server sends.
//!
//! Enabled at compile time with the `packet-tap` feature: every packet is written,
//! before framing/compression/encryption, into `$PLANK_PACKET_TAP` (default
//! `target/packet-tap`) as `tap-<pid>.frames`, one file per process:
//!
//! * 4 bytes `PKTF` (magic) and 1 byte version (`1`);
//! * per record: 1 byte state (`0` login, `1` configuration, `2` play), 4 bytes
//!   big-endian length, then the packet bytes (`VarInt` id followed by the body).
//!
//! `tools/packet-oracle` reads these files and decodes every record with the
//! vanilla client's own protocol codecs. Without the feature [`record`] is an
//! empty function, so the tap costs nothing.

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
    use std::sync::{Mutex, OnceLock};

    use plank_protocol::State;

    use super::FrameWriter;

    /// The output file, opened once per process (`None` when it could not be opened).
    static SINK: OnceLock<Option<Mutex<FrameWriter>>> = OnceLock::new();

    #[allow(
        clippy::print_stderr,
        reason = "the tap tells the operator where its frames go"
    )]
    fn sink() -> Option<&'static Mutex<FrameWriter>> {
        SINK.get_or_init(|| {
            let dir = super::directory();
            let path = dir.join(format!("tap-{}.frames", std::process::id()));
            match FrameWriter::create(&path) {
                Ok(writer) => {
                    eprintln!("packet tap: writing {}", path.display());
                    Some(Mutex::new(writer))
                }
                Err(error) => {
                    eprintln!("packet tap: cannot open {}: {error}", path.display());
                    None
                }
            }
        })
        .as_ref()
    }

    pub(super) fn write(state: State, packet: &[u8]) {
        let Some(sink) = sink() else { return };
        let mut writer = match sink.lock() {
            Ok(writer) => writer,
            Err(poisoned) => poisoned.into_inner(),
        };
        let _ = writer.write(state, packet);
    }
}

/// Records one clientbound packet (`VarInt` id + body) in `state`.
pub fn record(state: State, packet: &[u8]) {
    #[cfg(feature = "packet-tap")]
    enabled::write(state, packet);
    #[cfg(not(feature = "packet-tap"))]
    {
        let _ = (state, packet);
    }
}
