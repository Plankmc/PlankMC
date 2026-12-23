//! A synchronous Source RCON client (what Minecraft servers speak).
//!
//! Packet: i32 LE length (of the rest), i32 LE request id, i32 LE type, ASCII body, two NUL
//! bytes. Types: 3 login, 2 command, 0 response (login replies with type 2 and id -1 on a
//! wrong password). Minecraft answers a command with one or more type-0 packets with the same
//! id (bodies of up to 4096 bytes); read until a short quiet period after the first one.
//!
//! Facts about the Minecraft server side that shape this client:
//!
//! * the server reads each request with a single `read` of at most 1460 bytes and drops the
//!   connection unless that read holds exactly one whole packet, so requests are sent one at
//!   a time (never pipelined) and must stay below [`MAX_REQUEST_BODY`] bytes;
//! * a command reply is split into fragments of 4096 UTF-16 units; a fragment shorter than
//!   that is the last one, so the quiet period is only waited for after a full fragment;
//! * every command gets at least one (possibly empty) response packet;
//! * a long answer is cut and marked with `...` ([`is_cut`]).
//!
//! [`RconTarget`] names a server (address and password) and runs commands on it: a
//! [`ThrowawayPaper`](crate::paper::ThrowawayPaper) (see `ThrowawayPaper::rcon_target`) or Plank
//! once its RCON listener is enabled. The world lab uses [`Rcon`] directly (it re-exports this
//! module as `plank_worldlab::paper::rcon`).

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};

/// Packet type: login.
pub const LOGIN: i32 = 3;
/// Packet type: command.
pub const COMMAND: i32 = 2;
/// Packet type: response.
pub const RESPONSE: i32 = 0;

/// Largest request body the server accepts (its single read is 1460 bytes, minus the
/// 14 bytes of framing).
pub const MAX_REQUEST_BODY: usize = 1460 - 14;
/// UTF-16 units per reply fragment; a shorter fragment ends the reply.
pub const FRAGMENT_UNITS: usize = 4096;
/// How long to wait for a further fragment after a full one.
pub const QUIET_PERIOD: Duration = Duration::from_millis(150);
/// Upper bound of an incoming packet (a 4096-unit fragment is at most 12 KiB of UTF-8).
const MAX_PACKET: usize = 64 * 1024;
/// Request id the server uses to refuse a login.
const AUTH_FAILURE_ID: i32 = -1;

/// The timeout [`RconTarget::run`] uses for the connection and each reply.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

/// An RCON server: where it listens and its password (`rcon.port`, `rcon.password`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RconTarget {
    /// The RCON address (host and port).
    pub addr: SocketAddr,
    /// The RCON password.
    pub password: String,
}

impl RconTarget {
    /// A target at `addr` with `password`.
    pub fn new(addr: SocketAddr, password: impl Into<String>) -> Self {
        Self {
            addr,
            password: password.into(),
        }
    }

    /// Connects and logs in (timeout [`DEFAULT_TIMEOUT`]).
    pub fn connect(&self) -> Result<Rcon> {
        Rcon::connect(self.addr, &self.password, DEFAULT_TIMEOUT)
    }

