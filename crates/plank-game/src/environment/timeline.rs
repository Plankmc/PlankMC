//! Timelines (M9b design D6): the keyframes of the dimension's timelines (`#in_overworld`:
//! `villager_schedule`, `day`, `moon`, `early_game`) at their clock's ticks, with periodic
//! wrap, linear interpolation by default, `constant` and `cubic_bezier` easing, and each
//! track's modifier.
//!
//! W0 stub: package TS parses the tracks (the application's `world_state/timelines.rs` keeps
//! only the markers until then).
