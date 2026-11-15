//! # plank-anvil
//!
//! **Layer:** adapter (driven side). Depends only on the foundation crates, the domain
//! (`plank-world`) and `plank-ports`; never on the application crate or on other adapters.
//!
//! Stores worlds in vanilla's Anvil format, so a world directory written by vanilla or Paper
//! opens in Plank and a world written by Plank opens in them:
//!
//! * region files (`region/r.<x>.<z>.mca`, plus external `.mcc` chunks) and their record
//!   compressions;
//! * the chunk NBT codec between stored records and domain chunks, carrying through the data
//!   Plank does not model yet;
//! * `level.dat`, saved data, the world's `session.lock` and player files.
//!
//! The crate implements the storage ports with worker threads that own the files and report
//! completions back to the application, which never blocks on disk. It refuses to overwrite
//! anything it cannot read.
//!
//! The crate is empty for now; the modules arrive with the Anvil worlds milestone (M3).

#![forbid(unsafe_code)]
