//! Bell resonance (M11e SK-W): `BellBlockEntity`'s state, timings and reveal constants.
//!
//! Ringing a bell starts a 50-tick shake; from tick 5 on it resonates for up to 40 ticks,
//! searching every 60 ticks for entities in 48 blocks: villagers in 32 blocks hear it
//! (their heard-bell memory), and raiders in 48 blocks glow for 60 ticks. Paper fires
//! `BellRingEvent` (at [`crate::redstone::bell::attempt_to_ring`], already wired) and
//! `BellResonateEvent` with the list of entities to reveal. BL owns the block entity and the
//! reveal rules; this module reserves its data and a neutral step.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `BellBlockEntity.DURATION`: the shake lasts this many ticks.
pub const DURATION: i32 = 50;
/// `BellBlockEntity.GLOW_DURATION`: how long a revealed raider glows.
pub const GLOW_DURATION: i32 = 60;
/// `BellBlockEntity.MIN_TICKS_BETWEEN_SEARCHES`.
pub const MIN_TICKS_BETWEEN_SEARCHES: i32 = 60;
/// `BellBlockEntity.MAX_RESONATION_TICKS`.
pub const MAX_RESONATION_TICKS: i32 = 40;
/// `BellBlockEntity.TICKS_BEFORE_RESONATION`.
pub const TICKS_BEFORE_RESONATION: i32 = 5;
/// `BellBlockEntity.SEARCH_RADIUS`.
pub const SEARCH_RADIUS: i32 = 48;
/// `BellBlockEntity.HEAR_BELL_RADIUS`: villagers this close get the heard-bell memory.
pub const HEAR_BELL_RADIUS: i32 = 32;
/// `BellBlockEntity.HIGHLIGHT_RAIDERS_RADIUS`.
pub const HIGHLIGHT_RAIDERS_RADIUS: i32 = 48;

/// One bell's ringing state (the block entity owns it once BL ports it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BellResonance {
    /// Ticks since the ring.
    pub ticks: i32,
    /// Whether the bell is shaking.
    pub shaking: bool,
    /// Whether it is resonating.
    pub resonating: bool,
    /// Ticks of resonance so far.
    pub resonation_ticks: i32,
    /// The nearby entities found by the last search (entity ids).
    pub nearby: Vec<i32>,
}

/// `BellBlockEntity.tick`: advances `bell` and reports whether a resonance just ended.
/// Neutral: BL fills the search and the reveal; nothing changes yet.
pub fn tick(world: &mut dyn BlockWorld, pos: BlockPos, bell: &mut BellResonance) -> bool {
    let _ = (world, pos, bell);
    false
}
