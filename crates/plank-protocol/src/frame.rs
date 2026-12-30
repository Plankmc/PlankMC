//! Framing and compression, as sans-IO state machines.
//!
//! On the wire every packet is a *frame*: a `VarInt` length (at most 3 bytes) followed by that
//! many bytes. Once compression is enabled the frame body is a `VarInt` "data length" followed
//! by either the raw packet (data length 0, for packets below the threshold) or the
//! zlib-compressed packet (data length = uncompressed size).
//!
//! Encryption (AES/CFB8) is a pure byte-stream transform applied *outside* framing, by the
//! network adapter, before bytes are queued into the decoder and after frames are encoded, with
//! one handover exception: [`FrameDecoder::decrypt_buffered`] transforms bytes queued before the
//! cipher switch, exactly once; every later read is decrypted by the caller.

use std::io::Read;

use bytes::{Buf, BytesMut};
use flate2::read::ZlibDecoder;
use libdeflater::{CompressionLvl, Compressor};

use crate::types::{VarInt, peek_varint};
use crate::{Decode, DecodeError, Encode};

/// The deflate level of compressed frame bodies: zlib's level 6, flate2's and Java's
/// `Deflater` default.
const DEFLATE_LEVEL: i32 = 6;

/// Largest frame body: the biggest value a 3-byte `VarInt` can hold.
pub const MAX_FRAME_LEN: usize = 2_097_151;
/// Largest accepted uncompressed packet (vanilla's `MAXIMUM_UNCOMPRESSED_LENGTH`).
pub const MAX_UNCOMPRESSED_LEN: usize = 8_388_608;

