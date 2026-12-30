//! The remote console (RCON) listener: vanilla's Source RCON server.
//!
//! Packets are little-endian: `i32 length` (of the rest), `i32 request id`, `i32 type`, the
//! body (UTF-8) and two NUL bytes. Vanilla's rules, which clients depend on:
//!
//! * each request is read with **one** read of at most 1460 bytes; the connection is closed
//!   unless that read holds exactly one whole packet of at least 10 bytes (so requests are
//!   never pipelined);
//! * type 3 logs in: a non-empty body equal to `rcon.password` is answered with an empty
//!   type-2 packet carrying the request id; anything else with id -1 (and logs out).
//!   A refused login is answered only after [`AUTH_FAILURE_DELAY`], and a connection is
//!   closed after [`MAX_FAILED_AUTH`] refusals or [`IDLE_TIMEOUT`] of silence; the packets
//!   themselves stay vanilla's;
//! * type 2 runs a command (unauthenticated: the id -1 answer); the output comes back as type-0
//!   packets of at most 4096 UTF-16 units each, always at least one;
//! * any other type is answered `Unknown request <hex type>`.
//!
//! Commands run on the game thread through [`RconGateway`]; this module only frames them.
//! Paper answers a blank command with an empty response without running anything; so does
//! Plank. The password is never logged.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use plank_ports::RconGateway;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tracing::{debug, error, info, warn};

/// The size of vanilla's single read per request.
pub const MAX_REQUEST: usize = 1460;
/// UTF-16 units per response packet.
pub const FRAGMENT_UNITS: usize = 4096;
/// Packet type: log in.
pub const TYPE_AUTH: i32 = 3;
/// Packet type: run a command (also the type of the login answer).
pub const TYPE_COMMAND: i32 = 2;
/// Packet type: command output.
pub const TYPE_RESPONSE: i32 = 0;
/// The request id of a refused login or an unauthenticated command.
pub const AUTH_FAILURE_ID: i32 = -1;
/// How long a failed login is left unanswered before the refusal is sent.
pub const AUTH_FAILURE_DELAY: std::time::Duration = std::time::Duration::from_secs(1);
/// Failed logins after which a connection is closed.
pub const MAX_FAILED_AUTH: u32 = 3;
/// How long a connection that has not logged in may stay silent before it is closed. A
/// logged-in one may stay silent without limit, as on the official server.
pub const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How many connections may be open without a login at once. One more is closed right away:
/// whoever reaches the port cannot use up the server's sockets.
pub const MAX_UNAUTHENTICATED: usize = 32;

/// RCON settings (`enable-rcon`, `rcon.port`, `rcon.password`; the address is `rcon.ip`,
/// `server-ip` when that key is absent).
#[derive(Clone)]
pub struct RconSettings {
    /// Where to listen.
    pub bind: SocketAddr,
    /// The password clients must send; an empty one disables RCON (vanilla warns).
    pub password: String,
}

impl std::fmt::Debug for RconSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RconSettings")
            .field("bind", &self.bind)
            .field("password", &"<hidden>")
            .finish()
    }
}

/// A bound RCON listener.
pub struct RconServer {
    listener: TcpListener,
    shared: Arc<Shared>,
}

struct Shared {
    password: String,
    gateway: Arc<dyn RconGateway>,
    next_request: AtomicU64,
    auth_failure_delay: std::time::Duration,
    max_failed_auth: u32,
    idle_timeout: std::time::Duration,
    /// One permit per connection without a login.
    unauthenticated: Arc<Semaphore>,
}

impl RconServer {
    /// Binds the listener. Returns `Ok(None)` (with vanilla's warning) when the password is
    /// empty.
    pub async fn bind(
        settings: RconSettings,
        gateway: Arc<dyn RconGateway>,
    ) -> std::io::Result<Option<Self>> {
        if settings.password.is_empty() {
            warn!("No rcon password set in server.properties, rcon disabled!");
            return Ok(None);
        }
        let listener = TcpListener::bind(settings.bind).await?;
        info!(
            "RCON running on {}:{}",
            settings.bind.ip(),
            settings.bind.port()
        );
        Ok(Some(Self {
            listener,
            shared: Arc::new(Shared {
                password: settings.password,
                gateway,
                next_request: AtomicU64::new(1),
                auth_failure_delay: AUTH_FAILURE_DELAY,
                max_failed_auth: MAX_FAILED_AUTH,
                idle_timeout: IDLE_TIMEOUT,
                unauthenticated: Arc::new(Semaphore::new(MAX_UNAUTHENTICATED)),
            }),
        }))
    }

