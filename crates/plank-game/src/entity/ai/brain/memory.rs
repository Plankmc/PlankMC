//! Brain memories (M11a design §3.4 BR, A6.1, A6.2): the ids in registry order, the values,
//! and the fixed array of slots with their expiry.
//!
//! Vanilla rules kept here: only registered memories have a slot; reading an unregistered
//! memory gives nothing, writing one is ignored and every status check on it is false (even
//! `REGISTERED` and `VALUE_ABSENT`); an empty entity list clears the slot; a value set with
//! a time to live `N` during brain tick `T` is still visible to the behaviors of tick `T+N`
//! and gone at the start of tick `T+N+1` ([`Memories::forget_outdated`] runs first in every
//! brain tick).

use plank_types::{BlockPos, Vec3};

use super::activity::Activity;
use crate::entity::EntityRef;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::living::damage::DamageSource;

/// The follow range attribute (sensor ranges).
pub const FOLLOW_RANGE: &str = "minecraft:follow_range";

/// How a memory is saved in `Brain.memories` (`MemoryModuleType.getCodec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryCodec {
    /// No codec: never saved; a saved one fails the whole `Brain` read.
    Transient,
    /// `Codec.BOOL`: a byte.
    Bool,
    /// `Codec.INT`.
    Int,
    /// `Codec.LONG`.
    Long,
    /// `Unit.CODEC`: an empty compound, read back as [`MemoryValue::Bool`] `true`.
    Unit,
    /// `UUIDUtil.CODEC` (M11c1: `angry_at`, `liked_player`): four ints.
    Uuid,
    /// `GlobalPos.CODEC` (M11c1: `home`, the job sites, the meeting point): a compound of the
    /// `dimension` key and the `pos` int array.
    GlobalPos,
    /// A codec whose values Plank does not keep (position lists): read without failing and
    /// dropped, never written. No brain Plank simulates registers one.
    Other,
}

macro_rules! memory_ids {
    ($($variant:ident = $name:literal, $codec:ident;)*) => {
        /// A memory module type, in `minecraft:memory_module_type` registry order (design D15:
        /// slots and NBT follow this order).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum MemoryId {
            $(
                #[doc = concat!("`minecraft:", $name, "`.")]
                $variant,
            )*
        }

        impl MemoryId {
            /// Every memory id, in registry order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The number of memory ids.
            pub const COUNT: usize = Self::ALL.len();

            /// The registry path (`minecraft:` omitted).
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// How the memory is saved.
            pub const fn codec(self) -> MemoryCodec {
                match self {
                    $(Self::$variant => MemoryCodec::$codec,)*
                }
            }
        }
    };
}