/// Framing errors. All of them are fatal for the connection.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The length prefix is longer than 3 bytes or otherwise malformed.
    #[error("malformed frame length")]
    BadLength,
    /// A frame of length zero.
    #[error("empty frame")]
    Empty,
    /// A frame larger than the decoder's limit ([`MAX_FRAME_LEN`] unless lowered).
    #[error("frame of {0} bytes is too large")]
    TooLarge(usize),
    /// A compressed packet declares a size below the threshold (vanilla rejects these).
    #[error("badly compressed packet: size {size} is below the threshold {threshold}")]
    BelowThreshold {
        /// Declared uncompressed size.
        size: usize,
        /// Negotiated threshold.
        threshold: usize,
    },
    /// The declared or actual uncompressed size is too large or does not match.
    #[error("invalid uncompressed size {0}")]
    BadUncompressedSize(usize),
    /// zlib failed.
    #[error("zlib: {0}")]
    Zlib(#[from] std::io::Error),
    /// The data length `VarInt` could not be decoded.
    #[error("decode: {0}")]
    Decode(#[from] DecodeError),
    /// A length prefix could not be encoded.
    #[error("encode: {0}")]
    Encode(#[from] crate::EncodeError),
}

/// Splits a decoded packet into its id and body.
pub fn split_packet_id(mut packet: &[u8]) -> Result<(i32, &[u8]), DecodeError> {
    let id = VarInt::decode(&mut packet)?.0;
    Ok((id, packet))
}

/// Incremental frame decoder: queue bytes as they arrive, then pull whole packets.
#[derive(Debug)]
pub struct FrameDecoder {
    buf: BytesMut,
    threshold: Option<usize>,
    cipher_applied: bool,
    max_frame: usize,
    max_uncompressed: usize,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self {
            buf: BytesMut::new(),
            threshold: None,
            cipher_applied: false,
            max_frame: MAX_FRAME_LEN,
            max_uncompressed: MAX_UNCOMPRESSED_LEN,
        }
    }
}

impl FrameDecoder {
    /// A decoder with compression disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables (`Some(threshold)`) or disables compression for subsequent frames.
    pub fn set_compression(&mut self, threshold: Option<usize>) {
        self.threshold = threshold;
    }

    /// Sets the largest frame body and the largest declared uncompressed size accepted from
    /// the next packet on. Neither can exceed [`MAX_FRAME_LEN`] or [`MAX_UNCOMPRESSED_LEN`].
    pub fn set_limits(&mut self, max_frame: usize, max_uncompressed: usize) {
        self.max_frame = max_frame.min(MAX_FRAME_LEN);
        self.max_uncompressed = max_uncompressed.min(MAX_UNCOMPRESSED_LEN);
    }

    /// Appends received (already decrypted) bytes.
    pub fn queue(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Number of buffered bytes not yet returned as packets.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Applies the connection cipher to bytes already queued, exactly once.
    ///
    /// Call it only after the `key` packet has been returned by [`Self::next_packet`]. Bytes
    /// queued afterwards must already be decrypted by the caller. The second call is a no-op,
    /// including when the buffer was empty on the first call, so the cipher stream is never
    /// advanced twice.
    pub fn decrypt_buffered(&mut self, cipher: &mut crate::crypto::Cfb8) {
        if self.cipher_applied {
            return;
        }
        self.cipher_applied = true;
        if !self.buf.is_empty() {
            cipher.decrypt(&mut self.buf[..]);
        }
    }

    /// Returns the next complete packet (`VarInt id` + body, decompressed), or `None` if more
    /// bytes are needed.
    pub fn next_packet(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        let Some((len, header)) = peek_varint(&self.buf).map_err(|_| FrameError::BadLength)? else {
            if self.buf.len() >= 3 {
                return Err(FrameError::BadLength);
            }
            return Ok(None);
        };
        if header > 3 {
            return Err(FrameError::BadLength);
        }
        let len = usize::try_from(len).map_err(|_| FrameError::BadLength)?;
        if len == 0 {
            return Err(FrameError::Empty);
        }
        // Refused on the header, before the body is buffered.
        if len > self.max_frame {
            return Err(FrameError::TooLarge(len));
        }
        if self.buf.len() < header + len {
            return Ok(None);
        }
        self.buf.advance(header);
        let frame = self.buf.split_to(len);

        let Some(threshold) = self.threshold else {
            return Ok(Some(frame.to_vec()));
        };
        let mut body: &[u8] = &frame;
        let data_len = VarInt::decode(&mut body)?.0;
        let data_len = usize::try_from(data_len).map_err(|_| FrameError::BadUncompressedSize(0))?;
        if data_len == 0 {
            return Ok(Some(body.to_vec()));
        }
        if data_len < threshold {
            return Err(FrameError::BelowThreshold {
                size: data_len,
                threshold,
            });
        }
        if data_len > self.max_uncompressed {
            return Err(FrameError::BadUncompressedSize(data_len));
        }
        let mut packet = Vec::with_capacity(data_len);
        // Read at most one byte more than declared to detect oversized payloads.
        ZlibDecoder::new(body)
            .take(data_len as u64 + 1)
            .read_to_end(&mut packet)?;
        if packet.len() != data_len {
            return Err(FrameError::BadUncompressedSize(packet.len()));
        }
        Ok(Some(packet))
    }
}

/// A reusable zlib compressor for frame bodies.
///
/// `FrameEncoder` is stateless, so every compressed packet would otherwise allocate a new
/// compressor (zlib's `deflateInit` allocates its state and tables again per packet). One
/// `FrameCompressor` per thread reuses that state and its scratch buffer across packets.
pub struct FrameCompressor {
    compressor: Compressor,
    scratch: Vec<u8>,
}

impl Default for FrameCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameCompressor {
    /// A compressor at `DEFLATE_LEVEL`, the level the encoder always used.
    pub fn new() -> Self {
        // libdeflate's default level is 6, the level Plank has always used.
        let level = CompressionLvl::new(DEFLATE_LEVEL).unwrap_or_default();
        Self {
            compressor: Compressor::new(level),
            scratch: Vec::new(),
        }
    }
}

impl std::fmt::Debug for FrameCompressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameCompressor").finish_non_exhaustive()
    }
}

/// Frame encoder (stateless apart from the compression setting).
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameEncoder {
    threshold: Option<usize>,
}

