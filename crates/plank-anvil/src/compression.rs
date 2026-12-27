//! Region record compressions (R6): the compression id stored in front of every chunk record,
//! and the codecs behind them.
//!
//! * **Writing** follows the bytes Paper 26.3 produces: gzip with vanilla's
//!   `GZIPOutputStream` header (`1f 8b 08 00 00 00 00 00 00 ff`), zlib at the default level
//!   (`78 9C`), raw bytes, or lz4-java's `LZ4Block` framing ([`crate::lz4block_compress`]).
//! * **Reading** is a *prefix* decoder ([`RegionCompression::decompress_prefix`]): it returns
//!   every byte produced before the first error together with that error. Vanilla parses
//!   exactly one NBT root from the stream and never reaches the trailer, so a damaged Adler-32,
//!   CRC-32 or LZ4 end mark after a complete root must not make a chunk unreadable (R3). The
//!   caller parses the root from the prefix and decides.
//! * Decompression is streamed in 64 KiB steps through a caller-given limit (none for the world),
//!   so a compression bomb fails with an error instead of exhausting memory. The limit error
//!   has the kind [`io::ErrorKind::FileTooLarge`], so callers can tell it from damage.

use std::io::{self, Read, Write};

use flate2::read::MultiGzDecoder;
use flate2::{Compression, Decompress, FlushDecompress, GzBuilder, Status};
use libdeflater::{CompressionLvl, Compressor};
use tracing::warn;

use crate::lz4block::{lz4block_compress, lz4block_decompress_prefix};

/// The size of one decompression step (vanilla streams through 64 KiB buffers as well).
const STEP: usize = 64 * 1024;

/// The deflate level of gzip and zlib records: Java's `Deflater.DEFAULT_COMPRESSION` is
/// zlib's level 6, which also gives the `78 9C` zlib header Paper's records start with.
const DEFLATE_LEVEL: u32 = 6;

/// The operating-system byte of the gzip header. Java's `GZIPOutputStream` (JDK 16 and later)
/// writes 255, "unknown".
const GZIP_OS_UNKNOWN: u8 = 0xff;

/// A region record compression. The discriminants are the stored ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum RegionCompression {
    /// 1: gzip (Paper's `region-file-compression=gzip`).
    Gzip = 1,
    /// 2: zlib, the default (`deflate`).
    #[default]
    Zlib = 2,
    /// 3: uncompressed (`none`).
    None = 3,
    /// 4: lz4-java's `LZ4Block` framing (`lz4`).
    Lz4 = 4,
}

impl RegionCompression {
    /// Every compression, in id order.
    pub const ALL: [Self; 4] = [Self::Gzip, Self::Zlib, Self::None, Self::Lz4];

    /// The stored id.
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// The compression with a stored id; `None` for unknown ids (including vanilla's custom
    /// id 127), which make a record unreadable.
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            1 => Some(Self::Gzip),
            2 => Some(Self::Zlib),
            3 => Some(Self::None),
            4 => Some(Self::Lz4),
            _ => None,
        }
    }

    /// The compression named by the `region-file-compression` server property (`deflate`,
    /// `gzip`, `none`, `lz4`); `None` for any other value (the caller warns and uses
    /// deflate, see [`Self::from_property_or_default`]).
    pub fn from_property(value: &str) -> Option<Self> {
        match value {
            "deflate" => Some(Self::Zlib),
            "gzip" => Some(Self::Gzip),
            "none" => Some(Self::None),
            "lz4" => Some(Self::Lz4),
            _ => None,
        }
    }

    /// [`Self::from_property`], falling back to deflate with a warning for an invalid value,
    /// as vanilla's `RegionFileVersion.configure` does (R6).
    pub fn from_property_or_default(value: &str) -> Self {
        Self::from_property(value).unwrap_or_else(|| {
            warn!("Invalid region-file-compression value '{value}', using deflate");
            Self::Zlib
        })
    }

    /// The `region-file-compression` value that selects this compression.
    pub const fn property_name(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Zlib => "deflate",
            Self::None => "none",
            Self::Lz4 => "lz4",
        }
    }

    /// Compresses a chunk's NBT bytes into a record payload.
    ///
    /// The encoders write into memory, so an error is not expected in practice; it is still
    /// reported rather than hidden, and the caller treats it as an encoding failure.
    pub fn compress(self, raw: &[u8]) -> io::Result<Vec<u8>> {
        RegionCompressor::new().compress(self, raw)
    }

    /// Decompresses a record payload until its end, an error or `limit` bytes, returning the
    /// bytes produced and the error that stopped it, if any (R3).
    ///
    /// * gzip accepts multi-member streams, like Java's `GZIPInputStream`; a damaged CRC-32 or
    ///   length trailer is an error after all the data.
    /// * zlib verifies the Adler-32 trailer and reports a stream that ends early.
    /// * `LZ4Block` verifies every block checksum and requires the end mark.
    /// * Going past `limit` returns the first `limit` bytes and an error of kind
    ///   [`io::ErrorKind::FileTooLarge`].
    pub fn decompress_prefix(self, data: &[u8], limit: usize) -> (Vec<u8>, Option<io::Error>) {
        match self {
            Self::Gzip => read_prefix(MultiGzDecoder::new(data), limit),
            Self::Zlib => inflate_zlib_prefix(data, limit),
            Self::None => {
                if data.len() > limit {
                    (data[..limit].to_vec(), Some(limit_exceeded(limit)))
                } else {
                    (data.to_vec(), None)
                }
            }
            Self::Lz4 => lz4block_decompress_prefix(data, limit),
        }
    }
}

