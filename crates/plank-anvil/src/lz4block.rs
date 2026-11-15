//! lz4-java's `LZ4BlockOutputStream` framing (region compression id 4, R6).
//!
//! Stub: the codec arrives with the region work (M3).

use std::io;

/// Compresses `raw` into `LZ4Block` frames as lz4-java writes them.
pub fn lz4block_compress(raw: &[u8]) -> Vec<u8> {
    unimplemented!(
        "LZ4Block compression of {} bytes is not implemented yet",
        raw.len()
    )
}

/// Decompresses `LZ4Block` frames until the end mark, an error or `limit` bytes, returning the
/// bytes produced and the error that stopped it, if any.
pub fn lz4block_decompress_prefix(data: &[u8], limit: usize) -> (Vec<u8>, Option<io::Error>) {
    let error = io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "LZ4Block decompression of {} bytes (limit {limit}) is not implemented yet",
            data.len()
        ),
    );
    (Vec::new(), Some(error))
}
