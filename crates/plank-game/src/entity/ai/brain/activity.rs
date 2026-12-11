//! Activities (M11a design §3.4 BR, D15, A6.5): the ids in their fixed order and an
//! activity's wiring.

use super::behavior::BehaviorNode;
use super::memory::{MemoryId, MemoryStatus};

macro_rules! activities {
    ($($variant:ident = $name:literal;)*) => {
        /// An activity. The declaration order is the order activities run in within one
        /// priority (design D15): CORE, IDLE, PANIC (vanilla's hash order of those three),
        /// then the others in `minecraft:activity` registry order.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Activity {
            $(
                #[doc = concat!("`minecraft:", $name, "`.")]
                $variant,
            )*
        }

        impl Activity {
            /// Every activity, in run order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The number of activities.
            pub const COUNT: usize = Self::ALL.len();

            /// The registry path (`minecraft:` omitted).
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }
        }
    };
}

activities! {
    Core = "core";
    Idle = "idle";
    Panic = "panic";
    Work = "work";
    Play = "play";
    Rest = "rest";
    Meet = "meet";
    Raid = "raid";
    PreRaid = "pre_raid";
    Hide = "hide";
    Fight = "fight";
    Celebrate = "celebrate";
    AdmireItem = "admire_item";
    Avoid = "avoid";
    Ride = "ride";
    PlayDead = "play_dead";
    LongJump = "long_jump";
    Ram = "ram";
    Tongue = "tongue";
    Swim = "swim";
    LaySpawn = "lay_spawn";
    Sniff = "sniff";
    Investigate = "investigate";
    Roar = "roar";
    Emerge = "emerge";
    Dig = "dig";
}

impl Activity {
    /// The bit of this activity in an activity set.
    pub(crate) const fn bit(self) -> u32 {
        1 << (self as u32)
    }
}

/// The length of the overworld day in ticks (the period of the villager timelines).
pub const DAY_LENGTH: i64 = 24_000;

/// The activity a timeline keyframes at `day_time` (M11e BA): the last keyframe at or before
/// `day_time mod 24000`; before the first keyframe the period's last one still applies (the
/// track wraps). An empty timeline answers the idle default.
pub fn schedule_activity(timeline: &[(i32, Activity)], day_time: i64) -> Activity {
    let time = day_time.rem_euclid(DAY_LENGTH);
    let mut current = timeline
        .last()
        .map_or(Activity::Idle, |&(_, activity)| activity);
    for &(ticks, activity) in timeline {
        if i64::from(ticks) <= time {
            current = activity;
        } else {
            break;
        }
    }
    current
}

/// One activity of a brain spec (`ActivityData`): `Brain.addActivity`.
#[derive(Debug, Clone)]
pub struct ActivitySpec {
    /// The activity.
    pub activity: Activity,
    /// Its behaviors with their priorities, in insertion order.
    pub behaviors: Vec<(i32, BehaviorNode)>,
    /// The memory conditions it needs (they do not register memories).
    pub requirements: Vec<(MemoryId, MemoryStatus)>,
    /// The memories erased when it stops.
    pub erase_on_stop: Vec<MemoryId>,
}

impl ActivitySpec {
    /// `ActivityData.create(activity, behaviors)`: no requirements, nothing erased.
    pub fn new(activity: Activity, behaviors: Vec<(i32, BehaviorNode)>) -> Self {
        Self {
            activity,
            behaviors,
            requirements: Vec::new(),
            erase_on_stop: Vec::new(),
        }
    }

    /// `ActivityData.create(activity, first, behaviors)` (`createPriorityPairs`): the
    /// behaviors get the priorities `first`, `first + 1`, ... in list order.
    pub fn from_priority(activity: Activity, first: i32, behaviors: Vec<BehaviorNode>) -> Self {
        Self::new(activity, (first..).zip(behaviors).collect())
    }

    /// The same spec with `requirements`.
    #[must_use]
    pub fn with_requirements(mut self, requirements: Vec<(MemoryId, MemoryStatus)>) -> Self {
        self.requirements = requirements;
        self
    }

    /// The same spec erasing `memories` when the activity stops.
    #[must_use]
    pub fn with_erase_on_stop(mut self, memories: Vec<MemoryId>) -> Self {
        self.erase_on_stop = memories;
        self
    }
}