memory_ids! {
    Dummy = "dummy", Transient;
    Home = "home", GlobalPos;
    JobSite = "job_site", GlobalPos;
    PotentialJobSite = "potential_job_site", GlobalPos;
    MeetingPoint = "meeting_point", GlobalPos;
    SecondaryJobSite = "secondary_job_site", Transient;
    NearestLivingEntities = "mobs", Transient;
    NearestVisibleLivingEntities = "visible_mobs", Transient;
    VisibleVillagerBabies = "visible_villager_babies", Transient;
    NearestPlayers = "nearest_players", Transient;
    NearestVisiblePlayer = "nearest_visible_player", Transient;
    NearestVisibleAttackablePlayer = "nearest_visible_targetable_player", Transient;
    NearestVisibleAttackablePlayers = "nearest_visible_targetable_players", Transient;
    WalkTarget = "walk_target", Transient;
    LookTarget = "look_target", Transient;
    AttackTarget = "attack_target", Transient;
    AttackCoolingDown = "attack_cooling_down", Transient;
    InteractionTarget = "interaction_target", Transient;
    BreedTarget = "breed_target", Transient;
    RideTarget = "ride_target", Transient;
    Path = "path", Transient;
    DoorsToClose = "doors_to_close", Transient;
    NearestBed = "nearest_bed", Transient;
    HurtBy = "hurt_by", Transient;
    HurtByEntity = "hurt_by_entity", Transient;
    AvoidTarget = "avoid_target", Transient;
    NearestHostile = "nearest_hostile", Transient;
    NearestAttackable = "nearest_attackable", Transient;
    HidingPlace = "hiding_place", Transient;
    HeardBellTime = "heard_bell_time", Transient;
    CantReachWalkTargetSince = "cant_reach_walk_target_since", Transient;
    GolemDetectedRecently = "golem_detected_recently", Bool;
    DangerDetectedRecently = "danger_detected_recently", Bool;
    LastSlept = "last_slept", Long;
    LastWoken = "last_woken", Long;
    LastWorkedAtPoi = "last_worked_at_poi", Long;
    NearestVisibleAdult = "nearest_visible_adult", Transient;
    NearestVisibleWantedItem = "nearest_visible_wanted_item", Transient;
    NearestVisibleNemesis = "nearest_visible_nemesis", Transient;
    PlayDeadTicks = "play_dead_ticks", Int;
    TemptingPlayer = "tempting_player", Transient;
    TemptationCooldownTicks = "temptation_cooldown_ticks", Int;
    GazeCooldownTicks = "gaze_cooldown_ticks", Int;
    LongJumpCooldownTicks = "long_jump_cooling_down", Int;
    LongJumpMidJump = "long_jump_mid_jump", Transient;
    HasHuntingCooldown = "has_hunting_cooldown", Bool;
    RamCooldownTicks = "ram_cooldown_ticks", Int;
    RamTarget = "ram_target", Transient;
    IsInWater = "is_in_water", Unit;
    IsPregnant = "is_pregnant", Unit;
    IsPanicking = "is_panicking", Bool;
    UnreachableTongueTargets = "unreachable_tongue_targets", Transient;
    VisitedBlockPositions = "visited_block_positions", Other;
    UnreachableTransportBlockPositions = "unreachable_transport_block_positions", Other;
    TransportItemsCooldownTicks = "transport_items_cooldown_ticks", Transient;
    ChargeCooldownTicks = "charge_cooldown_ticks", Int;
    AttackTargetCooldown = "attack_target_cooldown", Int;
    SpearFleeingTime = "spear_fleeing_time", Transient;
    SpearFleeingPosition = "spear_fleeing_position", Transient;
    SpearChargePosition = "spear_charge_position", Transient;
    SpearEngageTime = "spear_engage_time", Transient;
    SpearStatus = "spear_status", Transient;
    AngryAt = "angry_at", Uuid;
    UniversalAnger = "universal_anger", Bool;
    AdmiringItem = "admiring_item", Bool;
    TimeTryingToReachAdmireItem = "time_trying_to_reach_admire_item", Transient;
    DisableWalkToAdmireItem = "disable_walk_to_admire_item", Transient;
    AdmiringDisabled = "admiring_disabled", Bool;
    HuntedRecently = "hunted_recently", Bool;
    CelebrateLocation = "celebrate_location", Transient;
    Dancing = "dancing", Transient;
    NearestVisibleHuntableHoglin = "nearest_visible_huntable_hoglin", Transient;
    NearestVisibleBabyHoglin = "nearest_visible_baby_hoglin", Transient;
    NearestTargetablePlayerNotWearingGold = "nearest_targetable_player_not_wearing_gold", Transient;
    NearbyAdultPiglins = "nearby_adult_piglins", Transient;
    NearestVisibleAdultPiglins = "nearest_visible_adult_piglins", Transient;
    NearestVisibleAdultHoglins = "nearest_visible_adult_hoglins", Transient;
    NearestVisibleAdultPiglin = "nearest_visible_adult_piglin", Transient;
    NearestVisibleZombified = "nearest_visible_zombified", Transient;
    VisibleAdultPiglinCount = "visible_adult_piglin_count", Transient;
    VisibleAdultHoglinCount = "visible_adult_hoglin_count", Transient;
    NearestPlayerHoldingWantedItem = "nearest_player_holding_wanted_item", Transient;
    AteRecently = "ate_recently", Transient;
    NearestRepellent = "nearest_repellent", Transient;
    Pacified = "pacified", Transient;
    RoarTarget = "roar_target", Transient;
    DisturbanceLocation = "disturbance_location", Transient;
    RecentProjectile = "recent_projectile", Unit;
    IsSniffing = "is_sniffing", Unit;
    IsEmerging = "is_emerging", Unit;
    RoarSoundDelay = "roar_sound_delay", Unit;
    DigCooldown = "dig_cooldown", Unit;
    RoarSoundCooldown = "roar_sound_cooldown", Unit;
    SniffCooldown = "sniff_cooldown", Unit;
    TouchCooldown = "touch_cooldown", Unit;
    VibrationCooldown = "vibration_cooldown", Unit;
    SonicBoomCooldown = "sonic_boom_cooldown", Unit;
    SonicBoomSoundCooldown = "sonic_boom_sound_cooldown", Unit;
    SonicBoomSoundDelay = "sonic_boom_sound_delay", Unit;
    LikedPlayer = "liked_player", Uuid;
    LikedNoteblockPosition = "liked_noteblock", GlobalPos;
    LikedNoteblockCooldownTicks = "liked_noteblock_cooldown_ticks", Int;
    ItemPickupCooldownTicks = "item_pickup_cooldown_ticks", Int;
    SnifferExploredPositions = "sniffer_explored_positions", Other;
    SnifferSniffingTarget = "sniffer_sniffing_target", Transient;
    SnifferDigging = "sniffer_digging", Transient;
    SnifferHappy = "sniffer_happy", Transient;
    BreezeJumpCooldown = "breeze_jump_cooldown", Unit;
    BreezeShoot = "breeze_shoot", Unit;
    BreezeShootCharging = "breeze_shoot_charging", Unit;
    BreezeShootRecovering = "breeze_shoot_recover", Unit;
    BreezeShootCooldown = "breeze_shoot_cooldown", Unit;
    BreezeJumpInhaling = "breeze_jump_inhaling", Unit;
    BreezeJumpTarget = "breeze_jump_target", Other;
    BreezeLeavingWater = "breeze_leaving_water", Unit;
}