    /// Connects, retrying refused or failed logins until `timeout` elapses (a server that is
    /// still starting opens its RCON port last).
    pub fn wait_ready(&self, timeout: Duration) -> Result<Rcon> {
        let deadline = Instant::now() + timeout;
        loop {
            match Rcon::connect(self.addr, &self.password, Duration::from_secs(5)) {
                Ok(mut rcon) => {
                    rcon.set_timeout(DEFAULT_TIMEOUT)?;
                    return Ok(rcon);
                }
                Err(e) if Instant::now() >= deadline => {
                    return Err(e.context(format!("RCON at {} not ready", self.addr)));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
    }

    /// Runs one command on a fresh connection and returns the reply (colour codes removed).
    pub fn run(&self, command: &str) -> Result<String> {
        self.connect()?
            .command(command)
            .with_context(|| format!("RCON `{command}` at {}", self.addr))
    }

    /// Runs several commands in order on one connection and returns their replies.
    pub fn run_all(&self, commands: &[&str]) -> Result<Vec<String>> {
        let mut rcon = self.connect()?;
        commands
            .iter()
            .map(|command| {
                rcon.command(command)
                    .with_context(|| format!("RCON `{command}` at {}", self.addr))
            })
            .collect()
    }
}

/// An authenticated RCON connection.
pub struct Rcon {
    stream: TcpStream,
    next_id: i32,
    /// Bytes received but not yet decoded.
    pending: Vec<u8>,
    /// Read timeout of normal reads (restored after a quiet-period read).
    timeout: Duration,
    /// Where the connection logged in, kept so a connection the server closed while it
    /// sat idle (Plank closes idle RCON clients) can be remade on the next command.
    addr: SocketAddr,
    password: String,
}

impl std::fmt::Debug for Rcon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rcon")
            .field("addr", &self.addr)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Rcon {
    /// Connects and logs in.
    pub fn connect(addr: SocketAddr, password: &str, timeout: Duration) -> Result<Self> {
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .with_context(|| format!("connecting to RCON at {addr}"))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;
        let mut rcon = Self {
            stream,
            next_id: 1,
            pending: Vec::new(),
            timeout,
            addr,
            password: password.to_owned(),
        };
        let id = rcon.allocate_id();
        rcon.send(id, LOGIN, password)?;
        loop {
            let (reply_id, kind, _) = rcon.read_packet()?;
            if reply_id == AUTH_FAILURE_ID {
                bail!("RCON login to {addr} refused (wrong password)");
            }
            if reply_id == id && kind == COMMAND {
                return Ok(rcon);
            }
        }
    }

    /// Changes the read and write timeout (e.g. after a quick login probe).
    pub fn set_timeout(&mut self, timeout: Duration) -> Result<()> {
        self.stream.set_read_timeout(Some(timeout))?;
        self.stream.set_write_timeout(Some(timeout))?;
        self.timeout = timeout;
        Ok(())
    }

    /// Runs a command and returns the reply text (Minecraft colour codes stripped).
    ///
    /// Plank closes an RCON connection that sat idle past its timeout, while vanilla
    /// and Paper keep one open for good (`setSoTimeout(0)` on the client socket), so
    /// a long-lived connection can be dead by the next command. When the attempt
    /// fails on a closed connection before any reply fragment arrived — the command
    /// cannot have run: the server had already closed its side — the login is remade
    /// and the command sent once more. A failure after a fragment arrived is
    /// propagated: resending could run the command twice.
    ///
    /// A cut answer ([`is_cut`]) is an error: a search of it could miss what the server left
    /// out, and pass. Ask for less at once (one path of the data, one entity).
    pub fn command(&mut self, command: &str) -> Result<String> {
        let answer = self.command_cut_ok(command)?;
        ensure!(
            !is_cut(&answer),
            "the RCON answer to `{command}` is cut short, ask for less at once: {answer:?}"
        );
        Ok(answer)
    }

    /// [`Self::command`] for a caller that may take a cut answer, because it only prints it
    /// or compares both servers' raw text: that says nothing about the part left out.
    pub fn command_cut_ok(&mut self, command: &str) -> Result<String> {
        match self.command_once(command) {
            Ok(text) => Ok(text),
            Err((error, false)) if connection_closed(&error) => {
                let timeout = self.timeout;
                *self = Self::connect(self.addr, &self.password.clone(), timeout)?;
                self.command_once(command).map_err(|(error, _)| error)
            }
            Err((error, _)) => Err(error),
        }
    }

    /// One attempt at [`Self::command`]: the reply, or the error and whether any
    /// reply fragment had already arrived.
    fn command_once(&mut self, command: &str) -> Result<String, (anyhow::Error, bool)> {
        let id = self.allocate_id();
        self.send(id, COMMAND, command).map_err(|e| (e, false))?;
        let mut body = String::new();
        let mut last_units = loop {
            let (reply_id, kind, text) = self.read_packet().map_err(|e| (e, false))?;
            if reply_id == AUTH_FAILURE_ID {
                return Err((anyhow!("RCON command refused: not logged in"), false));
            }
            if reply_id == id && kind == RESPONSE {
                let units = text.encode_utf16().count();
                body.push_str(&text);
                break units;
            }
        };
        // A full fragment may be followed by more: read until a quiet period.
        while last_units >= FRAGMENT_UNITS {
            match self.read_packet_within(QUIET_PERIOD) {
                Ok(Some((reply_id, RESPONSE, text))) if reply_id == id => {
                    last_units = text.encode_utf16().count();
                    body.push_str(&text);
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => return Err((e, true)),
            }
        }
        Ok(strip_colours(&body))
    }

    fn allocate_id(&mut self) -> i32 {
        let id = self.next_id;
        self.next_id = if self.next_id >= i32::MAX - 1 {
            1
        } else {
            self.next_id + 1
        };
        id
    }

    fn send(&mut self, id: i32, kind: i32, body: &str) -> Result<()> {
        ensure!(
            body.len() <= MAX_REQUEST_BODY,
            "RCON request too long ({} bytes, at most {MAX_REQUEST_BODY})",
            body.len()
        );
        // One write per packet: the server expects a whole packet per read.
        self.stream
            .write_all(&encode_packet(id, kind, body))
            .context("sending an RCON packet")?;
        self.stream.flush().context("sending an RCON packet")
    }

    /// Reads one packet, waiting up to the connection timeout.
    fn read_packet(&mut self) -> Result<(i32, i32, String)> {
        loop {
            if let Some((id, kind, body, used)) = decode_packet(&self.pending)? {
                self.pending.drain(..used);
                return Ok((id, kind, body));
            }
            let mut buffer = [0_u8; 4096];
            match self.stream.read(&mut buffer) {
                Ok(0) => bail!("RCON connection closed by the server"),
                Ok(n) => self.pending.extend_from_slice(&buffer[..n]),
                Err(e) if is_timeout(&e) => {
                    bail!("RCON reply timed out after {:?}", self.timeout)
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e).context("reading an RCON packet"),
            }
        }
    }

    /// Reads one packet if one completes within `wait`.
    fn read_packet_within(&mut self, wait: Duration) -> Result<Option<(i32, i32, String)>> {
        let deadline = Instant::now() + wait;
        let result = loop {
            if let Some((id, kind, body, used)) = decode_packet(&self.pending)? {
                self.pending.drain(..used);
                break Ok(Some((id, kind, body)));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Ok(None);
            }
            self.stream.set_read_timeout(Some(left))?;
            let mut buffer = [0_u8; 4096];
            match self.stream.read(&mut buffer) {
                Ok(0) => break Err(anyhow!("RCON connection closed by the server")),
                Ok(n) => self.pending.extend_from_slice(&buffer[..n]),
                Err(e) if is_timeout(&e) => break Ok(None),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => break Err(e).context("reading an RCON packet"),
            }
        };
        self.stream.set_read_timeout(Some(self.timeout))?;
        result
    }
}

/// Whether an RCON failure is the peer closing the connection (its read end, a reset
/// or a broken pipe on write), as opposed to a timeout or a refusal.
fn connection_closed(error: &anyhow::Error) -> bool {
    if format!("{error:#}").contains("RCON connection closed by the server") {
        return true;
    }
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                ErrorKind::BrokenPipe
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::UnexpectedEof
            )
        })
    })
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// Encodes one packet.
pub fn encode_packet(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let body = body.as_bytes();
    let length = i32::try_from(body.len() + 10).unwrap_or(i32::MAX);
    let mut out = Vec::with_capacity(body.len() + 14);
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(&[0, 0]);
    out
}

