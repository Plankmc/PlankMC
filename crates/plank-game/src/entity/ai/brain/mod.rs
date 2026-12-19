//! Brains (M11a design §3.4 BR, A6): memories, sensors, behaviors, activities and their
//! codec. The concrete behaviors live in [`behaviors`] (BH) and the armadillo's in
//! `entity::mob::kinds::armadillo` (CC); the behavior dispatch in [`behavior`] is SK's.
//!
//! How a brain mob uses it: its kind builds a [`BrainSpec`] (sensors in order, one
//! [`ActivitySpec`] per activity), [`Brain::new`] builds the brain (drawing the sensor delays
//! from `E`), and the mob's `customServerAiStep` calls [`Brain::tick`] and then its own
//! activity update ([`Brain::set_active_activity_to_first_valid`]). Behaviors get the
//! brain's [`Memories`], never the brain (design, SK deviations).

pub mod activity;
pub mod behavior;
pub mod behaviors;
pub mod memory;
pub mod nbt;
pub mod sensor;
pub mod sensors;
pub mod villager;

use activity::{Activity, ActivitySpec};
use behavior::{BehaviorNode, BehaviorStatus};
use memory::{Memories, MemoryId, MemoryStatus};
use sensor::{Sensor, SensorKind};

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

/// One behavior of a brain with where it runs.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    priority: i32,
    activity: Activity,
    node: BehaviorNode,
}

/// A brain (`Brain`): memories, sensors, behaviors by priority and activity, the active
/// activities. `Brain::default()` is vanilla's empty `new Brain()` (a goal mob's): nothing
/// registered, core = {CORE}, active = {CORE, IDLE}.
#[derive(Debug, Clone, PartialEq)]
pub struct Brain {
    /// The memories.
    pub memories: Memories,
    /// The sensors in list order.
    sensors: Vec<Sensor>,
    /// The behaviors ordered by priority, then activity (design D15), then insertion.
    behaviors: Vec<Entry>,
    /// The requirements of each activity added (indexed by activity; `None`: never added,
    /// so never valid).
    requirements: Vec<Option<Vec<(MemoryId, MemoryStatus)>>>,
    /// The memories erased when each activity stops (indexed by activity).
    erase_on_stop: Vec<Vec<MemoryId>>,
    /// The core activities (a bit set).
    core: u32,
    /// The default activity.
    default: Activity,
    /// The active activities (a bit set).
    active: u32,
    /// The activity timeline (`setSchedule`), when the mob has one.
    schedule: Option<&'static [(i32, Activity)]>,
    /// `lastScheduleUpdate`: the game time of the last schedule sample.
    last_schedule_update: i64,
}

impl Default for Brain {
    fn default() -> Self {
        Self {
            memories: Memories::default(),
            sensors: Vec::new(),
            behaviors: Vec::new(),
            requirements: vec![None; Activity::COUNT],
            erase_on_stop: vec![Vec::new(); Activity::COUNT],
            core: Activity::Core.bit(),
            default: Activity::Idle,
            active: Activity::Core.bit() | Activity::Idle.bit(),
            schedule: None,
            last_schedule_update: -9999,
        }
    }
}

impl Brain {
    /// A brain built from `spec` (vanilla's constructor order): the sensors with their delays
    /// drawn from `e` in list order and their memories registered, then the activities (each
    /// behavior's memories registered), then core = {`spec.core`} and the default activity.
    pub fn new(spec: &BrainSpec, e: &mut JavaRandom) -> Self {
        let mut brain = Self {
            default: spec.default,
            active: 0,
            ..Self::default()
        };
        for &kind in spec.sensors {
            brain.sensors.push(Sensor::new(kind, e));
            for &memory in kind.requires() {
                brain.memories.register(memory);
            }
        }
        for activity in &spec.activities {
            brain.add_activity(activity);
        }
        brain.core = spec.core.bit();
        brain.set_active_activity(spec.default);
        brain
    }

