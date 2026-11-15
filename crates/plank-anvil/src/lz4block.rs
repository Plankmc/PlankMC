//! lz4-java's `LZ4BlockOutputStream` framing (region compression id 4, R6).
//!
//! Paper's `region-file-compression=lz4` writes chunk records with lz4-java 1.10.1's
//! `new LZ4BlockOutputStream(out)`: the input is cut into blocks of at most 64 KiB and each
//! block is stored behind a 21-byte header:
//!
//! | bytes  | field |
//! |--------|-------|
//! | 0..8   | magic `LZ4Block` |
//! | 8      | token: method (`0x20` LZ4, `0x10` raw) \| level (`log2(block size) - 10`, 6 for 64 KiB) |
//! | 9..13  | compressed length, little-endian |
//! | 13..17 | decompressed length, little-endian |
//! | 17..21 | `xxh32(block, 0x9747B28C) & 0x0FFFFFFF`, little-endian |
//!
//! A block that LZ4 cannot shrink is stored raw (token `0x16`). The stream ends with an
//! empty block: the magic, token `0x16` and three zero integers. This is *not* the standard
//! LZ4 frame format, so it is implemented here on top of the plain LZ4 block codec.
//!
//! Decoding follows `LZ4BlockInputStream`'s checks: the magic, a known method, lengths that
//! fit the block size of the token's level, raw blocks with equal lengths, an LZ4 block that
//! decodes to exactly its stated length, a matching checksum, and an end mark with a zero
//! checksum. Like lz4-java, a block whose checksum fails is not delivered, a missing end mark
//! is an error ("Stream ended prematurely"), and bytes after the end mark are ignored.

use std::io;

use xxhash_rust::xxh32::xxh32;

use crate::compression::{append_limited, limit_exceeded};

/// The block magic.
const MAGIC: &[u8; 8] = b"LZ4Block";

/// The length of a block header.
const HEADER_LEN: usize = 21;

/// Token method of an LZ4-compressed block.
const METHOD_LZ4: u8 = 0x20;

/// Token method of a block stored raw.
const METHOD_RAW: u8 = 0x10;

/// The block size written: lz4-java's default, 64 KiB.
const BLOCK_SIZE: usize = 1 << 16;

/// The token level of 64 KiB blocks (`log2(65536) - 10`).
const LEVEL_64K: u8 = 6;

/// The level of a token is `log2(block size) - LEVEL_BASE`.
const LEVEL_BASE: u32 = 10;

/// lz4-java's default checksum seed.
const CHECKSUM_SEED: u32 = 0x9747_B28C;

/// lz4-java keeps only the low 28 bits of the hash (`StreamingXXHash32.asChecksum`).
const CHECKSUM_MASK: u32 = 0x0FFF_FFFF;

/// The checksum lz4-java stores for a block: `xxh32(raw, 0x9747B28C) & 0x0FFFFFFF`.
pub(crate) fn block_checksum(raw: &[u8]) -> u32 {
    xxh32(raw, CHECKSUM_SEED) & CHECKSUM_MASK
}

/// Compresses `raw` into `LZ4Block` frames as lz4-java writes them: 64 KiB blocks, LZ4 when
/// it shrinks the block and raw otherwise, then the end mark. Empty input gives only the end
/// mark, as lz4-java does.
pub fn lz4block_compress(raw: &[u8]) -> Vec<u8> {
    let blocks = raw.len().div_ceil(BLOCK_SIZE) + 1;
    let mut out = Vec::with_capacity(raw.len() / 2 + blocks * HEADER_LEN);
    for block in raw.chunks(BLOCK_SIZE) {
        let compressed = lz4_flex::block::compress(block);
        let (method, body) = if compressed.len() >= block.len() {
            (METHOD_RAW, block)
        } else {
            (METHOD_LZ4, compressed.as_slice())
        };
        push_header(
            &mut out,
            method | LEVEL_64K,
            body.len(),
            block.len(),
            block_checksum(block),
        );
        out.extend_from_slice(body);
    }
    push_header(&mut out, METHOD_RAW | LEVEL_64K, 0, 0, 0);
    out
}

/// Decompresses `LZ4Block` frames until the end mark, an error or `limit` bytes, returning the
/// bytes produced and the error that stopped it, if any. Going past `limit` returns the first
/// `limit` bytes and an error of kind [`io::ErrorKind::FileTooLarge`].
pub fn lz4block_decompress_prefix(data: &[u8], limit: usize) -> (Vec<u8>, Option<io::Error>) {
    let mut out = Vec::new();
    let mut at = 0usize;
    loop {
        match next_block(data, at) {
            Ok(Block::End) => return (out, None),
            Ok(Block::Data { bytes, next }) => {
                if !append_limited(&mut out, &bytes, limit) {
                    return (out, Some(limit_exceeded(limit)));
                }
                at = next;
            }
            Err(error) => return (out, Some(error)),
        }
    }
}

/// One decoded block.
enum Block {
    /// The end mark.
    End,
    /// A data block and the offset of the next block.
    Data { bytes: Vec<u8>, next: usize },
}