impl FrameEncoder {
    /// An encoder with compression disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables (`Some(threshold)`) or disables compression for subsequent frames.
    pub fn set_compression(&mut self, threshold: Option<usize>) {
        self.threshold = threshold;
    }

    /// The compression threshold, `None` when compression is off.
    pub fn threshold(&self) -> Option<usize> {
        self.threshold
    }

    /// Appends the frame for `packet` (`VarInt id` + body) to `out`.
    pub fn encode(&self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), FrameError> {
        match self.threshold {
            Some(threshold) if packet.len() >= threshold => {
                self.encode_with(&mut FrameCompressor::new(), packet, out)
            }
            _ => self.encode_plain(packet, out),
        }
    }

    /// [`Self::encode`] with a compressor kept across packets.
    pub fn encode_with(
        &self,
        compressor: &mut FrameCompressor,
        packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), FrameError> {
        if packet.len() > MAX_UNCOMPRESSED_LEN {
            return Err(FrameError::BadUncompressedSize(packet.len()));
        }
        let Some(_) = self
            .threshold
            .filter(|threshold| packet.len() >= *threshold)
        else {
            return self.encode_plain(packet, out);
        };
        let data_len =
            i32::try_from(packet.len()).map_err(|_| FrameError::TooLarge(packet.len()))?;
        let bound = compressor.compressor.zlib_compress_bound(packet.len());
        compressor.scratch.clear();
        compressor.scratch.resize(bound, 0);
        let written = compressor
            .compressor
            .zlib_compress(packet, &mut compressor.scratch)
            .map_err(|e| {
                FrameError::Zlib(std::io::Error::other(format!(
                    "libdeflate could not compress: {e:?}"
                )))
            })?;
        let body_len = VarInt::size(data_len) + written;
        if body_len > MAX_FRAME_LEN {
            return Err(FrameError::TooLarge(body_len));
        }
        let body_len = i32::try_from(body_len).map_err(|_| FrameError::TooLarge(body_len))?;
        VarInt(body_len).encode(out)?;
        VarInt(data_len).encode(out)?;
        out.extend_from_slice(&compressor.scratch[..written]);
        Ok(())
    }

    /// The frame of a packet that is sent as-is (compression off or below the threshold).
    fn encode_plain(&self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), FrameError> {
        if packet.len() > MAX_UNCOMPRESSED_LEN {
            return Err(FrameError::BadUncompressedSize(packet.len()));
        }
        let body_len = match self.threshold {
            None => packet.len(),
            Some(_) => VarInt::size(0) + packet.len(),
        };
        if body_len > MAX_FRAME_LEN {
            return Err(FrameError::TooLarge(body_len));
        }
        let body_len = i32::try_from(body_len).map_err(|_| FrameError::TooLarge(body_len))?;
        VarInt(body_len).encode(out)?;
        if self.threshold.is_some() {
            VarInt(0).encode(out)?;
        }
        out.extend_from_slice(packet);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Cfb8;

    fn roundtrip(threshold: Option<usize>, packet: &[u8]) -> Vec<u8> {
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(threshold);
        let mut wire = Vec::new();
        encoder.encode(packet, &mut wire).unwrap();

        let mut decoder = FrameDecoder::new();
        decoder.set_compression(threshold);
        // Feed one byte at a time to exercise partial reads.
        let mut result = None;
        for byte in &wire {
            assert!(result.is_none(), "packet produced before all bytes arrived");
            decoder.queue(&[*byte]);
            result = decoder.next_packet().unwrap();
        }
        assert_eq!(decoder.buffered(), 0);
        result.unwrap()
    }

    #[test]
    fn uncompressed_frames() {
        assert_eq!(roundtrip(None, &[0x00, 1, 2, 3]), [0x00, 1, 2, 3]);
    }

    #[test]
    fn small_packets_are_sent_raw_when_compressing() {
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(256));
        let mut wire = Vec::new();
        encoder.encode(&[7, 1], &mut wire).unwrap();
        assert_eq!(wire, [3, 0, 7, 1]); // length 3, data length 0, packet
        assert_eq!(roundtrip(Some(256), &[7, 1]), [7, 1]);
    }

