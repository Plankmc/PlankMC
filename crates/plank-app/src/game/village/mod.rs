//! The village state on the application side (M11e SK-W): POI, merchant, bell, raids and the
//! three custom spawner slots. Each submodule is neutral until its package fills it.
#![allow(dead_code, reason = "the seam is wired by the M11e village packages")]

pub(crate) mod bell;
pub(crate) mod merchant;
pub(crate) mod poi;
pub(crate) mod raids;
pub(crate) mod spawners;

pub(crate) use raids::RaidsLevel;