/// A reusable region-record compressor: one per chunk worker, so libdeflate's state and
/// tables are allocated once instead of once per saved chunk.
pub struct RegionCompressor {
    compressor: Compressor,
    /// Output buffer kept between records up to [`SCRATCH_CAP`]: a fresh bound-sized
    /// allocation per save goes through the allocator (and, above its mmap threshold, the
    /// kernel) again for every chunk.
    scratch: Vec<u8>,
}

/// Largest output buffer kept between records; bigger payloads take a temporary one.
const SCRATCH_CAP: usize = 256 * 1024;

impl Default for RegionCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl RegionCompressor {
    /// A compressor at the level Plank has always written ([`DEFLATE_LEVEL`]).
    pub fn new() -> Self {
        let level =
            CompressionLvl::new(i32::try_from(DEFLATE_LEVEL).unwrap_or(6)).unwrap_or_default();
        Self {
            compressor: Compressor::new(level),
            scratch: Vec::new(),
        }
    }

    /// [`RegionCompression::compress`] with the compressor's state kept between records.
    pub fn compress(&mut self, compression: RegionCompression, raw: &[u8]) -> io::Result<Vec<u8>> {
        match compression {
            // gzip keeps flate2: its output carries Java's `GZIPOutputStream` header exactly.
            RegionCompression::Gzip => {
                let mut encoder = GzBuilder::new()
                    .mtime(0)
                    .operating_system(GZIP_OS_UNKNOWN)
                    .write(
                        Vec::with_capacity(raw.len() / 4 + 64),
                        Compression::new(DEFLATE_LEVEL),
                    );
                encoder.write_all(raw)?;
                encoder.finish()
            }
            RegionCompression::Zlib => {
                let bound = self.compressor.zlib_compress_bound(raw.len());
                if bound <= SCRATCH_CAP {
                    self.scratch.resize(bound, 0);
                    let written = self
                        .compressor
                        .zlib_compress(raw, &mut self.scratch)
                        .map_err(|e| {
                            io::Error::other(format!("libdeflate could not compress: {e:?}"))
                        })?;
                    Ok(self.scratch[..written].to_vec())
                } else {
                    let mut out = vec![0u8; bound];
                    let written = self.compressor.zlib_compress(raw, &mut out).map_err(|e| {
                        io::Error::other(format!("libdeflate could not compress: {e:?}"))
                    })?;
                    out.truncate(written);
                    Ok(out)
                }
            }
            RegionCompression::None => Ok(raw.to_vec()),
            RegionCompression::Lz4 => Ok(lz4block_compress(raw)),
        }
    }
}

/// The error returned when decompressed data would exceed `limit` bytes.
pub(crate) fn limit_exceeded(limit: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("more than {limit} bytes once decompressed"),
    )
}