    #[test]
    fn large_packets_are_compressed() {
        let packet = vec![42u8; 10_000];
        assert_eq!(roundtrip(Some(256), &packet), packet);
    }

    #[test]
    fn a_reused_compressor_writes_the_same_frames() {
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(64));
        let mut compressor = FrameCompressor::new();
        for len in [0usize, 1, 63, 64, 65, 1000, 65_536, 300_000] {
            let packet: Vec<u8> = (0..len)
                .map(|i| u8::try_from(i * 7 % 251).unwrap_or(0))
                .collect();
            let mut reused = Vec::new();
            encoder
                .encode_with(&mut compressor, &packet, &mut reused)
                .unwrap();
            let mut fresh = Vec::new();
            encoder.encode(&packet, &mut fresh).unwrap();
            assert_eq!(reused, fresh, "at {len} bytes");

            let mut decoder = FrameDecoder::new();
            decoder.set_compression(Some(64));
            decoder.queue(&reused);
            assert_eq!(decoder.next_packet().unwrap().unwrap(), packet, "at {len}");
        }
    }

    #[test]
    fn rejects_compressed_packet_below_threshold() {
        // A frame of a 10-byte packet compressed with no threshold, decoded with one of 256.
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(0));
        let mut wire = Vec::new();
        encoder.encode(&[0u8; 10], &mut wire).unwrap();

        let mut decoder = FrameDecoder::new();
        decoder.set_compression(Some(256));
        decoder.queue(&wire);
        assert!(matches!(
            decoder.next_packet(),
            Err(FrameError::BelowThreshold {
                size: 10,
                threshold: 256
            })
        ));
    }

    #[test]
    fn rejects_oversized_and_malformed_lengths() {
        let mut decoder = FrameDecoder::new();
        decoder.queue(&[0xff, 0xff, 0xff, 0x01]); // 4-byte length
        assert!(matches!(decoder.next_packet(), Err(FrameError::BadLength)));

        let mut decoder = FrameDecoder::new();
        decoder.queue(&[0x00]);
        assert!(matches!(decoder.next_packet(), Err(FrameError::Empty)));
    }

    #[test]
    fn decodes_back_to_back_frames() {
        let encoder = FrameEncoder::new();
        let mut wire = Vec::new();
        encoder.encode(&[1, 0xAA], &mut wire).unwrap();
        encoder.encode(&[2, 0xBB], &mut wire).unwrap();
        let mut decoder = FrameDecoder::new();
        decoder.queue(&wire);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [1, 0xAA]);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [2, 0xBB]);
        assert!(decoder.next_packet().unwrap().is_none());
    }

    #[test]
    fn a_frame_over_the_set_limit_is_refused_on_its_header() {
        let mut header = Vec::new();
        VarInt(101).encode(&mut header).unwrap();
        let mut decoder = FrameDecoder::new();
        decoder.set_limits(100, 100);
        decoder.queue(&header);
        assert!(matches!(
            decoder.next_packet(),
            Err(FrameError::TooLarge(101))
        ));

        // The limit itself is accepted.
        let mut wire = Vec::new();
        FrameEncoder::new().encode(&[1; 100], &mut wire).unwrap();
        let mut decoder = FrameDecoder::new();
        decoder.set_limits(100, 100);
        decoder.queue(&wire);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [1; 100]);
    }

    #[test]
    fn a_declared_size_over_the_set_limit_is_refused_before_inflating() {
        // Declares 4 MiB; the body is not zlib data, so inflating it would fail differently.
        let mut body = Vec::new();
        VarInt(4 * 1024 * 1024).encode(&mut body).unwrap();
        body.extend_from_slice(&[0xAB; 8]);
        let mut wire = Vec::new();
        VarInt(i32::try_from(body.len()).unwrap())
            .encode(&mut wire)
            .unwrap();
        wire.extend_from_slice(&body);

        let mut decoder = FrameDecoder::new();
        decoder.set_compression(Some(256));
        decoder.set_limits(1024, 131_072);
        decoder.queue(&wire);
        assert!(matches!(
            decoder.next_packet(),
            Err(FrameError::BadUncompressedSize(4_194_304))
        ));
    }

    const SECRET: [u8; 16] = [7; 16];

    fn encrypted_frame(encoder: &FrameEncoder, packet: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        encoder.encode(packet, &mut frame).unwrap();
        Cfb8::new(&SECRET).encrypt(&mut frame);
        frame
    }

    #[test]
    fn decrypts_coalesced_key_and_encrypted_frame_once() {
        let encoder = FrameEncoder::new();
        let mut wire = Vec::new();
        // Stand-in for the `key` packet: it is returned before the cipher is enabled.
        encoder.encode(&[0x00, 0x4B], &mut wire).unwrap();
        wire.extend(encrypted_frame(&encoder, &[0x02, 0xAA]));

        let mut decoder = FrameDecoder::new();
        decoder.queue(&wire);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [0x00, 0x4B]);

        let mut cipher = Cfb8::new(&SECRET);
        decoder.decrypt_buffered(&mut cipher);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [0x02, 0xAA]);
        assert!(decoder.next_packet().unwrap().is_none());

        // A second call must not touch bytes queued later (already plaintext).
        let mut plaintext = Vec::new();
        encoder.encode(&[0x03, 0xBB], &mut plaintext).unwrap();
        decoder.queue(&plaintext);
        decoder.decrypt_buffered(&mut cipher);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [0x03, 0xBB]);
    }

    #[test]
    fn decrypts_partial_buffered_frame() {
        let encoder = FrameEncoder::new();
        let frame = encrypted_frame(&encoder, &[0x02, 0xAA, 0xBB, 0xCC]);
        let (head, tail) = frame.split_at(frame.len() / 2);

        let mut wire = Vec::new();
        encoder.encode(&[0x00, 0x4B], &mut wire).unwrap();
        wire.extend_from_slice(head);

        let mut decoder = FrameDecoder::new();
        decoder.queue(&wire);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [0x00, 0x4B]);

        let mut cipher = Cfb8::new(&SECRET);
        decoder.decrypt_buffered(&mut cipher);
        assert!(decoder.next_packet().unwrap().is_none());

        // `plank-net` decrypts later reads before queueing them.
        let mut tail = tail.to_vec();
        cipher.decrypt(&mut tail);
        decoder.queue(&tail);
        assert_eq!(
            decoder.next_packet().unwrap().unwrap(),
            [0x02, 0xAA, 0xBB, 0xCC]
        );
    }

    #[test]
    fn decrypt_buffered_on_empty_is_a_noop() {
        let mut decoder = FrameDecoder::new();
        let mut cipher = Cfb8::new(&SECRET);
        decoder.decrypt_buffered(&mut cipher);

        let encoder = FrameEncoder::new();
        let mut wire = Vec::new();
        encoder.encode(&[0x09, 0xCC], &mut wire).unwrap();
        decoder.queue(&wire);
        let queued = decoder.buffered();
        // The empty first call must still mark the switch: a second call can neither decrypt
        // the plaintext frame queued above nor advance the cipher stream.
        decoder.decrypt_buffered(&mut cipher);
        assert_eq!(decoder.buffered(), queued);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [0x09, 0xCC]);
    }

    #[test]
    fn decrypts_buffered_compressed_frame() {
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(256));
        let mut wire = Vec::new();
        // Below the threshold: the key stand-in is a raw frame body.
        encoder.encode(&[0x00, 0x4B], &mut wire).unwrap();
        // Above the threshold: the second frame is zlib-compressed inside the cipher.
        let mut packet = vec![0x05];
        packet.extend_from_slice(&[0x42; 1_000]);
        wire.extend(encrypted_frame(&encoder, &packet));

        let mut decoder = FrameDecoder::new();
        decoder.set_compression(Some(256));
        decoder.queue(&wire);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), [0x00, 0x4B]);

        let mut cipher = Cfb8::new(&SECRET);
        decoder.decrypt_buffered(&mut cipher);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), packet);
    }
}