    /// The address actually bound (useful with port 0 in tests).
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Accepts clients until `shutdown` completes. Clients still connected then are closed
    /// when the runtime stops.
    pub async fn run(self, shutdown: impl std::future::Future<Output = ()>) {
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let shared = Arc::clone(&self.shared);
                        let Ok(permit) = Arc::clone(&shared.unauthenticated).try_acquire_owned()
                        else {
                            debug!("RCON: too many connections without a login, closing one");
                            continue;
                        };
                        tokio::spawn(async move {
                            let name = format!("RCON Client /{}", peer.ip());
                            info!("Thread {name} started");
                            if let Err(e) = client(stream, &shared, permit).await
                                && e.kind() == std::io::ErrorKind::InvalidData
                            {
                                error!("Exception whilst parsing RCON input: {e}");
                            }
                            info!("Thread {name} shutting down");
                        });
                    }
                    Err(e) => {
                        info!("IO exception: {e}");
                        // Pause before retrying (1 s, as Netty does): at the descriptor
                        // limit an immediate retry would spin on the readable listener.
                        tokio::select! {
                            () = &mut shutdown => break,
                            () = tokio::time::sleep(crate::ACCEPT_ERROR_BACKOFF) => {}
                        }
                    }
                },
            }
        }
    }
}

/// One client: requests until the client closes or breaks the rules.
///
/// `permit` counts the connection among those without a login, until it logs in.
async fn client(
    mut stream: TcpStream,
    shared: &Shared,
    permit: OwnedSemaphorePermit,
) -> std::io::Result<()> {
    let mut permit = Some(permit);
    let _ = stream.set_nodelay(true);
    // Vanilla reuses one buffer: fields past the end of a short read come from earlier ones.
    let mut buf = [0u8; MAX_REQUEST];
    let mut authed = false;
    let mut failed_auths: u32 = 0;
    loop {
        // Without a login, a connection silent past the idle timeout is closed.
        let read = if authed {
            stream.read(&mut buf).await?
        } else {
            match tokio::time::timeout(shared.idle_timeout, stream.read(&mut buf)).await {
                Ok(read) => read?,
                Err(_) => return Ok(()),
            }
        };
        if read < 10 {
            return Ok(());
        }
        let size = int_at(&buf, 0);
        if usize::try_from(size).ok() != Some(read - 4) {
            return Ok(());
        }
        let id = int_at(&buf, 4);
        let kind = int_at(&buf, 8);
        match kind {
            TYPE_COMMAND => {
                if !authed {
                    send(&mut stream, AUTH_FAILURE_ID, TYPE_COMMAND, "").await?;
                    continue;
                }
                let command = body(&buf, read)?;
                let output = run(shared, command).await;
                send_response(&mut stream, id, &output).await?;
            }
            TYPE_AUTH => {
                let password = body(&buf, read)?;
                if !password.is_empty() && password == shared.password {
                    authed = true;
                    failed_auths = 0;
                    drop(permit.take());
                    send(&mut stream, id, TYPE_COMMAND, "").await?;
                } else {
                    authed = false;
                    failed_auths += 1;
                    // The refusal is delayed, and too many failures close the connection:
                    // guessing the password from one connection stays slow and short.
                    tokio::time::sleep(shared.auth_failure_delay).await;
                    send(&mut stream, AUTH_FAILURE_ID, TYPE_COMMAND, "").await?;
                    if failed_auths >= shared.max_failed_auth {
                        return Ok(());
                    }
                }
            }
            other => {
                // Java's `Integer.toHexString`: the two's complement of negative types.
                let text = format!("Unknown request {:x}", other.cast_unsigned());
                send_response(&mut stream, id, &text).await?;
            }
        }
    }
}

/// Runs a command on the game thread and waits for its output (empty when the server stops
/// first, or for a blank command, which Paper does not run).
async fn run(shared: &Shared, command: String) -> String {
    if command.trim().is_empty() {
        return String::new();
    }
    let id = shared.next_request.fetch_add(1, Ordering::Relaxed);
    let (reply, answer) = flume::bounded(1);
    shared.gateway.command(id, command, reply);
    answer.recv_async().await.unwrap_or_default()
}

/// A little-endian `i32` at `offset` of the buffer.
fn int_at(buf: &[u8; MAX_REQUEST], offset: usize) -> i32 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&buf[offset..offset + 4]);
    i32::from_le_bytes(bytes)
}

