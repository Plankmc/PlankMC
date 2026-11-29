//! `RandomStroll` (M11a design §5 BH).
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: BH fills the bodies and drops this allow"
)]

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};

/// `RandomStroll` (a one-shot).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomStroll {}

impl RandomStroll {
    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        false
    }
}
