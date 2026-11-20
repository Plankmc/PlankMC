//! `LevelTicks`: the level's runner for one kind of scheduled ticks (M9 design D4, TK §1.5.3).
//!
//! Package K2 implements it: an index of the next trigger per registered chunk; collection
//! from the chunks whose index is due and that are block ticking; a k-way merge by (priority,
//! sub-tick) of the chunk heads; the per-tick cap; leftovers re-indexed; then the collected
//! list runs in order. The tick containers themselves stay in the chunks
//! ([`plank_world::TickList`]).
//!
//! W0 stub: the public signatures the app (K3) and the phase driver call, with bodies that keep
//! the registered set and nothing else.

use std::collections::HashSet;

use plank_types::{BlockPos, ChunkPos};
use plank_world::TickList;

/// The default of `plank.toml [ticks] max-block-ticks` and `max-fluid-ticks` (D4).
pub const DEFAULT_MAX_TICKS: usize = 65_536;

/// One kind's runner; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct LevelTicks {
    /// How many ticks one game tick may run (at least 1).
    cap: usize,
    /// The chunks whose containers are registered (Ready chunks, D5).
    registered: HashSet<ChunkPos>,
}

impl LevelTicks {
    /// A runner that runs at most `cap` ticks per game tick (at least one).
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            registered: HashSet::new(),
        }
    }

    /// The per-tick cap.
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Changes the per-tick cap (`plank.toml [ticks]`; at least one).
    pub fn set_cap(&mut self, cap: usize) {
        self.cap = cap.max(1);
    }

    /// Registers (or re-indexes) the tick container of `chunk`: its next trigger is read from
    /// `ticks`. The app calls it when the chunk becomes Ready and again after it unpacked the
    /// chunk's saved ticks (D5).
    pub fn register_chunk(&mut self, chunk: ChunkPos, ticks: &TickList) {
        let _ = ticks;
        self.registered.insert(chunk);
    }

    /// Forgets the container of `chunk` (the chunk unloads; its ticks are saved with it).
    pub fn unregister_chunk(&mut self, chunk: ChunkPos) {
        self.registered.remove(&chunk);
    }

    /// Whether the container of `chunk` is registered.
    pub fn is_registered(&self, chunk: ChunkPos) -> bool {
        self.registered.contains(&chunk)
    }

    /// `willTickThisTick(pos, type)`: the tick was collected by this tick's run and has not
    /// run yet. W0 stub: `false`.
    pub fn will_tick_this_tick(&self, pos: BlockPos, type_id: u32) -> bool {
        let _ = (pos, type_id);
        false
    }
}
