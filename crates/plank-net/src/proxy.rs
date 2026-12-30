//! `HAProxy` PROXY protocol v1 (text) and v2 (binary), Paper's `proxies.proxy-protocol`.
//!
//! When enabled, every connection must begin with a header: the server reads it before the
//! Minecraft handshake and uses the forwarded client address everywhere the socket peer would
//! otherwise be used. A missing, truncated or malformed header closes the connection; there is
//! no fallback to the socket address.
//!
//! The accepted forms match Paper's Netty `HAProxyMessageDecoder`:
//!
//! * v1 `PROXY TCP4|TCP6 <src> <dst> <sport> <dport>\r\n` (at most 107 bytes with the CRLF);
//! * v2 with the binary signature, a `PROXY` or `LOCAL` command and a TCP/UDP IPv4 or IPv6
//!   address block; extra length is skipped as TLV data;
//! * v2 `LOCAL` (health checks) keeps the socket address, like Paper, which only replaces the
//!   address for a `PROXY` command;
//! * v1 `UNKNOWN`, v2 `PROXY` with an unspecified family and Unix-domain addresses carry no
//!   client IP. Paper closes the first two (its handler cannot build an address from the null
//!   source) and cannot use a Unix path either, so all three are rejected here.
//!
//! Reads are bounded (107 bytes for v1, 16 KiB for v2), happen in the
//! per-connection task rather than the accept loop, and share the login deadline.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::Instant;

/// The 12-byte binary signature of a v2 header.
const V2_SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";

/// The longest accepted v1 header, CRLF included (the spec's line limit).
const V1_MAX_LEN: usize = 107;

/// The fixed part of a v2 header: signature, version/command, family/protocol and length.
const V2_FIXED_LEN: usize = 16;

/// The largest accepted v2 header, fixed part included. Real headers are far smaller; the
/// margin is for TLS TLVs.
const V2_MAX_LEN: usize = 16 * 1024;

/// What the header says about the connection's remote address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Header {
    /// A `PROXY` header with a usable client address.
    Forwarded(SocketAddr),
    /// A v2 `LOCAL` header: the connection comes from the proxy itself, keep the socket peer.
    Local,
}

/// Why a PROXY header could not be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    /// The socket failed while reading the header.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// The login deadline expired before the header was complete.
    #[error("timed out")]
    Timeout,
    /// The peer closed the connection before the header was complete.
    #[error("closed by peer")]
    Closed,
    /// The header is present but invalid.
    #[error("malformed PROXY header: {0}")]
    Malformed(&'static str),
    /// The header names no client IP address (`PROXY` command only).
    #[error("the PROXY header carries no client address")]
    NoAddress,
    /// The header uses an address family the server cannot use (Unix-domain sockets).
    #[error("unsupported PROXY address family")]
    UnsupportedFamily,
}

type Result<T> = std::result::Result<T, Error>;

/// Which header form the first bytes announced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    V1,
    V2,
}

