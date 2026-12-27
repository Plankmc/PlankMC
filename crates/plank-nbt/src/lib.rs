//! # plank-nbt
//!
//! **Layer:** foundation (pure, no I/O, no internal dependencies).
//!
//! The Named Binary Tag format used by Minecraft for network payloads (text components,
//! registry data, item components) and for save files (chunks, `level.dat`, player data).
//!
//! * [`Tag`] / [`Compound`] model a tree of values. Compounds keep insertion order.
//! * [`to_network_bytes`] / [`from_network_bytes`] use the network form: a type byte and the
//!   payload, with **no root name** (the format since protocol 764).
//! * [`to_file_bytes`] / [`from_file_bytes`] use the file form: a type byte, the root name and
//!   the payload. Compression (gzip/zlib) is the caller's concern. [`from_file_prefix`] reads
//!   the document at the start of a buffer and ignores what follows, as vanilla does when it
//!   loads saved files.
//! * [`Compound`] has typed getters with vanilla's semantics: lenient numeric getters that
//!   convert any numeric tag like Java's `NumericTag`, and strict getters for everything else.
//! * Strings use Java's *modified UTF-8* (see [`mutf8`]). One over 65535 bytes is an error in
//!   the network form; the file form writes it empty and logs it, as vanilla does.
//! * [`snbt`] parses the text form (SNBT) that commands accept, with the 26.3 grammar.
//!
//! Decoding is defensive: nesting depth is capped at [`MAX_DEPTH`] (like vanilla) without
//! using the thread's stack, every length is checked against the remaining input before
//! allocating, and the estimated memory of the decoded tree is capped while decoding (the
//! file quota [`HEAP_QUOTA`] for stored documents, vanilla's 2 MiB network quota
//! [`NETWORK_QUOTA`] for values read from the wire), so oversized payloads cannot trigger
//! huge allocations or overflow the stack.

#![forbid(unsafe_code)]

mod compound;
mod decode;
mod encode;
#[cfg(feature = "json")]
mod json;
pub mod mutf8;
pub mod snbt;
mod tag;

pub use compound::Compound;
pub use decode::{
    from_file_bytes, from_file_prefix, from_network_bytes, from_network_bytes_with_quota,
    from_world_file_prefix,
};
pub use encode::{to_file_bytes, to_network_bytes, write_network};
#[cfg(feature = "json")]
pub use json::from_json;
pub use tag::{Tag, TagType};

/// Maximum nesting depth of lists and compounds, matching vanilla's `NbtAccounter`.
pub const MAX_DEPTH: usize = 512;

/// The estimated heap bytes one decoded document may use (1 GiB), like the quota of vanilla's
/// `NbtAccounter`: every list element, compound entry, string and array is charged with its
/// in-memory size, and decoding fails with [`NbtError::TooLarge`] once the total would pass
/// the quota. Without it a `Tag` (72 bytes) per input byte lets a list of bytes expand about
/// 72 times, so a 1 GiB decompressed file could demand far more memory than exists and abort
/// the process. The quota equals the 1 GiB decompression limit Anvil storage applies.
pub const HEAP_QUOTA: usize = 1 << 30;

/// The estimated heap bytes one NBT value read from the network may use while decoding
/// (2 MiB): vanilla's `NbtAccounter.defaultQuota()` (`DEFAULT_NBT_QUOTA`), which its
/// network tag codecs apply during decoding. [`from_network_bytes`] uses it, so an
/// oversized value from a client is refused as it is read, not after it was built.
pub const NETWORK_QUOTA: usize = 2 * 1024 * 1024;

/// Errors produced while encoding or decoding NBT.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NbtError {
    /// The input ended in the middle of a value.
    #[error("unexpected end of NBT data")]
    UnexpectedEof,
    /// A tag type byte outside `0..=12`.
    #[error("invalid NBT tag type {0}")]
    InvalidTagType(u8),
    /// Nesting deeper than [`MAX_DEPTH`].
    #[error("NBT nested deeper than {MAX_DEPTH} levels")]
    DepthLimit,
    /// A length prefix is negative or larger than the remaining input.
    #[error("invalid NBT length {0}")]
    InvalidLength(i64),
    /// A string is not valid modified UTF-8.
    #[error("invalid modified UTF-8 string in NBT")]
    InvalidString,
    /// A string longer than 65535 bytes once encoded, in the network form.
    #[error("NBT string too long ({0} bytes encoded)")]
    StringTooLong(usize),
    /// The root of a file must be a compound.
    #[error("NBT root must be a compound, found {0:?}")]
    RootNotCompound(TagType),
    /// Bytes left over after the root value.
    #[error("{0} trailing bytes after NBT value")]
    TrailingBytes(usize),
    /// The decoded document would use more memory than the quota (in bytes) allows; see
    /// [`HEAP_QUOTA`].
    #[error("NBT data too large: decoding it needs more than {0} bytes of memory")]
    TooLarge(usize),
}