/// Decodes one packet from the start of `bytes`: `(id, kind, body, bytes consumed)`, or
/// `None` if more bytes are needed.
pub fn decode_packet(bytes: &[u8]) -> Result<Option<(i32, i32, String, usize)>> {
    let Some(header) = bytes.first_chunk::<4>() else {
        return Ok(None);
    };
    let length = i32::from_le_bytes(*header);
    let length = usize::try_from(length)
        .ok()
        .filter(|l| (10..=MAX_PACKET).contains(l))
        .with_context(|| format!("invalid RCON packet length {length}"))?;
    let Some(packet) = bytes.get(4..4 + length) else {
        return Ok(None);
    };
    let int = |at: usize| {
        i32::from_le_bytes([packet[at], packet[at + 1], packet[at + 2], packet[at + 3]])
    };
    let (id, kind) = (int(0), int(4));
    // The body is followed by two NUL bytes.
    let body = &packet[8..length - 2];
    Ok(Some((
        id,
        kind,
        String::from_utf8_lossy(body).into_owned(),
        4 + length,
    )))
}

/// Whether a server cut the answer. Paper (in both versions, and Plank like it) stops the
/// plain text of a translated message after 33 pieces and writes `...` there; the rest of the
/// command's messages still follows. The same dots open the context of a command syntax error,
/// which ends with its `<--[HERE]` mark.
pub fn is_cut(answer: &str) -> bool {
    answer.contains("...") && !answer.ends_with("<--[HERE]")
}