/// Reads one PROXY header from `reader`.
///
/// Returns the header and any bytes read past it (the beginning of the Minecraft handshake),
/// which the caller must queue before reading packets. Every read is bounded by `deadline`.
pub(crate) async fn read<R>(reader: &mut R, deadline: Instant) -> Result<(Header, Vec<u8>)>
where
    R: AsyncRead + Unpin,
{
    let mut buf: Vec<u8> = Vec::with_capacity(V2_FIXED_LEN);
    let mut form = None;
    loop {
        // Netty decides the form from the first 12 bytes and rejects anything else right
        // away, so a direct client (or garbage) is closed instead of waiting for the
        // login deadline.
        if form.is_none() && buf.len() >= V2_SIGNATURE.len() {
            form = Some(if buf.starts_with(&V2_SIGNATURE) {
                Form::V2
            } else if buf.starts_with(b"PROXY ") {
                Form::V1
            } else {
                return Err(Error::Malformed("not a PROXY protocol header"));
            });
        }
        match form {
            Some(Form::V2) if buf.len() >= V2_FIXED_LEN => {
                let length = usize::from(u16::from_be_bytes([buf[14], buf[15]]));
                let total = V2_FIXED_LEN + length;
                if total > V2_MAX_LEN {
                    return Err(Error::Malformed("v2 header longer than 16 KiB"));
                }
                if buf.len() >= total {
                    let header = parse(&buf[..total])?;
                    return Ok((header, buf.split_off(total)));
                }
            }
            Some(Form::V1) => {
                if let Some(end) = find_crlf(&buf) {
                    let total = end + 2;
                    if total > V1_MAX_LEN {
                        return Err(Error::Malformed("v1 header longer than 107 bytes"));
                    }
                    let header = parse(&buf[..total])?;
                    return Ok((header, buf.split_off(total)));
                }
                if buf.len() >= V1_MAX_LEN {
                    return Err(Error::Malformed("v1 header longer than 107 bytes"));
                }
            }
            _ => {}
        }

        let mut chunk = [0u8; 256];
        let read = tokio::time::timeout_at(deadline, reader.read(&mut chunk))
            .await
            .map_err(|_| Error::Timeout)??;
        if read == 0 {
            return Err(Error::Closed);
        }
        buf.extend_from_slice(&chunk[..read]);
        // V2_MAX_LEN bounds v2 and V1_MAX_LEN bounds v1, so the buffer cannot grow
        // past one chunk beyond the largest header.
        if buf.len() > V2_MAX_LEN + chunk.len() {
            return Err(Error::Malformed("header too long"));
        }
    }
}

/// The first `\r\n` in `buf`, if any.
fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|pair| pair == b"\r\n")
}

/// Parses one complete header (v1 including its CRLF, or v2 including its length block).
fn parse(header: &[u8]) -> Result<Header> {
    if header.starts_with(&V2_SIGNATURE) {
        parse_v2(header)
    } else {
        parse_v1(header)
    }
}

/// Parses a v1 text header (`PROXY ...\r\n`).
fn parse_v1(header: &[u8]) -> Result<Header> {
    let Some(line) = header.strip_suffix(b"\r\n") else {
        return Err(Error::Malformed("v1 header does not end with CRLF"));
    };
    if line.len() + 2 > V1_MAX_LEN {
        return Err(Error::Malformed("v1 header longer than 107 bytes"));
    }
    let Ok(text) = std::str::from_utf8(line) else {
        return Err(Error::Malformed("v1 header is not ASCII"));
    };
    let parts: Vec<&str> = text.split(' ').collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return Err(Error::Malformed("v1 header has empty fields"));
    }
    if parts[0] != "PROXY" {
        return Err(Error::Malformed("unknown v1 identifier"));
    }
    match parts[1] {
        "UNKNOWN" => Err(Error::NoAddress),
        "TCP4" | "TCP6" => {
            if parts.len() != 6 {
                return Err(Error::Malformed("v1 TCP header needs six fields"));
            }
            let (source, _destination) = if parts[1] == "TCP4" {
                (
                    IpAddr::V4(parse_v4(parts[2])?),
                    IpAddr::V4(parse_v4(parts[3])?),
                )
            } else {
                (
                    IpAddr::V6(parse_v6(parts[2])?),
                    IpAddr::V6(parse_v6(parts[3])?),
                )
            };
            // Netty (and so Paper) rejects port 0 in v1.
            let source_port = parse_v1_port(parts[4])?;
            parse_v1_port(parts[5])?;
            Ok(Header::Forwarded(SocketAddr::new(source, source_port)))
        }
        _ => Err(Error::Malformed("unsupported v1 protocol")),
    }
}

fn parse_v4(text: &str) -> Result<Ipv4Addr> {
    text.parse()
        .map_err(|_| Error::Malformed("invalid IPv4 address"))
}

fn parse_v6(text: &str) -> Result<Ipv6Addr> {
    text.parse()
        .map_err(|_| Error::Malformed("invalid IPv6 address"))
}

fn parse_v1_port(text: &str) -> Result<u16> {
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(Error::Malformed("invalid v1 port")),
    }
}

