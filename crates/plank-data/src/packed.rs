//! Packing `(id, JSON text)` entry pairs into one compact block and streaming
//! them back out.
//!
//! Tables read from the official server jar at start-up (the recipes, the
//! advancements and the loot tables) are handed over in this form: every entry, in the order
//! given, framed as two length-prefixed byte strings (identifier, then text) and
//! the whole sequence compressed as ONE deflate stream. Compressing the whole
//! sequence is what makes it small (a set of recipes larger than half a megabyte
//! of text compresses to a few dozen kilobytes; entry by entry it would not).
//! Only the block is kept in memory between the hand-over and the decode that
//! consumes it; unpacking streams entry by entry, so the plain texts are never
//! all in memory a second time either.

use std::io::{Read, Write};

/// The largest single entry (identifier or text) a block may name. A damaged
/// block whose length prefix claims more than this is an error, never an
/// allocation attempt.
const MAX_ENTRY_BYTES: usize = 64 * 1024 * 1024;

/// Packs `entries` into one compressed block, in the order given (see [`Packer`]).
pub fn pack_entries(
    entries: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<u8>, String> {
    let mut packer = Packer::new();
    for (id, text) in entries {
        packer.push(&id, &text)?;
    }
    packer.finish()
}

/// Builds one compressed block entry by entry, so a producer never has to hold all
/// entries at once. The block ends with the plain length of the framed sequence as
/// a trailer: unpacking checks the decoded length against it at the end marker, so
/// a block cut short by even its last byte (which may hold nothing but deflate
/// padding) is an error, never a silently shorter sequence.
pub struct Packer {
    encoder: flate2::write::DeflateEncoder<Vec<u8>>,
    plain_len: u64,
}

impl Default for Packer {
    fn default() -> Self {
        Self::new()
    }
}

impl Packer {
    /// An empty block.
    pub fn new() -> Self {
        Self {
            encoder: flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default()),
            plain_len: 0,
        }
    }

    /// Appends one entry.
    pub fn push(&mut self, id: &str, text: &str) -> Result<(), String> {
        write_entry(&mut self.encoder, id)
            .and_then(|()| write_entry(&mut self.encoder, text))
            .map_err(|error| format!("packing entries: {error}"))?;
        self.plain_len += 8 + (id.len() + text.len()) as u64;
        Ok(())
    }

    /// The finished block.
    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        // The end marker: unpacking stops cleanly only on it, so a block cut short
        // anywhere (even to nothing) is an error, never a shorter sequence.
        self.encoder
            .write_all(&u32::MAX.to_le_bytes())
            .map_err(|error| format!("packing entries: {error}"))?;
        let plain_len = self.plain_len + 4;
        let mut block = self
            .encoder
            .finish()
            .map_err(|error| format!("packing entries: {error}"))?;
        block.extend_from_slice(&plain_len.to_le_bytes());
        Ok(block)
    }
}

/// Writes one length-prefixed string of the packed framing.
fn write_entry(writer: &mut impl Write, text: &str) -> std::io::Result<()> {
    let len = u32::try_from(text.len()).map_err(std::io::Error::other)?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(text.as_bytes())
}

/// A stream of the entries of one packed block, unpacked one at a time. A
/// truncated or damaged block yields an error at the entry it fails on, never a
/// silently shorter sequence.
pub struct UnpackedEntries<'a> {
    decoder: flate2::read::DeflateDecoder<&'a [u8]>,
    /// The plain length the trailer names; the decoded length must match it at
    /// the end marker.
    expected_out: u64,
    finished: bool,
}

/// Unpacks the entries of `block` one at a time, in packed order.
pub fn unpack_entries(block: &[u8]) -> UnpackedEntries<'_> {
    let (deflate, expected_out) = match block.len().checked_sub(8) {
        Some(split) => (
            &block[..split],
            u64::from_le_bytes(block[split..].try_into().unwrap_or([0; 8])),
        ),
        None => (&[][..], u64::MAX),
    };
    UnpackedEntries {
        decoder: flate2::read::DeflateDecoder::new(deflate),
        expected_out,
        finished: false,
    }
}