/// The body: from offset 12 up to the first NUL, never including the last byte read
/// (vanilla's `PktUtils.stringFromByteArray`), decoded as UTF-8 with replacement characters.
/// A read too short to hold a body is a parse error, which closes the connection.
fn body(buf: &[u8; MAX_REQUEST], read: usize) -> std::io::Result<String> {
    const OFFSET: usize = 12;
    let max = read - 1;
    let mut end = OFFSET.min(max);
    while buf[end] != 0 && end < max {
        end += 1;
    }
    if end < OFFSET {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request too short for a body",
        ));
    }
    Ok(String::from_utf8_lossy(&buf[OFFSET..end]).into_owned())
}

/// Sends a command's output in fragments of at most [`FRAGMENT_UNITS`] UTF-16 units (at
/// least one packet). A surrogate pair is never split (vanilla would send two `?`).
async fn send_response(stream: &mut TcpStream, id: i32, text: &str) -> std::io::Result<()> {
    for fragment in fragments(text) {
        send(stream, id, TYPE_RESPONSE, fragment).await?;
    }
    Ok(())
}

/// Splits `text` into pieces of at most [`FRAGMENT_UNITS`] UTF-16 units; one empty piece for
/// an empty text.
pub fn fragments(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (index, c) in text.char_indices() {
        let width = c.len_utf16();
        if units + width > FRAGMENT_UNITS {
            pieces.push(&text[start..index]);
            start = index;
            units = 0;
        }
        units += width;
    }
    if start < text.len() || pieces.is_empty() {
        pieces.push(&text[start..]);
    }
    pieces
}

/// Sends one packet.
async fn send(stream: &mut TcpStream, id: i32, kind: i32, body: &str) -> std::io::Result<()> {
    stream.write_all(&encode(id, kind, body)).await
}

