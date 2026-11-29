//! Activities (M11a design §3.4 BR, D15): the ids in their fixed order and an activity's
//! wiring.

use super::behavior::BehaviorNode;
use super::memory::{MemoryId, MemoryStatus};

/// An activity: CORE, IDLE, PANIC first (design D15), then the other activities in registry
/// order (BR completes the list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Activity {
    /// `core`.
    Core,
    /// `idle`.
    Idle,
    /// `panic`.
    Panic,
}

/// One activity of a brain spec.
#[derive(Debug, Clone)]
pub struct ActivitySpec {
    /// The activity.
    pub activity: Activity,
    /// Its behaviors with their priorities.
    pub behaviors: Vec<(i32, BehaviorNode)>,
    /// The memory conditions it needs.
    pub requirements: Vec<(MemoryId, MemoryStatus)>,
    /// The memories erased when it stops.
    pub erase_on_stop: Vec<MemoryId>,
}