impl MemoryId {
    /// The slot index (the registry id).
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The memory with registry key `key` (`minecraft:` optional).
    pub fn from_key(key: &str) -> Option<Self> {
        let path = key.strip_prefix("minecraft:").unwrap_or(key);
        Self::ALL.iter().copied().find(|m| m.name() == path)
    }

    /// Whether the memory has a codec (`canSerialize`).
    pub const fn can_serialize(self) -> bool {
        !matches!(self.codec(), MemoryCodec::Transient)
    }
}

/// `NearestVisibleLivingEntities`: the nearby living entities, nearest first, with the
/// visibility test evaluated lazily at query time and remembered per entity for the life of
/// this value (`Sensor.isEntityTargetable`). Query it through [`Memories::find_visible`],
/// [`Memories::find_all_visible`] and [`Memories::contains_visible`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NearestVisible {
    /// The nearby entities, nearest first (not all of them visible).
    pub entities: Vec<EntityRef>,
    /// The remembered visibility answers, parallel to `entities`.
    seen: Vec<Option<bool>>,
}

impl NearestVisible {
    /// A value over `entities` (nearest first) with nothing tested yet.
    pub fn new(entities: Vec<EntityRef>) -> Self {
        let seen = vec![None; entities.len()];
        Self { entities, seen }
    }
}

/// `PositionTracker`: a block or an entity to look at or walk to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PositionTracker {
    /// `BlockPosTracker`.
    Block(BlockPos),
    /// `EntityTracker`, with `trackEyeHeight`.
    Entity(EntityRef, bool),
    /// A fixed point.
    Point(Vec3),
}

/// `WalkTarget`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalkTarget {
    /// Where to walk.
    pub target: PositionTracker,
    /// The speed modifier.
    pub speed: f32,
    /// How close is close enough.
    pub close_enough: i32,
}