/// Decodes the block at `at`.
fn next_block(data: &[u8], at: usize) -> io::Result<Block> {
    let rest = data.get(at..).unwrap_or_default();
    if rest.is_empty() {
        return Err(corrupt(at, "the stream ended before its end mark"));
    }
    let Some((header, rest)) = rest.split_first_chunk::<HEADER_LEN>() else {
        return Err(corrupt(at, "the block header is truncated"));
    };
    if header[..8] != MAGIC[..] {
        return Err(corrupt(at, "bad block magic"));
    }
    let token = header[8];
    let method = token & 0xf0;
    if method != METHOD_LZ4 && method != METHOD_RAW {
        return Err(corrupt(
            at,
            &format!("unknown block method in token {token:#04x}"),
        ));
    }
    let compressed_len = i32::from_le_bytes([header[9], header[10], header[11], header[12]]);
    let original_len = i32::from_le_bytes([header[13], header[14], header[15], header[16]]);
    let check = u32::from_le_bytes([header[17], header[18], header[19], header[20]]);
    let max_block = 1i64 << (LEVEL_BASE + u32::from(token & 0x0f));
    if original_len < 0
        || compressed_len < 0
        || i64::from(original_len) > max_block
        || (original_len == 0) != (compressed_len == 0)
        || (method == METHOD_RAW && original_len != compressed_len)
    {
        return Err(corrupt(
            at,
            &format!(
                "inconsistent block lengths (compressed {compressed_len}, decompressed \
                 {original_len}, token {token:#04x})"
            ),
        ));
    }
    if original_len == 0 {
        if check != 0 {
            return Err(corrupt(at, "the end mark has a non-zero checksum"));
        }
        return Ok(Block::End);
    }
    // Both lengths are positive and at most 2^25 here.
    let compressed_len = usize::try_from(compressed_len).unwrap_or(usize::MAX);
    let original_len = usize::try_from(original_len).unwrap_or(usize::MAX);
    let Some(body) = rest.get(..compressed_len) else {
        return Err(corrupt(
            at,
            &format!(
                "the block needs {compressed_len} bytes, only {} remain",
                rest.len()
            ),
        ));
    };
    let bytes = if method == METHOD_RAW {
        body.to_vec()
    } else {
        let mut decoded = vec![0u8; original_len];
        match lz4_flex::block::decompress_into(body, &mut decoded) {
            Ok(n) if n == original_len => decoded,
            Ok(n) => {
                return Err(corrupt(
                    at,
                    &format!("the block decodes to {n} bytes instead of {original_len}"),
                ));
            }
            Err(e) => return Err(corrupt(at, &format!("invalid LZ4 data: {e}"))),
        }
    };
    if block_checksum(&bytes) != check {
        return Err(corrupt(at, "checksum mismatch"));
    }
    Ok(Block::Data {
        bytes,
        next: at + HEADER_LEN + compressed_len,
    })
}

/// Appends a block header.
fn push_header(out: &mut Vec<u8>, token: u8, compressed: usize, original: usize, check: u32) {
    out.extend_from_slice(MAGIC);
    out.push(token);
    out.extend_from_slice(&le_len(compressed));
    out.extend_from_slice(&le_len(original));
    out.extend_from_slice(&check.to_le_bytes());
}

/// A block length as stored. Blocks are at most 64 KiB, so the length always fits.
fn le_len(len: usize) -> [u8; 4] {
    u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes()
}

