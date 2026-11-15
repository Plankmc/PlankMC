//! Region record compressions (R6): the compression id stored in front of every chunk record.
//!
//! Stub: the identifiers are final; the codecs arrive with the region work (M3).

use std::io;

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
    /// deflate).
    pub fn from_property(value: &str) -> Option<Self> {
        match value {
            "deflate" => Some(Self::Zlib),
            "gzip" => Some(Self::Gzip),
            "none" => Some(Self::None),
            "lz4" => Some(Self::Lz4),
            _ => None,
        }
    }

    /// Compresses a chunk's NBT bytes.
    pub fn compress(self, raw: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{self:?} compression of {} bytes is not implemented yet",
                raw.len()
            ),
        ))
    }

    /// Decompresses a record payload until its end, an error or `limit` bytes, returning the
    /// bytes produced and the error that stopped it, if any (R3).
    pub fn decompress_prefix(self, data: &[u8], limit: usize) -> (Vec<u8>, Option<io::Error>) {
        let error = io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{self:?} decompression of {} bytes (limit {limit}) is not implemented yet",
                data.len()
            ),
        );
        (Vec::new(), Some(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_property_names() {
        for compression in [
            RegionCompression::Gzip,
            RegionCompression::Zlib,
            RegionCompression::None,
            RegionCompression::Lz4,
        ] {
            assert_eq!(
                RegionCompression::from_id(compression.id()),
                Some(compression)
            );
        }
        assert_eq!(RegionCompression::Zlib.id(), 2);
        assert_eq!(RegionCompression::from_id(0), None);
        assert_eq!(RegionCompression::from_id(127), None);
        assert_eq!(RegionCompression::default(), RegionCompression::Zlib);
        assert_eq!(
            RegionCompression::from_property("deflate"),
            Some(RegionCompression::Zlib)
        );
        assert_eq!(
            RegionCompression::from_property("lz4"),
            Some(RegionCompression::Lz4)
        );
        assert_eq!(RegionCompression::from_property("zstd"), None);
        assert_eq!(RegionCompression::from_property("DEFLATE"), None);
    }
}