/// A memory's value.
#[derive(Debug, Clone, PartialEq)]
pub enum MemoryValue {
    /// A flag (`Unit` memories read as `true`).
    Bool(bool),
    /// An integer.
    Int(i32),
    /// A long.
    Long(i64),
    /// An entity.
    Entity(EntityRef),
    /// Entities (an empty list clears the memory, like vanilla's empty collections).
    Entities(Vec<EntityRef>),
    /// The visible entities (never cleared for being empty).
    Visible(NearestVisible),
    /// A walk target.
    WalkTarget(WalkTarget),
    /// A look target.
    Look(PositionTracker),
    /// A damage source.
    Damage(DamageSource),
    /// A UUID (M11c1: `angry_at`).
    Uuid(u128),
    /// A block position (M11c1 HG: `nearest_repellent`, `celebrate_location`).
    Pos(BlockPos),
    /// A position vector (M11d GT: `ram_target`).
    Vec(Vec3),
    /// A position in a dimension (M11c1: `home`).
    GlobalPos {
        /// The dimension key, e.g. `minecraft:overworld`.
        dimension: String,
        /// The block.
        pos: BlockPos,
    },
    /// Positions in dimensions (M11e BJ: `secondary_job_site`, vanilla's
    /// `List<GlobalPos>`), each as its dimension key and block.
    GlobalPosList(Vec<(String, BlockPos)>),
    /// Positions in a dimension, newest first (M11d SN: the sniffer's explored positions;
    /// the codec is a list of global positions and is not saved).
    GlobalPositions(Vec<(String, BlockPos)>),
}

impl MemoryValue {
    /// `Brain.isEmptyCollection`.
    fn is_empty_collection(&self) -> bool {
        match self {
            Self::Entities(list) => list.is_empty(),
            Self::GlobalPosList(list) => list.is_empty(),
            _ => false,
        }
    }
}

/// `MemoryStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryStatus {
    /// `REGISTERED`.
    Registered,
    /// `VALUE_PRESENT`.
    ValuePresent,
    /// `VALUE_ABSENT`.
    ValueAbsent,
}

/// A `BehaviorBuilder` memory accessor: `present`, `absent` or `registered`. An unregistered
/// memory fails all three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// `present(m)`: a value is required.
    Present(MemoryId),
    /// `absent(m)`: no value is allowed.
    Absent(MemoryId),
    /// `registered(m)`: the value is optional.
    Registered(MemoryId),
}

impl Access {
    /// The memory the accessor reads.
    pub const fn memory(self) -> MemoryId {
        match self {
            Self::Present(m) | Self::Absent(m) | Self::Registered(m) => m,
        }
    }
}

/// `MemorySlot.NEVER_EXPIRE`.
pub const NEVER_EXPIRE: i64 = i64::MAX;

/// `MemorySlot`: a value and its time to live.
#[derive(Debug, Clone, PartialEq)]
struct Slot {
    value: Option<MemoryValue>,
    ttl: i64,
}

impl Slot {
    const EMPTY: Self = Self {
        value: None,
        ttl: NEVER_EXPIRE,
    };
}

/// A memory slot per id must fit the expiry bit set.
const _: () = assert!(MemoryId::COUNT <= 128);

/// The memories of a brain: a fixed array indexed by [`MemoryId`] (design D15); a missing
/// slot is an unregistered memory. A goal mob's memories are empty (nothing registered).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memories {
    /// The slots, `MemoryId::COUNT` long once anything is registered.
    slots: Vec<Option<Slot>>,
    /// The slots whose value has a finite time to live, bit `MemoryId::index`: the only slots
    /// [`Memories::forget_outdated`] can change.
    expiring: u128,
    /// The brain's active activities (a bit set), published by the brain before its passes
    /// (M11e BA): behaviors read it where the source asks `brain.isActive(...)`. Not a
    /// memory: never registered, saved or shown in NBT.
    active: u32,
    /// A schedule update some behavior requested this tick (M11e BA): the brain applies it
    /// right after that behavior, exactly where the source's call sits.
    schedule_update: bool,
    /// An activity a behavior asked to activate this tick (M11e RB):
    /// `brain.setActiveActivityIfPossible(activity)`, applied by the brain right after that
    /// behavior.
    activity_request: Option<Activity>,
    /// An activity a behavior asked to become the default (M11e RB):
    /// `brain.setDefaultActivity(activity)`, applied right after that behavior.
    default_activity_request: Option<Activity>,
}

impl Memories {
    fn slot(&self, memory: MemoryId) -> Option<&Slot> {
        self.slots.get(memory.index()).and_then(Option::as_ref)
    }

