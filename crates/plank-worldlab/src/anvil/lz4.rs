//! lz4-java's `LZ4Block` stream format (region compression 4) and the xxHash32 it uses as a
//! block checksum, written from the format descriptions (no LZ4 dependency).
//!
//! A stream is a sequence of blocks, each with a 21-byte header followed by `compressedLen`
//! bytes:
//!
//! | bytes | field |
//! |---|---|
//! | 0..8 | magic `LZ4Block` |
//! | 8 | token: method (`0x10` raw, `0x20` LZ4) plus level (block size `1 << (10 + level)`) |
//! | 9..13 | `compressedLen` (i32 LE) |
//! | 13..17 | `decompressedLen` (i32 LE) |
//! | 17..21 | xxHash32 (seed [`super::LZ4_BLOCK_SEED`]) of the decompressed bytes `& 0x0FFFFFFF` (LE) |
//!
//! A block with `decompressedLen == 0` (lz4-java writes token `0x16`, zero lengths and checksum)
//! ends the stream. LZ4-method blocks hold one raw LZ4 *block* (not the LZ4 frame format).

use anyhow::{Result, bail, ensure};

use super::LZ4_BLOCK_SEED;

/// `LZ4Block` magic.
const MAGIC: &[u8; 8] = b"LZ4Block";
/// Header bytes per block.
const HEADER_BYTES: usize = 21;
/// Token method: stored without compression.
const METHOD_RAW: u8 = 0x10;
/// Token method: raw LZ4 block.
const METHOD_LZ4: u8 = 0x20;
/// Block size exponent base (`COMPRESSION_LEVEL_BASE`).
const LEVEL_BASE: u32 = 10;
/// Mask lz4-java applies to the streaming xxHash32 value.
const CHECKSUM_MASK: u32 = 0x0FFF_FFFF;
/// Minimum match length of the LZ4 block format.
const MIN_MATCH: usize = 4;

/// Decodes an lz4-java `LZ4Block` stream (checksums verified).
///
/// The stream ends at the empty end block; input that ends exactly at a block boundary
/// without one is also accepted (a reader that stops once the NBT is complete never looks
/// further). Allocations are bounded by the declared lengths, which are checked against the
/// block size limit of the token and the remaining input.
pub fn lz4_block_decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    let mut block = 0usize;
    while !rest.is_empty() {
        ensure!(
            rest.len() >= HEADER_BYTES,
            "LZ4Block {block}: truncated header ({} bytes)",
            rest.len()
        );
        ensure!(&rest[..8] == MAGIC, "LZ4Block {block}: bad magic");
        let token = rest[8];
        let method = token & 0xF0;
        let level = u32::from(token & 0x0F);
        let compressed_len = le_i32(&rest[9..13]);
        let decompressed_len = le_i32(&rest[13..17]);
        let checksum = le_i32(&rest[17..21]);
        let max_block = 1i64 << (LEVEL_BASE + level);
        ensure!(
            compressed_len >= 0
                && decompressed_len >= 0
                && i64::from(decompressed_len) <= max_block
                && (decompressed_len == 0) == (compressed_len == 0)
                && (method != METHOD_RAW || compressed_len == decompressed_len),
            "LZ4Block {block}: corrupted header (token {token:#04x}, compressed {compressed_len}, \
             decompressed {decompressed_len})"
        );
        rest = &rest[HEADER_BYTES..];
        if decompressed_len == 0 {
            ensure!(checksum == 0, "LZ4Block {block}: end block with a checksum");
            return Ok(out);
        }
        let compressed_len = usize::try_from(compressed_len)?;
        let decompressed_len = usize::try_from(decompressed_len)?;
        ensure!(
            compressed_len <= rest.len(),
            "LZ4Block {block}: {compressed_len} compressed bytes declared, {} left",
            rest.len()
        );
        let (payload, tail) = rest.split_at(compressed_len);
        let start = out.len();
        match method {
            METHOD_RAW => out.extend_from_slice(payload),
            METHOD_LZ4 => decode_raw_block(payload, decompressed_len, &mut out)
                .map_err(|e| e.context(format!("LZ4Block {block}")))?,
            _ => bail!("LZ4Block {block}: unknown method in token {token:#04x}"),
        }
        let actual = xxhash32(&out[start..], LZ4_BLOCK_SEED) & CHECKSUM_MASK;
        ensure!(
            i64::from(actual) == i64::from(checksum),
            "LZ4Block {block}: checksum mismatch (stored {checksum:#010x}, computed {actual:#010x})"
        );
        rest = tail;
        block += 1;
    }
    Ok(out)
}