/// Parses a v2 binary header.
fn parse_v2(header: &[u8]) -> Result<Header> {
    if header.len() < V2_FIXED_LEN || !header.starts_with(&V2_SIGNATURE) {
        return Err(Error::Malformed("truncated v2 signature"));
    }
    let version_command = header[12];
    if version_command >> 4 != 2 {
        return Err(Error::Malformed("unsupported v2 version"));
    }
    match version_command & 0x0f {
        // LOCAL: a health check from the proxy itself; Paper keeps the socket address.
        0 => return Ok(Header::Local),
        1 => {}
        _ => return Err(Error::Malformed("unknown v2 command")),
    }

    let length = usize::from(u16::from_be_bytes([header[14], header[15]]));
    if header.len() != V2_FIXED_LEN + length {
        return Err(Error::Malformed("v2 length does not match the header"));
    }
    let info = &header[V2_FIXED_LEN..];
    let (source, address_len) = match header[13] {
        // TCP or UDP over IPv4: 4+4 address bytes and two ports.
        0x11 | 0x12 => {
            if info.len() < 12 {
                return Err(Error::Malformed("incomplete v2 IPv4 address block"));
            }
            (
                IpAddr::V4(Ipv4Addr::new(info[0], info[1], info[2], info[3])),
                12,
            )
        }
        // TCP or UDP over IPv6.
        0x21 | 0x22 => {
            if info.len() < 36 {
                return Err(Error::Malformed("incomplete v2 IPv6 address block"));
            }
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(&info[..16]);
            (IpAddr::V6(Ipv6Addr::from(bytes)), 36)
        }
        // PROXY with no address information: Paper cannot build an address and closes.
        0x00 => return Err(Error::NoAddress),
        // Unix-domain sockets: valid in the protocol, but no client IP for bans or logs.
        0x31 | 0x32 => return Err(Error::UnsupportedFamily),
        _ => return Err(Error::Malformed("unknown v2 address family")),
    };
    let source_port = u16::from_be_bytes([info[address_len - 4], info[address_len - 3]]);
    let _destination_port = u16::from_be_bytes([info[address_len - 2], info[address_len - 1]]);
    validate_tlvs(&info[address_len..])?;
    Ok(Header::Forwarded(SocketAddr::new(source, source_port)))
}

