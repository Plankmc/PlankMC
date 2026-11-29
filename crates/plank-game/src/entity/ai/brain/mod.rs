//! Brains (M11a design §3.4 BR, A6): memories, sensors, behaviors, activities and their
//! codec. The concrete behaviors live in [`behaviors`] (BH) and the armadillo's in
//! `entity::mob::kinds::armadillo` (CC); the behavior dispatch in [`behavior`] is SK's.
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
    reason = "SK stub: BR fills the bodies and drops this allow"
)]

pub mod activity;
pub mod behavior;
pub mod behaviors;
pub mod memory;
pub mod nbt;
pub mod sensor;

use activity::{Activity, ActivitySpec};
use memory::Memories;
use sensor::SensorKind;

use super::AiCx;
use crate::util::java_random::JavaRandom;

/// What a brain mob's brain is made of (`Brain.provider` and the `makeBrain` wiring).
#[derive(Debug, Clone)]
pub struct BrainSpec {
    /// The sensors, in list order (their delays are drawn in this order).
    pub sensors: &'static [SensorKind],
    /// The activities with their behaviors, requirements and memories erased on stop.
    pub activities: Vec<ActivitySpec>,
    /// The core activity (`setCoreActivities`).
    pub core: Activity,
    /// The default activity (`setDefaultActivity`).
    pub default: Activity,
}

/// A brain (`Brain`): memories, sensors, behaviors by priority and activity, the active
/// activities.
#[derive(Debug, Clone, Default)]
pub struct Brain {
    /// The memories.
    pub memories: Memories,
}

impl Brain {
    /// A brain built from `spec`; draws the sensor delays from `e` in list order.
    pub fn new(spec: &BrainSpec, e: &mut JavaRandom) -> Self {
        Self::default()
    }

    /// `tick`: forget, sensors, the start pass, the tick pass A6.6.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `setActiveActivityToFirstValid(list)`.
    pub fn set_active_activity_to_first_valid(&mut self, list: &[Activity]) {}

    /// The active activities (trace `act=`).
    pub fn active(&self) -> impl Iterator<Item = Activity> {
        std::iter::empty()
    }

    /// `stopAll`: stops every running behavior.
    pub fn stop_all(&mut self, cx: &mut AiCx<'_, '_>) {}
}