fn le_i32(bytes: &[u8]) -> i32 {
    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Decodes one raw LZ4 block that must produce exactly `size` bytes and consume all of
/// `input`, appending to `out` (earlier bytes of `out` are not referenced: matches stay
/// inside the block, as lz4-java's block decompressor requires).
fn decode_raw_block(input: &[u8], size: usize, out: &mut Vec<u8>) -> Result<()> {
    let base = out.len();
    let end = base + size;
    out.reserve(size);
    let mut ip = 0usize;
    loop {
        let Some(&token) = input.get(ip) else {
            bail!("input ended before the output was complete");
        };
        ip += 1;
        let literals = extend_length(input, &mut ip, usize::from(token >> 4))?;
        ensure!(
            ip + literals <= input.len() && out.len() + literals <= end,
            "literal run of {literals} bytes overflows the block"
        );
        out.extend_from_slice(&input[ip..ip + literals]);
        ip += literals;
        if out.len() == end {
            break;
        }
        ensure!(ip + 2 <= input.len(), "input ended inside a match offset");
        let offset = usize::from(u16::from_le_bytes([input[ip], input[ip + 1]]));
        ip += 2;
        ensure!(
            offset != 0 && offset <= out.len() - base,
            "match offset {offset} outside the block"
        );
        let length = extend_length(input, &mut ip, usize::from(token & 0x0F))? + MIN_MATCH;
        ensure!(
            out.len() + length <= end,
            "match of {length} bytes overflows the block"
        );
        let from = out.len() - offset;
        // Byte by byte: matches may overlap their own output (run-length style).
        for i in 0..length {
            let byte = out[from + i];
            out.push(byte);
        }
    }
    ensure!(
        ip == input.len(),
        "{} compressed bytes left after the block",
        input.len() - ip
    );
    Ok(())
}

/// Adds the LZ4 length extension bytes (`255, 255, ..., <255`) to a 4-bit length of 15.
fn extend_length(input: &[u8], ip: &mut usize, nibble: usize) -> Result<usize> {
    let mut length = nibble;
    if nibble == 15 {
        loop {
            let Some(&byte) = input.get(*ip) else {
                bail!("input ended inside a length extension");
            };
            *ip += 1;
            length += usize::from(byte);
            if byte != 255 {
                break;
            }
        }
    }
    Ok(length)
}

const PRIME1: u32 = 0x9E37_79B1;
const PRIME2: u32 = 0x85EB_CA77;
const PRIME3: u32 = 0xC2B2_AE3D;
const PRIME4: u32 = 0x27D4_EB2F;
const PRIME5: u32 = 0x1656_67B1;

/// xxHash32 of `data` with `seed` (the reference algorithm).
pub fn xxhash32(data: &[u8], seed: u32) -> u32 {
    fn round(acc: u32, lane: u32) -> u32 {
        acc.wrapping_add(lane.wrapping_mul(PRIME2))
            .rotate_left(13)
            .wrapping_mul(PRIME1)
    }
    fn lane(bytes: &[u8]) -> u32 {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    let mut rest = data;
    let mut hash = if data.len() >= 16 {
        let mut v = [
            seed.wrapping_add(PRIME1).wrapping_add(PRIME2),
            seed.wrapping_add(PRIME2),
            seed,
            seed.wrapping_sub(PRIME1),
        ];
        while rest.len() >= 16 {
            for (i, acc) in v.iter_mut().enumerate() {
                *acc = round(*acc, lane(&rest[i * 4..]));
            }
            rest = &rest[16..];
        }
        v[0].rotate_left(1)
            .wrapping_add(v[1].rotate_left(7))
            .wrapping_add(v[2].rotate_left(12))
            .wrapping_add(v[3].rotate_left(18))
    } else {
        seed.wrapping_add(PRIME5)
    };
    // The length is added modulo 2^32, as in the reference implementation.
    #[allow(clippy::cast_possible_truncation)]
    let length = data.len() as u32;
    hash = hash.wrapping_add(length);
    while rest.len() >= 4 {
        hash = hash
            .wrapping_add(lane(rest).wrapping_mul(PRIME3))
            .rotate_left(17)
            .wrapping_mul(PRIME4);
        rest = &rest[4..];
    }
    for &byte in rest {
        hash = hash
            .wrapping_add(u32::from(byte).wrapping_mul(PRIME5))
            .rotate_left(11)
            .wrapping_mul(PRIME1);
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(PRIME2);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(PRIME3);
    hash ^= hash >> 16;
    hash
}

/// Test helpers: an `LZ4Block` writer (raw blocks and literal-only LZ4 blocks), shared with
/// the region reader tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// One `LZ4Block` block with the given method holding `data` (`0x16` raw or `0x26` with a
    /// single literal-only LZ4 sequence).
    pub(crate) fn block(data: &[u8], method: u8) -> Vec<u8> {
        let payload = if method == METHOD_RAW {
            data.to_vec()
        } else {
            literal_only(data)
        };
        let mut out = MAGIC.to_vec();
        out.push(method | 6);
        out.extend_from_slice(&i32::try_from(payload.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&i32::try_from(data.len()).unwrap().to_le_bytes());
        let checksum = xxhash32(data, LZ4_BLOCK_SEED) & CHECKSUM_MASK;
        out.extend_from_slice(&checksum.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    /// lz4-java's end mark.
    pub(crate) fn end_mark() -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.push(METHOD_RAW | 6);
        out.extend_from_slice(&[0; 12]);
        out
    }

    /// A whole stream: `data` split into blocks of at most 64 KiB, alternating raw and LZ4
    /// methods, plus the end mark.
    pub(crate) fn stream(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, chunk) in data.chunks(1 << 16).enumerate() {
            let method = if i % 2 == 0 { METHOD_LZ4 } else { METHOD_RAW };
            out.extend(block(chunk, method));
        }
        out.extend(end_mark());
        out
    }

    /// A raw LZ4 block with one sequence of literals only.
    pub(crate) fn literal_only(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if data.len() < 15 {
            out.push(u8::try_from(data.len()).unwrap() << 4);
        } else {
            out.push(0xF0);
            let mut rest = data.len() - 15;
            while rest >= 255 {
                out.push(255);
                rest -= 255;
            }
            out.push(u8::try_from(rest).unwrap());
        }
        out.extend_from_slice(data);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{block, end_mark, literal_only, stream};
    use super::*;

    fn fixture_input() -> Vec<u8> {
        (0..200_000usize)
            .map(|i| u8::try_from((i * 7) % 13 + i / 1000).unwrap())
            .collect()
    }

    #[test]
    fn xxhash32_known_vectors() {
        assert_eq!(xxhash32(b"", 0), 0x02CC_5D05);
        assert_eq!(xxhash32(b"a", 0), 0x550D_7456);
        assert_eq!(xxhash32(b"abc", 0), 0x32D1_53FF);
        // Longer than one 16-byte stripe, with a 4-byte tail and single bytes.
        assert_eq!(
            xxhash32(b"Nobody inspects the spammish repetition", 0),
            0xE229_3B2F
        );
    }

    #[test]
    fn decodes_the_lz4_java_fixture() {
        let fixture = include_bytes!("../../testdata/lz4java-200000.lz4b");
        // Four compressed 64 KiB blocks (token 0x26), then the end mark.
        assert_eq!(fixture[8], 0x26);
        assert_eq!(&fixture[fixture.len() - 21..], end_mark().as_slice());
        let decoded = lz4_block_decompress(fixture).unwrap();
        assert_eq!(decoded.len(), 200_000);
        assert_eq!(decoded, fixture_input());
    }

    #[test]
    fn decodes_raw_and_literal_blocks() {
        let data: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(lz4_block_decompress(&stream(&data)).unwrap(), data);
        // Without the end mark (the reader stops at a block boundary).
        let mut no_end = block(&data[..1000], METHOD_LZ4);
        no_end.extend(block(&data[1000..1010], METHOD_RAW));
        assert_eq!(lz4_block_decompress(&no_end).unwrap(), &data[..1010]);
        // Bytes after the end mark are ignored.
        let mut trailing = stream(b"hello");
        trailing.extend_from_slice(b"stale");
        assert_eq!(lz4_block_decompress(&trailing).unwrap(), b"hello");
        assert!(lz4_block_decompress(&end_mark()).unwrap().is_empty());
    }

    #[test]
    fn decodes_overlapping_matches() {
        // "ab" then a match of offset 2, length 8 → "ababababab".
        let input = [0x24, b'a', b'b', 2, 0, 0x10, b'!'];
        let mut out = Vec::new();
        decode_raw_block(&input, 11, &mut out).unwrap();
        assert_eq!(out, b"ababababab!");
    }

    #[test]
    fn rejects_bad_checksum() {
        let mut bad = block(b"some chunk bytes", METHOD_LZ4);
        bad[17] ^= 1;
        let error = lz4_block_decompress(&bad).unwrap_err();
        assert!(format!("{error:#}").contains("checksum"), "{error:#}");
    }

    #[test]
    fn rejects_corrupt_streams() {
        // Bad magic.
        let mut bad = block(b"x", METHOD_RAW);
        bad[0] = b'X';
        assert!(lz4_block_decompress(&bad).is_err());
        // Truncated header and truncated payload.
        assert!(lz4_block_decompress(&block(b"abc", METHOD_RAW)[..10]).is_err());
        let full = block(b"abcdef", METHOD_RAW);
        assert!(lz4_block_decompress(&full[..full.len() - 1]).is_err());
        // Raw block whose lengths differ.
        let mut raw = block(b"abcdef", METHOD_RAW);
        raw[13] = 5;
        assert!(lz4_block_decompress(&raw).is_err());
        // Declared size above the token's block size (level 0 = 1 KiB).
        let mut big = block(&[0; 2000], METHOD_RAW);
        big[8] = METHOD_RAW;
        assert!(lz4_block_decompress(&big).is_err());
        // Unknown method.
        let mut method = block(b"abc", METHOD_RAW);
        method[8] = 0x36;
        assert!(lz4_block_decompress(&method).is_err());
        // Match offset before the start of the block.
        let mut out = Vec::new();
        assert!(decode_raw_block(&[0x10, b'a', 5, 0], 5, &mut out).is_err());
        // Compressed bytes left over.
        let mut extra = literal_only(b"abc");
        extra.push(0);
        assert!(decode_raw_block(&extra, 3, &mut Vec::new()).is_err());
    }
}