impl Iterator for UnpackedEntries<'_> {
    type Item = Result<(String, String), String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        match read_entry(&mut self.decoder) {
            Ok(Some(id)) => match read_entry(&mut self.decoder) {
                Ok(Some(text)) => Some(Ok((id, text))),
                Ok(None) => {
                    self.finished = true;
                    Some(Err("packed entries: entry without its text".to_owned()))
                }
                Err(error) => {
                    self.finished = true;
                    Some(Err(error))
                }
            },
            Ok(None) => {
                self.finished = true;
                if self.decoder.total_out() == self.expected_out {
                    None
                } else {
                    Some(Err(format!(
                        "packed entries: decoded {} bytes, the trailer names {}",
                        self.decoder.total_out(),
                        self.expected_out
                    )))
                }
            }
            Err(error) => {
                self.finished = true;
                Some(Err(error))
            }
        }
    }
}

/// Reads one length-prefixed string, or `None` on the end marker. Running out
/// of stream anywhere else (a truncated block) is an error.
fn read_entry(decoder: &mut impl Read) -> Result<Option<String>, String> {
    let mut length = [0u8; 4];
    decoder
        .read_exact(&mut length)
        .map_err(|error| format!("packed entries: truncated block ({error})"))?;
    if length == u32::MAX.to_le_bytes() {
        return Ok(None);
    }
    let len = usize::try_from(u32::from_le_bytes(length))
        .map_err(|_| "packed entries: entry length does not fit".to_owned())?;
    if len > MAX_ENTRY_BYTES {
        return Err("packed entries: entry length is implausible".to_owned());
    }
    let mut bytes = vec![0u8; len];
    decoder
        .read_exact(&mut bytes)
        .map_err(|error| format!("unpacking entries: {error}"))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| format!("unpacking entries: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs() -> Vec<(String, String)> {
        vec![
            ("minecraft:a".to_owned(), "{}".to_owned()),
            (
                "minecraft:brewing/x".to_owned(),
                "{\"type\":\"minecraft:brewing\",\"note\":\"line\\nbreak\\ttab\"}".to_owned(),
            ),
            ("minecraft:z/y".to_owned(), "[]".to_owned()),
        ]
    }

    #[test]
    fn pack_then_unpack_gives_the_same_pairs_in_the_same_order() {
        let block = pack_entries(pairs()).unwrap();
        let unpacked: Vec<(String, String)> =
            unpack_entries(&block).collect::<Result<_, _>>().unwrap();
        assert_eq!(unpacked, pairs());
        // An empty set packs and unpacks as an empty sequence.
        let empty = pack_entries(Vec::<(String, String)>::new()).unwrap();
        assert_eq!(unpack_entries(&empty).count(), 0);
    }

    #[test]
    fn the_incremental_packer_gives_the_same_bytes_as_pack_entries() {
        let mut packer = Packer::new();
        for (id, text) in pairs() {
            packer.push(&id, &text).unwrap();
        }
        assert_eq!(packer.finish().unwrap(), pack_entries(pairs()).unwrap());
        assert_eq!(
            Packer::new().finish().unwrap(),
            pack_entries(Vec::<(String, String)>::new()).unwrap()
        );
    }

    #[test]
    fn a_truncated_block_is_an_error_never_fewer_entries() {
        let block = pack_entries(pairs()).unwrap();
        for cut in [block.len() - 1, block.len() / 2, 1, 0] {
            let result: Result<Vec<(String, String)>, String> =
                unpack_entries(&block[..cut]).collect();
            assert!(result.is_err(), "cut at {cut} of {} must fail", block.len());
        }
        // And a damaged middle byte must not silently yield the packed pairs.
        let mut damaged = block.clone();
        let mid = damaged.len() / 2;
        damaged[mid] ^= 0xff;
        let result: Result<Vec<(String, String)>, String> = unpack_entries(&damaged).collect();
        assert!(result.is_err() || result.unwrap() != pairs());
    }
}