    /// `addActivity`: records the requirements and erased memories, registers each
    /// behavior's memories and files the behaviors.
    fn add_activity(&mut self, spec: &ActivitySpec) {
        let index = spec.activity as usize;
        self.requirements[index] = Some(spec.requirements.clone());
        if !spec.erase_on_stop.is_empty() {
            self.erase_on_stop[index].clone_from(&spec.erase_on_stop);
        }
        for (priority, node) in &spec.behaviors {
            let memories = &mut self.memories;
            node.required_memories(&mut |memory| memories.register(memory));
            let entry = Entry {
                priority: *priority,
                activity: spec.activity,
                node: node.clone(),
            };
            // After every entry that runs before or with it: insertion order within one
            // priority and activity.
            let at = self
                .behaviors
                .partition_point(|e| (e.priority, e.activity) <= (entry.priority, entry.activity));
            self.behaviors.insert(at, entry);
        }
    }

    /// `tick`: forget outdated memories, tick the sensors in order, the start pass (stopped
    /// behaviors of active activities try to start) and the tick pass (every running
    /// behavior of any activity, collected first, ticks or stops) A6.6.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let time = cx.mob.game_time();
        self.memories.forget_outdated();
        for sensor in &mut self.sensors {
            sensor.tick(cx, &mut self.memories);
        }
        self.publish_activity();
        for index in 0..self.behaviors.len() {
            {
                let entry = &mut self.behaviors[index];
                if self.active & entry.activity.bit() != 0
                    && entry.node.status() == BehaviorStatus::Stopped
                {
                    entry.node.try_start(cx, &mut self.memories, time);
                }
            }
            // A behavior that called `setDefaultActivity`, `setActiveActivityIfPossible` or
            // `updateActivityFromSchedule` gets it applied at its own point in the start
            // pass, like the source's calls (M11e BA and RB).
            if let Some(activity) = self.memories.take_default_activity_request() {
                self.default = activity;
            }
            if let Some(activity) = self.memories.take_activity_request() {
                self.set_active_activity_if_possible(activity);
                self.publish_activity();
            }
            if self.memories.take_schedule_update() {
                let day_time = cx.mob.world.context_ref().environment.day_time;
                self.update_activity_from_schedule(time, day_time);
                self.publish_activity();
            }
        }
        for index in self.running_indices() {
            self.behaviors[index]
                .node
                .tick_or_stop(cx, &mut self.memories, time);
        }
    }

    /// Shows the active activities to the behaviors (M11e BA).
    fn publish_activity(&mut self) {
        self.memories.set_active_activities(self.active);
    }

    /// `setSchedule`: the activity timeline of this brain.
    pub fn set_schedule(&mut self, schedule: &'static [(i32, Activity)]) {
        self.schedule = Some(schedule);
    }

    /// Whether a schedule was set (`setSchedule`).
    pub fn has_schedule(&self) -> bool {
        self.schedule.is_some()
    }

    /// `updateActivityFromSchedule`: at most every 20 ticks, switch to the activity the
    /// timeline keyframes at the level's day time (IDLE without a schedule) when it is not
    /// already active, if its requirements hold (else the default activity).
    pub fn update_activity_from_schedule(&mut self, game_time: i64, day_time: i64) {
        if game_time - self.last_schedule_update > 20 {
            self.last_schedule_update = game_time;
            let scheduled = match self.schedule {
                Some(timeline) => activity::schedule_activity(timeline, day_time),
                None => Activity::Idle,
            };
            if !self.is_active(scheduled) {
                self.set_active_activity_if_possible(scheduled);
            }
        }
    }

    fn running_indices(&self) -> Vec<usize> {
        self.behaviors
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.node.status() == BehaviorStatus::Running)
            .map(|(index, _)| index)
            .collect()
    }

    /// Whether `activity` was added to this brain (`getActiveActivities` membership is the
    /// active set; this is the registered one).
    pub fn has_activity(&self, activity: Activity) -> bool {
        self.requirements[activity as usize].is_some()
    }

    /// Replace this brain's spec (activities, core, default) keeping its memories and its
    /// sensors with their countdowns: the source's `refreshBrain` (`pack`, `makeBrain`,
    /// `registerBrainGoals`) without a new sensor delay draw. The active set restarts at the
    /// default; the schedule is cleared for the caller to set again.
    pub fn rebuild(&mut self, spec: &BrainSpec) {
        self.behaviors.clear();
        self.requirements = vec![None; Activity::COUNT];
        self.erase_on_stop = vec![Vec::new(); Activity::COUNT];
        for activity in &spec.activities {
            self.add_activity(activity);
        }
        self.core = spec.core.bit();
        self.default = spec.default;
        self.active = self.core | spec.default.bit();
        self.schedule = None;
        self.last_schedule_update = -9999;
    }

    /// `stopAll`: stops every running behavior.
    pub fn stop_all(&mut self, cx: &mut AiCx<'_, '_>) {
        let time = cx.mob.game_time();
        for index in self.running_indices() {
            self.behaviors[index]
                .node
                .do_stop(cx, &mut self.memories, time);
        }
    }

    /// Whether `activity` was added and all its requirements hold
    /// (`activityRequirementsAreMet`).
    pub fn requirements_met(&self, activity: Activity) -> bool {
        self.requirements[activity as usize]
            .as_ref()
            .is_some_and(|requirements| self.memories.check_all(requirements))
    }

    /// `setActiveActivity`: unless already active, erases the stop memories of the other
    /// active activities, then active = core + `activity`. Running behaviors keep running.
    fn set_active_activity(&mut self, activity: Activity) {
        if self.is_active(activity) {
            return;
        }
        for &old in Activity::ALL {
            if old != activity && self.active & old.bit() != 0 {
                for &memory in &self.erase_on_stop[old as usize] {
                    self.memories.erase(memory);
                }
            }
        }
        self.active = self.core | activity.bit();
    }

    /// `setActiveActivityToFirstValid(list)`: the first activity whose requirements hold;
    /// nothing when none does.
    pub fn set_active_activity_to_first_valid(&mut self, list: &[Activity]) {
        if let Some(&activity) = list.iter().find(|&&a| self.requirements_met(a)) {
            self.set_active_activity(activity);
        }
    }

    /// `setActiveActivityIfPossible`: `activity` if valid, else the default.
    pub fn set_active_activity_if_possible(&mut self, activity: Activity) {
        if self.requirements_met(activity) {
            self.set_active_activity(activity);
        } else {
            self.use_default_activity();
        }
    }

    /// `useDefaultActivity`.
    pub fn use_default_activity(&mut self) {
        self.set_active_activity(self.default);
    }

    /// `isActive`.
    pub fn is_active(&self, activity: Activity) -> bool {
        self.active & activity.bit() != 0
    }

    /// The active activities in run order (trace `act=`).
    pub fn active(&self) -> impl Iterator<Item = Activity> {
        let active = self.active;
        Activity::ALL
            .iter()
            .copied()
            .filter(move |a| active & a.bit() != 0)
    }

    /// `getActiveNonCoreActivity` (the first in run order).
    pub fn active_non_core(&self) -> Option<Activity> {
        self.active().find(|a| self.core & a.bit() == 0)
    }

    /// The running behaviors with their priority and activity, in run order
    /// (`getRunningBehaviors`; one-shots never show, see [`behavior`]).
    pub fn running(&self) -> impl Iterator<Item = (i32, Activity, &BehaviorNode)> {
        self.behaviors
            .iter()
            .filter(|entry| entry.node.status() == BehaviorStatus::Running)
            .map(|entry| (entry.priority, entry.activity, &entry.node))
    }

    /// The sensors in list order (their countdowns).
    pub fn sensors(&self) -> &[Sensor] {
        &self.sensors
    }

    /// Whether `activity` holds `node`, directly or inside a gate (tests).
    #[cfg(test)]
    pub fn has_behavior(&self, activity: Activity, node: &BehaviorNode) -> bool {
        fn contains(candidate: &BehaviorNode, node: &BehaviorNode) -> bool {
            if candidate == node {
                return true;
            }
            match candidate {
                BehaviorNode::Gate(gate) => {
                    gate.children.iter().any(|(child, _)| contains(child, node))
                }
                _ => false,
            }
        }
        self.behaviors
            .iter()
            .any(|entry| entry.activity == activity && contains(&entry.node, node))
    }

    /// `isBrainDead`: no memories, sensors or behaviors (a goal mob's brain).
    pub fn is_dead(&self) -> bool {
        self.memories.is_empty() && self.sensors.is_empty() && self.behaviors.is_empty()
    }
}

#[cfg(test)]
mod m11e_seam_tests;
#[cfg(test)]
mod tests;