    fn slot_mut(&mut self, memory: MemoryId) -> Option<&mut Slot> {
        self.slots.get_mut(memory.index()).and_then(Option::as_mut)
    }

    /// `registerMemory`: gives `memory` an empty slot unless it has one.
    pub fn register(&mut self, memory: MemoryId) {
        if self.slots.is_empty() {
            self.slots = vec![None; MemoryId::COUNT];
        }
        self.slots[memory.index()].get_or_insert(Slot::EMPTY);
    }

    /// Whether nothing is registered (part of `isBrainDead`).
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// The value of `memory`, if registered and present.
    pub fn get(&self, memory: MemoryId) -> Option<&MemoryValue> {
        self.slot(memory).and_then(|slot| slot.value.as_ref())
    }

    /// The value of `memory`, mutable, if registered and present (the time to live is kept).
    pub fn get_mut(&mut self, memory: MemoryId) -> Option<&mut MemoryValue> {
        self.slot_mut(memory).and_then(|slot| slot.value.as_mut())
    }

    /// Whether `memory` holds a value (`hasMemoryValue`).
    pub fn has(&self, memory: MemoryId) -> bool {
        self.get(memory).is_some()
    }

    /// The flag in `memory` (`Bool` values only).
    pub fn bool(&self, memory: MemoryId) -> Option<bool> {
        match self.get(memory) {
            Some(MemoryValue::Bool(v)) => Some(*v),
            _ => None,
        }
    }