/// lz4-java's "Stream is corrupted", with the block offset and the reason.
fn corrupt(at: usize, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("LZ4Block stream is corrupted at byte {at}: {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// lz4-java's `Lz4Gen.java` pattern: `(byte) ((i * 7) % 13 + (i / 1000))`.
    #[allow(clippy::cast_possible_truncation)] // Java's `(byte)` cast keeps the low byte
    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| ((i * 7) % 13 + i / 1000) as u8).collect()
    }

    /// `Lz4Gen.java`'s xorshift32 bytes (incompressible).
    #[allow(clippy::cast_possible_truncation)] // Java's `(byte)` cast keeps the low byte
    fn xorshift32(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    /// The tokens of every block in a stream.
    fn tokens(stream: &[u8]) -> Vec<u8> {
        let mut at = 0;
        let mut out = Vec::new();
        while at + HEADER_LEN <= stream.len() {
            out.push(stream[at + 8]);
            let len = u32::from_le_bytes(stream[at + 9..at + 13].try_into().unwrap());
            at += HEADER_LEN + len as usize;
        }
        out
    }

    #[test]
    fn empty_input_is_only_the_end_mark() {
        let stream = lz4block_compress(&[]);
        let mut end = b"LZ4Block".to_vec();
        end.push(0x16);
        end.extend_from_slice(&[0; 12]);
        assert_eq!(stream, end);
        let (out, error) = lz4block_decompress_prefix(&stream, 1 << 30);
        assert!(out.is_empty());
        assert!(error.is_none());
    }

    #[test]
    fn compressible_blocks_use_lz4_and_incompressible_blocks_are_raw() {
        let compressible = lz4block_compress(&pattern(200_000));
        assert_eq!(tokens(&compressible), [0x26, 0x26, 0x26, 0x26, 0x16]);

        let mut mixed = xorshift32(65_536, 0x1234_5678);
        mixed.extend_from_slice(&pattern(4464));
        let stream = lz4block_compress(&mixed);
        assert_eq!(tokens(&stream), [0x16, 0x26, 0x16]);
        // The raw block is the input itself behind a header.
        assert_eq!(stream[HEADER_LEN..HEADER_LEN + 65_536], mixed[..65_536]);
        let (out, error) = lz4block_decompress_prefix(&stream, 1 << 30);
        assert!(error.is_none());
        assert_eq!(out, mixed);
    }

    #[test]
    fn checksums_are_masked_xxhash32() {
        // xxh32 of the empty input with seed 0x9747B28C, masked to 28 bits.
        assert_eq!(block_checksum(&[]), xxh32(&[], 0x9747_B28C) & 0x0FFF_FFFF);
        assert!(block_checksum(&pattern(1000)) <= 0x0FFF_FFFF);
    }

    #[test]
    fn damage_is_detected() {
        let raw = pattern(150_000);
        let stream = lz4block_compress(&raw);
        let second = HEADER_LEN + u32::from_le_bytes(stream[9..13].try_into().unwrap()) as usize;

        // A bad checksum in the second block: only the first block is delivered.
        let mut bad = stream.clone();
        bad[second + 17] ^= 1;
        let (out, error) = lz4block_decompress_prefix(&bad, 1 << 30);
        assert!(error.unwrap().to_string().contains("checksum"));
        assert_eq!(out, raw[..65_536]);

        // Bad magic, unknown method, inconsistent lengths.
        for (offset, value) in [(second, b'X'), (second + 8, 0x36), (second + 16, 0x80)] {
            let mut bad = stream.clone();
            bad[offset] = value;
            let (out, error) = lz4block_decompress_prefix(&bad, 1 << 30);
            assert!(error.is_some(), "offset {offset}");
            assert_eq!(out, raw[..65_536]);
        }

        // Damaged LZ4 data in the first block.
        let mut bad = stream.clone();
        for byte in &mut bad[HEADER_LEN..HEADER_LEN + 40] {
            *byte = 0xff;
        }
        let (out, error) = lz4block_decompress_prefix(&bad, 1 << 30);
        assert!(error.is_some());
        assert!(out.is_empty());
    }

    #[test]
    fn the_end_mark_is_required_and_checked() {
        let raw = pattern(10_000);
        let stream = lz4block_compress(&raw);
        let end = stream.len() - HEADER_LEN;

        // Missing end mark (lz4-java: "Stream ended prematurely"), truncated end mark.
        for cut in [end, end + 5] {
            let (out, error) = lz4block_decompress_prefix(&stream[..cut], 1 << 30);
            assert!(error.is_some(), "cut {cut}");
            assert_eq!(out, raw);
        }
        // An end mark with a checksum is corrupt.
        let mut bad = stream.clone();
        bad[end + 17] = 1;
        let (out, error) = lz4block_decompress_prefix(&bad, 1 << 30);
        assert!(error.is_some());
        assert_eq!(out, raw);

        // Bytes after the end mark are ignored.
        let mut trailing = stream.clone();
        trailing.extend_from_slice(b"garbage");
        let (out, error) = lz4block_decompress_prefix(&trailing, 1 << 30);
        assert!(error.is_none());
        assert_eq!(out, raw);
    }

    #[test]
    fn the_limit_applies() {
        let raw = pattern(200_000);
        let stream = lz4block_compress(&raw);
        let (out, error) = lz4block_decompress_prefix(&stream, 70_000);
        assert_eq!(error.unwrap().kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(out, raw[..70_000]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        #[test]
        fn round_trips_up_to_300_kb(
            len in 0usize..300_000,
            seed in any::<u32>(),
            incompressible in any::<bool>(),
        ) {
            let raw = if incompressible {
                xorshift32(len, seed | 1)
            } else {
                pattern(len)
            };
            let stream = lz4block_compress(&raw);
            // Every block holds at most 64 KiB.
            let mut at = 0;
            while at + HEADER_LEN <= stream.len() {
                let compressed = u32::from_le_bytes(stream[at + 9..at + 13].try_into().unwrap());
                let original = u32::from_le_bytes(stream[at + 13..at + 17].try_into().unwrap());
                prop_assert!(original as usize <= BLOCK_SIZE);
                prop_assert!(compressed <= original);
                at += HEADER_LEN + compressed as usize;
            }
            prop_assert_eq!(at, stream.len());
            let (out, error) = lz4block_decompress_prefix(&stream, 1 << 30);
            prop_assert!(error.is_none());
            prop_assert_eq!(out, raw);
        }

        #[test]
        fn garbage_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let mut stream = b"LZ4Block".to_vec();
            stream.extend_from_slice(&bytes);
            let (out, _) = lz4block_decompress_prefix(&stream, 1 << 20);
            prop_assert!(out.len() <= 1 << 20);
            let _ = lz4block_decompress_prefix(&bytes, 1 << 20);
        }
    }
}