/// Appends `chunk` to `out` without going past `limit`; `false` (after filling `out` up to
/// `limit`) when the chunk did not fit.
pub(crate) fn append_limited(out: &mut Vec<u8>, chunk: &[u8], limit: usize) -> bool {
    let room = limit.saturating_sub(out.len());
    if chunk.len() > room {
        out.extend_from_slice(&chunk[..room]);
        false
    } else {
        out.extend_from_slice(chunk);
        true
    }
}

/// Reads `reader` to its end in 64 KiB steps, stopping at the first error or past `limit`.
fn read_prefix(mut reader: impl Read, limit: usize) -> (Vec<u8>, Option<io::Error>) {
    let mut out = Vec::new();
    let mut buffer = vec![0u8; STEP];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return (out, None),
            Ok(n) => {
                if !append_limited(&mut out, &buffer[..n], limit) {
                    return (out, Some(limit_exceeded(limit)));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return (out, Some(e)),
        }
    }
}

/// Inflates a zlib stream with the low-level decompressor, so a stream that stops before its
/// end (a truncated payload) is reported instead of looking like a clean end of data, as
/// Java's `InflaterInputStream` does ("Unexpected end of ZLIB input stream").
fn inflate_zlib_prefix(data: &[u8], limit: usize) -> (Vec<u8>, Option<io::Error>) {
    let mut inflater = Decompress::new(true);
    let mut out = Vec::new();
    let mut buffer = vec![0u8; STEP];
    let mut consumed = 0usize;
    loop {
        let input = data.get(consumed..).unwrap_or_default();
        let before_in = inflater.total_in();
        let before_out = inflater.total_out();
        let status = inflater.decompress(input, &mut buffer, FlushDecompress::None);
        let read = usize::try_from(inflater.total_in() - before_in).unwrap_or(usize::MAX);
        let produced = usize::try_from(inflater.total_out() - before_out).unwrap_or(usize::MAX);
        consumed = consumed.saturating_add(read);
        if !append_limited(&mut out, &buffer[..produced.min(STEP)], limit) {
            return (out, Some(limit_exceeded(limit)));
        }
        match status {
            Ok(Status::StreamEnd) => return (out, None),
            Ok(Status::Ok | Status::BufError) => {
                if read == 0 && produced == 0 {
                    let error = io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "unexpected end of the zlib stream",
                    );
                    return (out, Some(error));
                }
            }
            Err(e) => {
                return (out, Some(io::Error::new(io::ErrorKind::InvalidData, e)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        // Compressible but not trivial: a slowly changing pattern.
        (0..len)
            .map(|i| u8::try_from((i * 7) % 13 + i / 1000).unwrap_or(0))
            .collect()
    }

    #[test]
    fn ids_and_property_names() {
        for compression in RegionCompression::ALL {
            assert_eq!(
                RegionCompression::from_id(compression.id()),
                Some(compression)
            );
            assert_eq!(
                RegionCompression::from_property(compression.property_name()),
                Some(compression)
            );
        }
        assert_eq!(RegionCompression::Gzip.id(), 1);
        assert_eq!(RegionCompression::Zlib.id(), 2);
        assert_eq!(RegionCompression::None.id(), 3);
        assert_eq!(RegionCompression::Lz4.id(), 4);
        assert_eq!(RegionCompression::from_id(0), None);
        assert_eq!(RegionCompression::from_id(9), None);
        assert_eq!(RegionCompression::from_id(127), None);
        assert_eq!(RegionCompression::default(), RegionCompression::Zlib);
        assert_eq!(
            RegionCompression::from_property("deflate"),
            Some(RegionCompression::Zlib)
        );
        assert_eq!(
            RegionCompression::from_property("gzip"),
            Some(RegionCompression::Gzip)
        );
        assert_eq!(
            RegionCompression::from_property("none"),
            Some(RegionCompression::None)
        );
        assert_eq!(
            RegionCompression::from_property("lz4"),
            Some(RegionCompression::Lz4)
        );
        assert_eq!(RegionCompression::from_property("zstd"), None);
        assert_eq!(RegionCompression::from_property("DEFLATE"), None);
    }

    #[test]
    fn invalid_property_values_fall_back_to_deflate() {
        assert_eq!(
            RegionCompression::from_property_or_default("lz4"),
            RegionCompression::Lz4
        );
        assert_eq!(
            RegionCompression::from_property_or_default("zstd"),
            RegionCompression::Zlib
        );
        assert_eq!(
            RegionCompression::from_property_or_default(""),
            RegionCompression::Zlib
        );
    }

    #[test]
    fn every_compression_round_trips() {
        for len in [0, 1, 4095, 65_536, 65_537, 200_000] {
            let raw = sample(len);
            for compression in RegionCompression::ALL {
                let packed = compression.compress(&raw).unwrap();
                let (unpacked, error) = compression.decompress_prefix(&packed, 1 << 30);
                assert!(error.is_none(), "{compression:?} {len}: {error:?}");
                assert_eq!(unpacked, raw, "{compression:?} {len}");
            }
        }
    }

    #[test]
    fn headers_match_what_paper_writes() {
        let raw = sample(1000);
        let gzip = RegionCompression::Gzip.compress(&raw).unwrap();
        assert_eq!(
            gzip[..10],
            [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]
        );
        let zlib = RegionCompression::Zlib.compress(&raw).unwrap();
        assert_eq!(zlib[..2], [0x78, 0x9c]);
        assert_eq!(RegionCompression::None.compress(&raw).unwrap(), raw);
        let lz4 = RegionCompression::Lz4.compress(&raw).unwrap();
        assert_eq!(&lz4[..8], b"LZ4Block");
    }

    #[test]
    fn the_limit_stops_decompression() {
        let raw = sample(300_000);
        for compression in RegionCompression::ALL {
            let packed = compression.compress(&raw).unwrap();
            let (prefix, error) = compression.decompress_prefix(&packed, 100_000);
            let error = error.unwrap_or_else(|| panic!("{compression:?}: no limit error"));
            assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{compression:?}");
            assert_eq!(prefix, raw[..100_000], "{compression:?}");

            // Exactly at the limit is fine.
            let (all, error) = compression.decompress_prefix(&packed, raw.len());
            assert!(error.is_none(), "{compression:?}: {error:?}");
            assert_eq!(all, raw);
        }
    }

    #[test]
    fn damaged_trailers_keep_the_prefix() {
        let raw = sample(50_000);

        let mut zlib = RegionCompression::Zlib.compress(&raw).unwrap();
        let last = zlib.len() - 1;
        zlib[last] ^= 0x55; // Adler-32
        let (prefix, error) = RegionCompression::Zlib.decompress_prefix(&zlib, 1 << 30);
        assert!(error.is_some());
        assert_eq!(prefix, raw);

        let mut gzip = RegionCompression::Gzip.compress(&raw).unwrap();
        let crc = gzip.len() - 8;
        gzip[crc] ^= 0x55; // CRC-32
        let (prefix, error) = RegionCompression::Gzip.decompress_prefix(&gzip, 1 << 30);
        assert!(error.is_some());
        assert_eq!(prefix, raw);
    }

    #[test]
    fn truncated_streams_are_reported() {
        let raw = sample(50_000);
        for compression in [
            RegionCompression::Gzip,
            RegionCompression::Zlib,
            RegionCompression::Lz4,
        ] {
            let packed = compression.compress(&raw).unwrap();
            let (prefix, error) =
                compression.decompress_prefix(&packed[..packed.len() / 2], 1 << 30);
            assert!(error.is_some(), "{compression:?}");
            assert!(prefix.len() < raw.len(), "{compression:?}");
            assert_eq!(prefix, raw[..prefix.len()], "{compression:?}");
        }
        // Without its trailer (4 bytes) a zlib stream still yields all its data.
        let zlib = RegionCompression::Zlib.compress(&raw).unwrap();
        let (prefix, error) =
            RegionCompression::Zlib.decompress_prefix(&zlib[..zlib.len() - 4], 1 << 30);
        assert!(error.is_some());
        assert_eq!(prefix, raw);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        let garbage = [0x13u8, 0x37, 0xde, 0xad, 0xbe, 0xef];
        for compression in [
            RegionCompression::Gzip,
            RegionCompression::Zlib,
            RegionCompression::Lz4,
        ] {
            let (_, error) = compression.decompress_prefix(&garbage, 1 << 30);
            assert!(error.is_some(), "{compression:?}");
            let (_, error) = compression.decompress_prefix(&[], 1 << 30);
            assert!(error.is_some(), "{compression:?} on empty input");
        }
    }
}