/// Walks the TLVs after the address block so a bad length is rejected instead of silently
/// swallowing part of the handshake. Their contents are not used.
fn validate_tlvs(mut rest: &[u8]) -> Result<()> {
    while rest.len() >= 3 {
        let kind = rest[0];
        let length = usize::from(u16::from_be_bytes([rest[1], rest[2]]));
        rest = &rest[3..];
        if length > rest.len() {
            return Err(Error::Malformed("v2 TLV longer than the header"));
        }
        // Netty's minimum for the SSL TLV; every other type is opaque here.
        if kind == 0x20 && length < 5 {
            return Err(Error::Malformed("v2 SSL TLV too short"));
        }
        rest = &rest[length..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    fn v1(text: &str) -> Vec<u8> {
        format!("{text}\r\n").into_bytes()
    }

    fn v2(version_command: u8, family: u8, info: &[u8], tlvs: &[u8]) -> Vec<u8> {
        let length = u16::try_from(info.len() + tlvs.len()).unwrap();
        let mut header = Vec::new();
        header.extend_from_slice(&V2_SIGNATURE);
        header.push(version_command);
        header.push(family);
        header.extend_from_slice(&length.to_be_bytes());
        header.extend_from_slice(info);
        header.extend_from_slice(tlvs);
        header
    }

    fn v4(
        source: [u8; 4],
        destination: [u8; 4],
        source_port: u16,
        destination_port: u16,
    ) -> Vec<u8> {
        let mut info = Vec::new();
        info.extend_from_slice(&source);
        info.extend_from_slice(&destination);
        info.extend_from_slice(&source_port.to_be_bytes());
        info.extend_from_slice(&destination_port.to_be_bytes());
        info
    }

    fn v6(source: [u8; 16], destination: [u8; 16]) -> Vec<u8> {
        let mut info = Vec::new();
        info.extend_from_slice(&source);
        info.extend_from_slice(&destination);
        info.extend_from_slice(&25565u16.to_be_bytes());
        info.extend_from_slice(&25565u16.to_be_bytes());
        info
    }

    #[test]
    fn v1_tcp4_is_forwarded() {
        assert_eq!(
            parse(&v1("PROXY TCP4 192.0.2.10 198.51.100.1 51000 25565")).unwrap(),
            Header::Forwarded("192.0.2.10:51000".parse().unwrap())
        );
    }

    #[test]
    fn v1_tcp6_is_forwarded() {
        assert_eq!(
            parse(&v1("PROXY TCP6 2001:db8::10 2001:db8::1 51000 25565")).unwrap(),
            Header::Forwarded("[2001:db8::10]:51000".parse().unwrap())
        );
    }

    #[test]
    fn v1_unknown_carries_no_address() {
        assert!(matches!(parse(&v1("PROXY UNKNOWN")), Err(Error::NoAddress)));
        assert!(matches!(
            parse(&v1("PROXY UNKNOWN 1.2.3.4 5.6.7.8 1 2")),
            Err(Error::NoAddress)
        ));
    }

    #[test]
    fn v2_proxy_ipv4_is_forwarded() {
        let header = v2(
            0x21,
            0x11,
            &v4([203, 0, 113, 7], [192, 0, 2, 1], 51000, 25565),
            &[],
        );
        assert_eq!(
            parse(&header).unwrap(),
            Header::Forwarded("203.0.113.7:51000".parse().unwrap())
        );
    }

    #[test]
    fn v2_proxy_ipv6_is_forwarded() {
        let mut source = [0u8; 16];
        source[0] = 0x20;
        source[1] = 0x01;
        source[2] = 0x0d;
        source[3] = 0xb8;
        source[15] = 7;
        let header = v2(0x21, 0x21, &v6(source, [0u8; 16]), &[]);
        assert_eq!(
            parse(&header).unwrap(),
            Header::Forwarded("[2001:db8::7]:25565".parse().unwrap())
        );
    }

    #[test]
    fn v2_udp_addresses_are_accepted_like_paper() {
        let header = v2(
            0x21,
            0x12,
            &v4([203, 0, 113, 8], [192, 0, 2, 1], 51000, 25565),
            &[],
        );
        assert_eq!(
            parse(&header).unwrap(),
            Header::Forwarded("203.0.113.8:51000".parse().unwrap())
        );
    }

    #[test]
    fn v2_local_keeps_the_socket_address() {
        assert_eq!(parse(&v2(0x20, 0x00, &[], &[])).unwrap(), Header::Local);
        // LOCAL ignores the address block, as Netty does.
        let header = v2(0x20, 0x11, &v4([203, 0, 113, 9], [192, 0, 2, 1], 1, 2), &[]);
        assert_eq!(parse(&header).unwrap(), Header::Local);
    }

    #[test]
    fn v2_tlvs_are_skipped() {
        let tlvs = [
            0x04, 0x00, 0x03, b'a', b'b', b'c', 0x20, 0x00, 0x05, 1, 2, 3, 4, 5,
        ];
        let header = v2(
            0x21,
            0x11,
            &v4([203, 0, 113, 10], [192, 0, 2, 1], 51000, 25565),
            &tlvs,
        );
        assert_eq!(
            parse(&header).unwrap(),
            Header::Forwarded("203.0.113.10:51000".parse().unwrap())
        );
    }

    #[test]
    fn malformed_v1_headers_are_rejected() {
        for text in [
            "PROXY",
            "NOTPROXY TCP4 192.0.2.1 192.0.2.2 1 2",
            "PROXY TCP5 192.0.2.1 192.0.2.2 1 2",
            "PROXY TCP4 192.0.2.1 192.0.2.2 1",
            "PROXY TCP4 192.0.2.1 192.0.2.2 0 2",
            "PROXY TCP4 192.0.2.1 192.0.2.2 1 70000",
            "PROXY TCP4 192.0.2.999 192.0.2.2 1 2",
            "PROXY TCP6 192.0.2.1 192.0.2.2 1 2",
            "PROXY TCP4  192.0.2.2 1 2",
        ] {
            assert!(parse(&v1(text)).is_err(), "{text:?} must be rejected");
        }
        assert!(matches!(
            parse(b"PROXY TCP4 192.0.2.1 192.0.2.2 1 2\n"),
            Err(Error::Malformed(_))
        ));
    }

    #[test]
    fn overlong_v1_header_is_rejected() {
        let mut text = String::from("PROXY UNKNOWN ");
        text.push_str(&"x".repeat(V1_MAX_LEN));
        assert!(matches!(parse(&v1(&text)), Err(Error::Malformed(_))));
    }

    #[test]
    fn malformed_v2_headers_are_rejected() {
        let valid = v4([203, 0, 113, 7], [192, 0, 2, 1], 51000, 25565);
        // Wrong signature: parsed as v1 garbage.
        assert!(parse(b"\r\n\r\n\0\r\nQUIT?\x21\x11\0\x0c").is_err());
        // Bad version (3), bad command (2), bad family (0x13).
        assert!(parse(&v2(0x31, 0x11, &valid, &[])).is_err());
        assert!(parse(&v2(0x22, 0x11, &valid, &[])).is_err());
        assert!(parse(&v2(0x21, 0x13, &valid, &[])).is_err());
        // No client address.
        assert!(matches!(
            parse(&v2(0x21, 0x00, &[], &[])),
            Err(Error::NoAddress)
        ));
        assert!(matches!(
            parse(&v2(0x21, 0x31, &[0u8; 216], &[])),
            Err(Error::UnsupportedFamily)
        ));
        // Address block shorter than the family needs.
        assert!(parse(&v2(0x21, 0x11, &valid[..8], &[])).is_err());
        // Truncated header (length says 12, only 8 present).
        let mut truncated = v2(0x21, 0x11, &valid, &[]);
        truncated.truncate(truncated.len() - 1);
        assert!(matches!(parse(&truncated), Err(Error::Malformed(_))));
        // TLV longer than the header and an SSL TLV shorter than its fixed part.
        assert!(parse(&v2(0x21, 0x11, &valid, &[0x04, 0x00, 0x09, 1])).is_err());
        assert!(parse(&v2(0x21, 0x11, &valid, &[0x20, 0x00, 0x02, 1, 2])).is_err());
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(parse(b"hello world\r\n").is_err());
        assert!(parse(b"\xff\xfe\xfd\r\n").is_err());
    }

    #[tokio::test]
    async fn reader_returns_leftover_handshake_bytes() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let mut header = v1("PROXY TCP4 192.0.2.10 198.51.100.1 51000 25565");
        header.extend_from_slice(b"handshake");
        client.write_all(&header).await.unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(1);
        let (parsed, rest) = read(&mut server, deadline).await.unwrap();
        assert_eq!(
            parsed,
            Header::Forwarded("192.0.2.10:51000".parse().unwrap())
        );
        assert_eq!(rest, b"handshake");
    }

    #[tokio::test]
    async fn reader_rejects_a_non_proxy_prefix_without_waiting() {
        let (mut client, mut server) = tokio::io::duplex(256);
        client.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
        // A deadline far away: the 12-byte prefix alone must be enough to fail closed.
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        assert!(matches!(
            read(&mut server, deadline).await,
            Err(Error::Malformed(_))
        ));
    }

    #[tokio::test]
    async fn reader_times_out_on_a_truncated_header() {
        let (mut client, mut server) = tokio::io::duplex(256);
        client.write_all(b"PROXY TCP4 192.0.2.10").await.unwrap();
        let deadline = Instant::now() + std::time::Duration::from_millis(20);
        assert!(matches!(
            read(&mut server, deadline).await,
            Err(Error::Timeout)
        ));
    }

    #[tokio::test]
    async fn reader_refuses_a_v2_header_over_16_kib_without_waiting() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let mut header = V2_SIGNATURE.to_vec();
        header.extend_from_slice(&[0x21, 0x11]);
        header.extend_from_slice(&20_000u16.to_be_bytes());
        client.write_all(&header).await.unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        assert!(matches!(
            read(&mut server, deadline).await,
            Err(Error::Malformed(_))
        ));
    }

    #[tokio::test]
    async fn reader_rejects_a_v2_header_that_never_completes() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let mut header = v2(0x21, 0x11, &v4([203, 0, 113, 7], [192, 0, 2, 1], 1, 2), &[]);
        header.truncate(20);
        client.write_all(&header).await.unwrap();
        let deadline = Instant::now() + std::time::Duration::from_millis(20);
        assert!(matches!(
            read(&mut server, deadline).await,
            Err(Error::Timeout)
        ));
    }
}
