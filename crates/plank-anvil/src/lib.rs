//! # plank-anvil
//!
//! **Layer:** adapter (driven side). Depends only on the foundation crates, the domain
//! (`plank-world`) and `plank-ports`; never on the application crate or on other adapters.
//!
//! Stores worlds in vanilla's Anvil format, so a world directory written by vanilla or Paper
//! opens in Plank and a world written by Plank opens in them:
//!
//! * region files (`region/r.<x>.<z>.mca`, plus external `.mcc` chunks) and their record
//!   compressions ([`region`], [`RegionCompression`]);
//! * the chunk NBT codec between stored records and domain chunks, carrying through the data
//!   Plank does not model yet ([`codec`]);
//! * `level.dat`, saved data, the world's `session.lock` and player files ([`level`],
//!   [`SessionLock`], [`player`]), on top of safe whole-file NBT I/O ([`nbt_file`]) and the
//!   Paper 26.x folder layout ([`layout`]);
//! * the `DataVersion` gate ([`gate`]): Plank reads only 26.3 data and never overwrites what it
//!   refused or could not read;
//! * entity chunks (`entities/`, [`entities`]) kept as raw entity compounds, and the `Valid:0b`
//!   invalidation of edited POI sections (`poi/`, [`poi`]), as ADR 0010 sets out.
//!
//! [`open_world`] locks and reads (or creates) a world before the game starts; the resulting
//! [`AnvilStorage`] implements the `WorldStorage` port with worker threads that own the files
//! and report completions back to the application, which never blocks on disk.
//!
//! The engine keeps every guarantee of the M3 design's §6: a load observes the latest
//! accepted save of its chunk, saves are coalesced per chunk, data Plank refused or could not
//! read is never overwritten, and [`AnvilStorage`]'s shutdown returns only once every accepted
//! write is on disk (or reported) and the lock is released. [`inspect`] offers blocking,
//! read-only access to stored chunks for tests and tools.

#![forbid(unsafe_code)]

pub mod codec;
mod compression;
pub mod entities;
mod error;
#[doc(hidden)]
pub mod fault;
pub mod gate;
pub mod inspect;
mod io;
pub mod layout;
pub mod level;
mod lz4block;
pub mod nbt_file;
mod open;
pub mod player;
pub mod poi;
pub mod region;
mod session_lock;
pub mod stats;
pub mod upgrade;
pub mod world_copy;

pub use codec::CodecContext;
pub use compression::RegionCompression;
pub use error::{EncodeError, LockError, NbtFileError, OpenError, RegionError};
pub use io::AnvilStorage;
pub use layout::{DataScope, WorldPaths};
pub use level::WorldPreset;
pub use lz4block::{lz4block_compress, lz4block_decompress_prefix};
pub use open::{AnvilOptions, NewWorldOptions, OpenedWorld, open_world};
pub use session_lock::SessionLock;