/// One packet's bytes.
pub fn encode(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let body = body.as_bytes();
    let length = i32::try_from(body.len() + 10).unwrap_or(i32::MAX);
    let mut packet = Vec::with_capacity(body.len() + 14);
    packet.extend_from_slice(&length.to_le_bytes());
    packet.extend_from_slice(&id.to_le_bytes());
    packet.extend_from_slice(&kind.to_le_bytes());
    packet.extend_from_slice(body);
    packet.extend_from_slice(&[0, 0]);
    packet
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;

    /// Answers every command with a fixed text and records what it ran.
    struct Echo {
        answer: String,
        seen: Mutex<Vec<(u64, String)>>,
    }

    impl RconGateway for Echo {
        fn command(&self, id: u64, command: String, reply: flume::Sender<String>) {
            self.seen.lock().unwrap().push((id, command.clone()));
            let _ = reply.send(if self.answer.is_empty() {
                format!("ran {command}")
            } else {
                self.answer.clone()
            });
        }
    }

    /// Like [`start`], with the failed-auth delay, attempt limit and idle timeout shrunk
    /// to test size.
    async fn start_tuned(
        delay: Duration,
        max_failed: u32,
        idle: Duration,
    ) -> (SocketAddr, Arc<Echo>) {
        let gateway = Arc::new(Echo {
            answer: String::new(),
            seen: Mutex::new(Vec::new()),
        });
        let mut server = RconServer::bind(
            RconSettings {
                bind: "127.0.0.1:0".parse().unwrap(),
                password: "secret".to_owned(),
            },
            gateway.clone(),
        )
        .await
        .unwrap()
        .unwrap();
        let shared = Arc::get_mut(&mut server.shared).unwrap();
        shared.auth_failure_delay = delay;
        shared.max_failed_auth = max_failed;
        shared.idle_timeout = idle;
        let addr = server.local_addr().unwrap();
        tokio::spawn(server.run(std::future::pending()));
        (addr, gateway)
    }

    async fn start(answer: &str) -> (SocketAddr, Arc<Echo>) {
        let gateway = Arc::new(Echo {
            answer: answer.to_owned(),
            seen: Mutex::new(Vec::new()),
        });
        let server = RconServer::bind(
            RconSettings {
                bind: "127.0.0.1:0".parse().unwrap(),
                password: "secret".to_owned(),
            },
            gateway.clone(),
        )
        .await
        .unwrap()
        .unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(server.run(std::future::pending()));
        (addr, gateway)
    }

    async fn read_packet(stream: &mut TcpStream) -> (i32, i32, String) {
        let mut header = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut header))
            .await
            .unwrap()
            .unwrap();
        let length = usize::try_from(i32::from_le_bytes(header)).unwrap();
        let mut rest = vec![0u8; length];
        stream.read_exact(&mut rest).await.unwrap();
        let id = i32::from_le_bytes(rest[0..4].try_into().unwrap());
        let kind = i32::from_le_bytes(rest[4..8].try_into().unwrap());
        assert_eq!(&rest[length - 2..], &[0, 0]);
        let body = String::from_utf8(rest[8..length - 2].to_vec()).unwrap();
        (id, kind, body)
    }

    async fn request(stream: &mut TcpStream, id: i32, kind: i32, body: &str) {
        stream.write_all(&encode(id, kind, body)).await.unwrap();
    }

    async fn closed(stream: &mut TcpStream) -> bool {
        let mut byte = [0u8; 1];
        matches!(
            tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte)).await,
            Ok(Ok(0) | Err(_))
        )
    }

    #[tokio::test]
    async fn login_and_commands() {
        let (addr, gateway) = start("").await;
        let mut stream = TcpStream::connect(addr).await.unwrap();

        // Unauthenticated commands get the failure answer and run nothing.
        request(&mut stream, 5, TYPE_COMMAND, "list").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (-1, TYPE_COMMAND, String::new())
        );

        request(&mut stream, 6, TYPE_AUTH, "wrong").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (-1, TYPE_COMMAND, String::new())
        );
        request(&mut stream, 7, TYPE_AUTH, "secret").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (7, TYPE_COMMAND, String::new())
        );

        request(&mut stream, 8, TYPE_COMMAND, "list").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (8, TYPE_RESPONSE, "ran list".to_owned())
        );
        // Blank commands are answered empty without running.
        request(&mut stream, 9, TYPE_COMMAND, "  ").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (9, TYPE_RESPONSE, String::new())
        );
        request(&mut stream, 10, 7, "").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (10, TYPE_RESPONSE, "Unknown request 7".to_owned())
        );
        request(&mut stream, 11, -2, "").await;
        assert_eq!(
            read_packet(&mut stream).await,
            (11, TYPE_RESPONSE, "Unknown request fffffffe".to_owned())
        );

        let seen = gateway.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1, "list");
    }

    /// Connections that never log in are limited; one that logs in no longer counts.
    #[tokio::test]
    async fn connections_without_a_login_are_limited() {
        let (addr, _gateway) = start("").await;
        let mut admin = TcpStream::connect(addr).await.unwrap();
        request(&mut admin, 1, TYPE_AUTH, "secret").await;
        assert_eq!(read_packet(&mut admin).await.0, 1);

        let mut open = Vec::new();
        for id in 0..MAX_UNAUTHENTICATED {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            request(&mut stream, 2, TYPE_COMMAND, "list").await;
            assert_eq!(read_packet(&mut stream).await.0, -1, "connection {id}");
            open.push(stream);
        }
        let mut refused = TcpStream::connect(addr).await.unwrap();
        assert!(closed(&mut refused).await, "one too many");

        // The one that logged in still works.
        request(&mut admin, 3, TYPE_COMMAND, "list").await;
        assert_eq!(read_packet(&mut admin).await.0, 3);
    }

    #[tokio::test]
    async fn a_wrong_password_logs_out() {
        let (addr, gateway) = start("").await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        request(&mut stream, 1, TYPE_AUTH, "secret").await;
        read_packet(&mut stream).await;
        request(&mut stream, 2, TYPE_AUTH, "").await;
        assert_eq!(read_packet(&mut stream).await.0, -1);
        request(&mut stream, 3, TYPE_COMMAND, "list").await;
        assert_eq!(read_packet(&mut stream).await.0, -1);
        assert!(gateway.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn long_output_is_split_into_4096_unit_fragments() {
        let answer = "é".repeat(FRAGMENT_UNITS) + "tail";
        let (addr, _) = start(&answer).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        request(&mut stream, 1, TYPE_AUTH, "secret").await;
        read_packet(&mut stream).await;
        request(&mut stream, 2, TYPE_COMMAND, "big").await;
        let (id, kind, first) = read_packet(&mut stream).await;
        assert_eq!((id, kind), (2, TYPE_RESPONSE));
        assert_eq!(first, "é".repeat(FRAGMENT_UNITS));
        assert_eq!(read_packet(&mut stream).await.2, "tail");
    }

    #[tokio::test]
    async fn malformed_reads_close_the_connection() {
        let (addr, _) = start("").await;
        // A length that does not match the read.
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut packet = encode(1, TYPE_AUTH, "secret");
        packet[0] = 99;
        stream.write_all(&packet).await.unwrap();
        assert!(closed(&mut stream).await);
        // Two packets in one read.
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut both = encode(1, TYPE_AUTH, "secret");
        both.extend(encode(2, TYPE_COMMAND, "list"));
        stream.write_all(&both).await.unwrap();
        assert!(closed(&mut stream).await);
        // Fewer than 10 bytes.
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(&[5, 0, 0, 0, 1]).await.unwrap();
        assert!(closed(&mut stream).await);
    }

    #[tokio::test]
    async fn failed_auth_is_delayed_and_the_connection_is_limited() {
        let (addr, _gateway) =
            start_tuned(Duration::from_millis(250), 3, Duration::from_secs(60)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();

        let started = std::time::Instant::now();
        request(&mut stream, 1, TYPE_AUTH, "wrong").await;
        assert_eq!(read_packet(&mut stream).await.0, -1);
        assert!(
            started.elapsed() >= Duration::from_millis(240),
            "a failed login is answered only after the delay"
        );

        // Two more failures reach the limit; the third failure answer closes the connection.
        request(&mut stream, 2, TYPE_AUTH, "wrong").await;
        assert_eq!(read_packet(&mut stream).await.0, -1);
        request(&mut stream, 3, TYPE_AUTH, "wrong").await;
        assert_eq!(read_packet(&mut stream).await.0, -1);
        assert!(
            closed(&mut stream).await,
            "the connection closes at the limit"
        );
    }

    #[tokio::test]
    async fn a_successful_auth_before_the_limit_still_works() {
        let (addr, gateway) =
            start_tuned(Duration::from_millis(20), 3, Duration::from_secs(60)).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        request(&mut stream, 1, TYPE_AUTH, "wrong").await;
        assert_eq!(read_packet(&mut stream).await.0, -1);
        request(&mut stream, 2, TYPE_AUTH, "secret").await;
        assert_eq!(read_packet(&mut stream).await.0, 2);
        request(&mut stream, 3, TYPE_COMMAND, "list").await;
        assert_eq!(read_packet(&mut stream).await.2, "ran list");
        assert_eq!(gateway.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_idle_connection_without_a_login_times_out() {
        let (addr, _gateway) = start_tuned(Duration::ZERO, 3, Duration::from_millis(150)).await;
        let mut silent = TcpStream::connect(addr).await.unwrap();
        assert!(
            closed(&mut silent).await,
            "a connection silent past the idle timeout is closed"
        );
    }

    #[tokio::test]
    async fn a_logged_in_connection_may_stay_silent() {
        let idle = Duration::from_millis(150);
        let (addr, _gateway) = start_tuned(Duration::ZERO, 3, idle).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        request(&mut stream, 1, TYPE_AUTH, "secret").await;
        assert_eq!(read_packet(&mut stream).await.0, 1);
        tokio::time::sleep(idle * 4).await;
        request(&mut stream, 2, TYPE_COMMAND, "list").await;
        assert_eq!(read_packet(&mut stream).await.2, "ran list");
    }

    #[test]
    fn fragments_respect_utf16_units() {
        assert_eq!(fragments(""), vec![""]);
        assert_eq!(fragments("abc"), vec!["abc"]);
        let exact = "a".repeat(FRAGMENT_UNITS);
        assert_eq!(fragments(&exact), vec![exact.as_str()]);
        let over = "a".repeat(FRAGMENT_UNITS + 1);
        assert_eq!(fragments(&over).len(), 2);
        // A surrogate pair at the boundary moves to the next fragment.
        let pair = "a".repeat(FRAGMENT_UNITS - 1) + "\u{1F600}";
        let pieces = fragments(&pair);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[1], "\u{1F600}");
    }

    #[test]
    fn packets_are_little_endian_with_two_nuls() {
        assert_eq!(
            encode(7, TYPE_COMMAND, "ab"),
            vec![12, 0, 0, 0, 7, 0, 0, 0, 2, 0, 0, 0, b'a', b'b', 0, 0]
        );
    }

    #[tokio::test]
    async fn an_empty_password_disables_rcon() {
        let gateway = Arc::new(Echo {
            answer: String::new(),
            seen: Mutex::new(Vec::new()),
        });
        let server = RconServer::bind(
            RconSettings {
                bind: "127.0.0.1:0".parse().unwrap(),
                password: String::new(),
            },
            gateway,
        )
        .await
        .unwrap();
        assert!(server.is_none());
    }
}
