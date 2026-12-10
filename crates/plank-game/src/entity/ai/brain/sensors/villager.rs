//! Neutral villager sensor seam; BA owns the implementations.

use super::super::memory::Memories;
use super::super::sensor::SensorKind;
use crate::entity::ai::AiCx;

/// The reserved sensor dispatch does not inspect or change the world.
pub fn scan(kind: SensorKind, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let _ = (kind, cx, memories);
}
