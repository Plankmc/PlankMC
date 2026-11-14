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
//!   the payload. Compression (gzip/zlib) is the caller's concern.
//! * Strings use Java's *modified UTF-8* (see [`mutf8`]).
//!
//! Decoding is defensive: nesting depth is capped at [`MAX_DEPTH`] (like vanilla) and every
//! length is checked against the remaining input before allocating, so malicious payloads
//! cannot trigger huge allocations.

#![forbid(unsafe_code)]

mod compound;
mod decode;
mod encode;
pub mod mutf8;
mod tag;

pub use compound::Compound;
pub use decode::{from_file_bytes, from_network_bytes};
pub use encode::{to_file_bytes, to_network_bytes, write_network};
pub use tag::{Tag, TagType};

/// Maximum nesting depth of lists and compounds, matching vanilla's `NbtAccounter`.
pub const MAX_DEPTH: usize = 512;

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
    /// A string longer than 65535 bytes once encoded.
    #[error("NBT string too long ({0} bytes encoded)")]
    StringTooLong(usize),
    /// A list whose elements do not all have the same type.
    #[error("NBT list elements must all have the same type")]
    HeterogeneousList,
    /// The root of a file must be a compound.
    #[error("NBT root must be a compound, found {0:?}")]
    RootNotCompound(TagType),
    /// Bytes left over after the root value.
    #[error("{0} trailing bytes after NBT value")]
    TrailingBytes(usize),
}