    /// The integer in `memory` (`Int` values only).
    pub fn int(&self, memory: MemoryId) -> Option<i32> {
        match self.get(memory) {
            Some(MemoryValue::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// The long in `memory` (`Long` values only).
    pub fn long(&self, memory: MemoryId) -> Option<i64> {
        match self.get(memory) {
            Some(MemoryValue::Long(v)) => Some(*v),
            _ => None,
        }
    }

    /// The entity in `memory` (`Entity` values only).
    pub fn entity(&self, memory: MemoryId) -> Option<EntityRef> {
        match self.get(memory) {
            Some(MemoryValue::Entity(v)) => Some(*v),
            _ => None,
        }
    }

    /// The block position in `memory` (`Pos` values only).
    pub fn pos(&self, memory: MemoryId) -> Option<BlockPos> {
        match self.get(memory) {
            Some(MemoryValue::Pos(v)) => Some(*v),
            _ => None,
        }
    }

    /// The entities in `memory` (`Entities` values only; none when empty or absent).
    pub fn entities(&self, memory: MemoryId) -> &[EntityRef] {
        match self.get(memory) {
            Some(MemoryValue::Entities(v)) => v,
            _ => &[],
        }
    }

    /// `setMemory(memory, value)`: no expiry; ignored when unregistered; an empty entity list
    /// clears.
    pub fn set(&mut self, memory: MemoryId, value: MemoryValue) {
        self.set_with_expiry(memory, value, NEVER_EXPIRE);
    }

    /// `setMemory(memory, Optional)`: `None` erases.
    pub fn set_optional(&mut self, memory: MemoryId, value: Option<MemoryValue>) {
        match value {
            Some(value) => self.set(memory, value),
            None => self.erase(memory),
        }
    }

    /// `setMemoryWithExpiry(memory, value, ttl)`: ignored when unregistered; an empty entity
    /// list clears.
    pub fn set_with_expiry(&mut self, memory: MemoryId, value: MemoryValue, ttl: i64) {
        let Some(slot) = self.slot_mut(memory) else {
            return;
        };
        *slot = if value.is_empty_collection() {
            Slot::EMPTY
        } else {
            Slot {
                value: Some(value),
                ttl,
            }
        };
        self.mark_expiry(memory);
    }

    /// `eraseMemory` (ignored when unregistered).
    pub fn erase(&mut self, memory: MemoryId) {
        if let Some(slot) = self.slot_mut(memory) {
            *slot = Slot::EMPTY;
        }
        self.expiring &= !(1u128 << memory.index());
    }

    /// `clearMemories`: empties every slot (the registrations stay).
    pub fn clear(&mut self) {
        for slot in self.slots.iter_mut().flatten() {
            *slot = Slot::EMPTY;
        }
        self.expiring = 0;
    }

    /// Sets or clears `memory`'s bit of [`Memories::expiring`] from its slot.
    fn mark_expiry(&mut self, memory: MemoryId) {
        let bit = 1u128 << memory.index();
        let expires = self
            .slot(memory)
            .is_some_and(|slot| slot.value.is_some() && slot.ttl != NEVER_EXPIRE);
        if expires {
            self.expiring |= bit;
        } else {
            self.expiring &= !bit;
        }
    }

    /// The raw time to live of `memory` (`getTimeUntilExpiry`); `None` when unregistered,
    /// without a value, or never expiring.
    pub fn ttl(&self, memory: MemoryId) -> Option<i64> {
        self.slot(memory)
            .filter(|slot| slot.value.is_some() && slot.ttl != NEVER_EXPIRE)
            .map(|slot| slot.ttl)
    }

    /// `checkMemory(memory, status)`: false for every status when unregistered.
    pub fn check(&self, memory: MemoryId, status: MemoryStatus) -> bool {
        self.slot(memory).is_some_and(|slot| match status {
            MemoryStatus::Registered => true,
            MemoryStatus::ValuePresent => slot.value.is_some(),
            MemoryStatus::ValueAbsent => slot.value.is_none(),
        })
    }

    /// Whether every condition holds, in order (`hasRequiredMemories`).
    pub fn check_all(&self, conditions: &[(MemoryId, MemoryStatus)]) -> bool {
        conditions.iter().all(|&(m, s)| self.check(m, s))
    }

    /// Whether every `BehaviorBuilder` accessor holds, left to right with short circuit.
    pub fn accessors(&self, accessors: &[Access]) -> bool {
        accessors.iter().all(|&access| match access {
            Access::Present(m) => self.check(m, MemoryStatus::ValuePresent),
            Access::Absent(m) => self.check(m, MemoryStatus::ValueAbsent),
            Access::Registered(m) => self.check(m, MemoryStatus::Registered),
        })
    }

    /// Whether `memory` is registered.
    pub fn is_registered(&self, memory: MemoryId) -> bool {
        self.slot(memory).is_some()
    }

    /// The brain's active activities as of its last pass (`Brain.isActive`),
    /// `activity.isActive`: M11e BA's `WakeUp`, `SleepInBed` and the raid behaviors read it.
    pub fn is_active(&self, activity: Activity) -> bool {
        self.active & activity.bit() != 0
    }

    /// Publishes the brain's active activity bit set (the brain calls it each tick).
    pub fn set_active_activities(&mut self, active: u32) {
        self.active = active;
    }

    /// Requests the source's `brain.updateActivityFromSchedule(...)` call: the brain applies
    /// it right after the behavior that asked (M11e BA).
    pub fn request_schedule_update(&mut self) {
        self.schedule_update = true;
    }

    /// Takes the pending schedule update request.
    pub fn take_schedule_update(&mut self) -> bool {
        std::mem::take(&mut self.schedule_update)
    }

    /// Requests the source's `brain.setActiveActivityIfPossible(activity)` call: the brain
    /// applies it right after the behavior that asked (M11e RB).
    pub fn request_activity(&mut self, activity: Activity) {
        self.activity_request = Some(activity);
    }

    /// Requests the source's `brain.setDefaultActivity(activity)` call (M11e RB).
    pub fn request_default_activity(&mut self, activity: Activity) {
        self.default_activity_request = Some(activity);
    }

    /// Takes the pending activity request.
    pub fn take_activity_request(&mut self) -> Option<Activity> {
        self.activity_request.take()
    }

    /// Takes the pending default-activity request.
    pub fn take_default_activity_request(&mut self) -> Option<Activity> {
        self.default_activity_request.take()
    }

    /// `isMemoryValue(memory, value)`.
    pub fn is_value(&self, memory: MemoryId, value: &MemoryValue) -> bool {
        self.get(memory) == Some(value)
    }

    /// `forgetOutdatedMemories` (`MemorySlot.tick` on every slot): an expiring value is
    /// cleared when its time to live is 0 or less, else counted down. Only the slots with a
    /// finite time to live are visited; every other slot would not change.
    pub fn forget_outdated(&mut self) {
        let mut bits = self.expiring;
        while bits != 0 {
            let index = bits.trailing_zeros();
            bits &= bits - 1;
            let expired = match self.slots.get_mut(index as usize).and_then(Option::as_mut) {
                Some(slot) if slot.value.is_some() && slot.ttl != NEVER_EXPIRE => {
                    if slot.ttl <= 0 {
                        *slot = Slot::EMPTY;
                        true
                    } else {
                        slot.ttl -= 1;
                        false
                    }
                }
                // A slot that cannot expire keeps no bit (never set, or already emptied).
                _ => true,
            };
            if expired {
                self.expiring &= !(1u128 << index);
            }
        }
    }

    /// The memories holding a value, in registry order, with their time to live (`None`:
    /// never expires).
    pub fn iter(&self) -> impl Iterator<Item = (MemoryId, &MemoryValue, Option<i64>)> {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            let slot = slot.as_ref()?;
            let value = slot.value.as_ref()?;
            let ttl = (slot.ttl != NEVER_EXPIRE).then_some(slot.ttl);
            Some((MemoryId::ALL[index], value, ttl))
        })
    }

    /// The registered memories, in registry order.
    pub fn registered(&self) -> impl Iterator<Item = MemoryId> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.is_some())
            .map(|(index, _)| MemoryId::ALL[index])
    }

    /// `NearestVisibleLivingEntities.findClosest(filter)`: the nearest entity that passes
    /// `filter` and then the visibility test; `None` also when the memory has no value.
    pub fn find_visible(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        filter: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Option<LivingFacts> {
        let mut found = None;
        self.walk_visible(cx, filter, &mut |facts| {
            found = Some(*facts);
            false
        });
        found
    }

    /// `NearestVisibleLivingEntities.find(filter)`: every entity, nearest first, that passes
    /// `filter` and then the visibility test.
    pub fn find_all_visible(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        filter: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Vec<LivingFacts> {
        let mut found = Vec::new();
        self.walk_visible(cx, filter, &mut |facts| {
            found.push(*facts);
            true
        });
        found
    }

    /// `NearestVisibleLivingEntities.contains(entity)`.
    pub fn contains_visible(&mut self, cx: &mut AiCx<'_, '_>, entity: EntityRef) -> bool {
        self.find_visible(cx, &mut |facts| facts.entity == entity)
            .is_some()
    }

    /// Walks the nearby entities nearest first: those passing `filter` get the (remembered)
    /// visibility test, and `hit` gets the visible ones and answers whether to go on. An
    /// entity no longer in the level is skipped (vanilla's test refuses a dead or removed
    /// entity).
    fn walk_visible(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        filter: &mut dyn FnMut(&LivingFacts) -> bool,
        hit: &mut dyn FnMut(&LivingFacts) -> bool,
    ) {
        let attack_target = self.entity(MemoryId::AttackTarget);
        let Some(MemoryValue::Visible(visible)) =
            self.get_mut(MemoryId::NearestVisibleLivingEntities)
        else {
            return;
        };
        for index in 0..visible.entities.len() {
            let Some(facts) = cx.mob.living(visible.entities[index]) else {
                continue;
            };
            if !filter(&facts) {
                continue;
            }
            let seen = if let Some(seen) = visible.seen[index] {
                seen
            } else {
                let seen = is_entity_targetable(cx, attack_target, &facts);
                visible.seen[index] = Some(seen);
                seen
            };
            if seen && !hit(&facts) {
                return;
            }
        }
    }
}

/// `Sensor.isEntityTargetable`: the non-combat conditions over the mob's follow range (with
/// invisibility testing off for the attack target) and line of sight through the mob's
/// sensing. The range is this mob's own (design D15).
pub fn is_entity_targetable(
    cx: &mut AiCx<'_, '_>,
    attack_target: Option<EntityRef>,
    target: &LivingFacts,
) -> bool {
    let range = cx.mob.attribute(FOLLOW_RANGE);
    let mut conditions = TargetingConditions::non_combat().range(range);
    if attack_target == Some(target.entity) {
        conditions = conditions.ignore_invisibility_testing();
    }
    conditions.test(cx.mob, Some(&mut *cx.sensing), target)
}