/// Removes Minecraft formatting codes (`§` followed by one character).
pub fn strip_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn packets_round_trip() {
        let bytes = encode_packet(7, COMMAND, "forceload add 0 0 15 15");
        assert_eq!(&bytes[..4], &(10 + 23_i32).to_le_bytes());
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
        let (id, kind, body, used) = decode_packet(&bytes).unwrap().unwrap();
        assert_eq!(
            (id, kind, body.as_str(), used),
            (7, COMMAND, "forceload add 0 0 15 15", bytes.len())
        );

        let empty = encode_packet(-1, COMMAND, "");
        assert_eq!(empty.len(), 14);
        assert_eq!(
            decode_packet(&empty).unwrap().unwrap(),
            (-1, COMMAND, String::new(), 14)
        );
    }

    #[test]
    fn fragmented_input_waits_for_the_whole_packet() {
        let mut stream = encode_packet(3, RESPONSE, "There are 0 of a max of 20 players online");
        let first_len = stream.len();
        stream.extend(encode_packet(4, RESPONSE, "second"));
        for cut in 0..first_len {
            assert_eq!(decode_packet(&stream[..cut]).unwrap(), None, "cut at {cut}");
        }
        let (id, _, body, used) = decode_packet(&stream).unwrap().unwrap();
        assert_eq!((id, used), (3, first_len));
        assert!(body.starts_with("There are 0"));
        let (id, _, body, _) = decode_packet(&stream[used..]).unwrap().unwrap();
        assert_eq!((id, body.as_str()), (4, "second"));
    }

    #[test]
    fn invalid_lengths_are_errors() {
        assert!(decode_packet(&(-5_i32).to_le_bytes()).is_err());
        assert!(decode_packet(&3_i32.to_le_bytes()).is_err());
        assert!(decode_packet(&(1_i32 << 30).to_le_bytes()).is_err());
    }

    #[test]
    fn colour_codes_are_stripped() {
        assert_eq!(
            strip_colours("§6Paper §rversion §a26.3"),
            "Paper version 26.3"
        );
        assert_eq!(strip_colours("plain"), "plain");
        assert_eq!(strip_colours("trailing §"), "trailing ");
        assert_eq!(strip_colours("§l§nboth§r"), "both");
    }

    /// Reads one whole packet from a fake server's socket.
    fn read_request(stream: &mut TcpStream, pending: &mut Vec<u8>) -> Option<(i32, i32, String)> {
        let mut buffer = [0_u8; 2048];
        loop {
            if let Some((id, kind, body, used)) = decode_packet(pending).ok()? {
                pending.drain(..used);
                return Some((id, kind, body));
            }
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return None,
                Ok(n) => pending.extend_from_slice(&buffer[..n]),
            }
        }
    }

    /// A tiny fake server: logs in with `secret`, answers `long` with three fragments
    /// (4096 + 4096 + 4 units), `echo X` with `X` and anything else with an empty reply.
    fn fake_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let mut pending = Vec::new();
                    while let Some((id, kind, body)) = read_request(&mut stream, &mut pending) {
                        let replies = match (kind, body.as_str()) {
                            (LOGIN, "secret") => vec![encode_packet(id, COMMAND, "")],
                            (LOGIN, _) => vec![encode_packet(-1, COMMAND, "")],
                            (COMMAND, "long") => vec![
                                encode_packet(id, RESPONSE, &"a".repeat(4096)),
                                encode_packet(id, RESPONSE, &"b".repeat(4096)),
                                encode_packet(id, RESPONSE, "§cend"),
                            ],
                            (COMMAND, text) => vec![encode_packet(
                                id,
                                RESPONSE,
                                text.strip_prefix("echo ").unwrap_or(""),
                            )],
                            _ => vec![encode_packet(id, RESPONSE, "Unknown request")],
                        };
                        for reply in replies {
                            if stream.write_all(&reply).is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        addr
    }

    #[test]
    fn talks_to_a_server() {
        let addr = fake_server();
        let timeout = Duration::from_secs(5);
        let mut rcon = Rcon::connect(addr, "secret", timeout).unwrap();
        rcon.set_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            rcon.command("echo §aSaved the game").unwrap(),
            "Saved the game"
        );
        assert_eq!(rcon.command("list").unwrap(), "");
        let long = rcon.command("long").unwrap();
        assert_eq!(long.len(), 4096 * 2 + 3);
        assert!(long.ends_with("bend"));
        assert_eq!(rcon.command("echo after").unwrap(), "after");
        assert!(rcon.command(&"x".repeat(MAX_REQUEST_BODY + 1)).is_err());

        let target = RconTarget::new(addr, "secret");
        assert_eq!(target.run("echo one").unwrap(), "one");
        assert_eq!(
            target.run_all(&["echo a", "list", "echo b"]).unwrap(),
            ["a", "", "b"]
        );
        let mut ready = target.wait_ready(timeout).unwrap();
        assert_eq!(ready.command("echo ready").unwrap(), "ready");
        assert!(
            RconTarget::new(addr, "wrong")
                .wait_ready(Duration::from_millis(300))
                .is_err()
        );

        let refused = Rcon::connect(addr, "wrong", timeout).unwrap_err();
        assert!(
            format!("{refused:#}").contains("wrong password"),
            "{refused:#}"
        );
    }

    #[test]
    fn a_cut_answer_is_refused_unless_the_caller_takes_it() {
        let addr = fake_server();
        let mut rcon = Rcon::connect(addr, "secret", Duration::from_secs(5)).unwrap();
        for cut in [
            "Block Display has the following entity data: {translation: [0.0f, 0.0...",
            // A cut message with another message of the same command behind it.
            "Cow has the following entity data: {a: 1b, b: ...Pig has the following entity data: 2",
        ] {
            let error = rcon.command(&format!("echo {cut}")).unwrap_err();
            assert!(format!("{error:#}").contains("cut short"), "{error:#}");
            assert_eq!(rcon.command_cut_ok(&format!("echo {cut}")).unwrap(), cut);
            let target = RconTarget::new(addr, "secret");
            assert!(target.run(&format!("echo {cut}")).is_err());
            assert!(target.run_all(&[&format!("echo {cut}")]).is_err());
        }
        // The dots in front of a syntax error's context are not a cut.
        let syntax = "Unknown or incomplete command, see below for error...ta get entity<--[HERE]";
        assert_eq!(rcon.command(&format!("echo {syntax}")).unwrap(), syntax);
    }

    /// A fake server that logs in, answers one command and closes the connection,
    /// like Plank closing a client that sat idle: every further connection repeats
    /// the same.
    fn closing_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let mut pending = Vec::new();
                    let Some((id, kind, body)) = read_request(&mut stream, &mut pending) else {
                        return;
                    };
                    let login_ok = kind == LOGIN && body == "secret";
                    let reply = if login_ok {
                        encode_packet(id, COMMAND, "")
                    } else {
                        encode_packet(-1, COMMAND, "")
                    };
                    if stream.write_all(&reply).is_err() || !login_ok {
                        return;
                    }
                    let Some((id, kind, body)) = read_request(&mut stream, &mut pending) else {
                        return;
                    };
                    let text = if kind == COMMAND {
                        body.strip_prefix("echo ").unwrap_or("")
                    } else {
                        ""
                    };
                    let _ = stream.write_all(&encode_packet(id, RESPONSE, text));
                    // Dropping the stream here closes the connection.
                });
            }
        });
        addr
    }

    #[test]
    fn a_command_after_the_server_closed_the_connection_reconnects() {
        let addr = closing_server();
        let mut rcon = Rcon::connect(addr, "secret", Duration::from_secs(5)).unwrap();
        assert_eq!(rcon.command("echo one").unwrap(), "one");
        // The server closed this connection after answering; the next command
        // remakes the login instead of failing on the dead socket.
        assert_eq!(rcon.command("echo two").unwrap(), "two");
        assert_eq!(rcon.command("echo three").unwrap(), "three");
    }
}
