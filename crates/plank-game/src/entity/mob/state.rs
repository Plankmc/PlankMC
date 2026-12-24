//! `Mob`'s own state (M11a design §3.1, MB): target, equipment, flags, the body, the
//! ageable part and the inbox of writes to a detached AI.

use plank_types::BlockPos;

use super::equipment::{DropChances, Equipment};
use crate::entity::EntityRef;
use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
use crate::entity::leash::LeashData;
use crate::entity::multipart::{MAX_PARTS, PartList};

/// `Mob`'s fields that stay in the record (design §3.1).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent mob flags"
)]
pub struct MobState {
    /// `Mob.target` (raw; read through `MobCtx::target`).
    pub target: Option<EntityRef>,
    /// The equipment, 8 slots in `EquipmentSlot` order.
    pub equipment: Equipment,
    /// What `detectEquipmentUpdates` last sent (not saved).
    pub last_sent_equipment: Equipment,
    /// The stacks whose attribute modifiers are applied (`lastArmorItemStacks` /
    /// `lastHandItemStacks`; not saved: a loaded mob applies its equipment again).
    pub applied_equipment: Equipment,
    /// The drop chances (0.085 default; above 1 preserved).
    pub drop_chances: DropChances,
    /// `CanPickUpLoot`.
    pub can_pick_up_loot: bool,
    /// `PersistenceRequired`.
    pub persistence_required: bool,
    /// `LeftHanded`.
    pub left_handed: bool,
    /// `NoAI`.
    pub no_ai: bool,
    /// Paper's `Bukkit.Aware` (default true).
    pub aware: bool,
    /// The aggressive flag (mob flags bit 4).
    pub aggressive: bool,
    /// The leash, typed: the saved attachment (an entity holder UUID or a knot block
    /// position) with its stored tag for a faithful round trip (behaviour in M11d).
    pub leash: Option<LeashData>,
    /// The home position and radius.
    pub home: Option<(BlockPos, i32)>,
    /// `LivingEntity.sleeping_pos` (M11e BA): the bed the mob lies in, `None` awake.
    pub sleeping_pos: Option<BlockPos>,
    /// `DeathLootTable` and `DeathLootTableSeed`.
    pub death_loot_table: Option<(String, i64)>,
    /// The body: rotations, inputs, jump and timers.
    pub body: MobBody,
    /// `AgeableMob` and `Animal` fields (`None` for other mobs).
    pub ageable: Option<AgeableState>,
    /// `lastHurtByMob` and its `tickCount` stamp (100 ticks).
    pub last_hurt_by_mob: Option<(EntityRef, i32)>,
    /// `lastHurtByPlayer`: UUID, entity id and memory time left.
    pub last_hurt_by_player: Option<(u128, i32, i32)>,
    /// `lastHurtByMobTimestamp` (`HurtByTargetGoal`).
    pub last_hurt_by_mob_stamp: i32,
    /// Writes to a detached AI, applied when it is put back (rule 2).
    pub ai_inbox: Vec<AiNote>,
    /// The location-based enchantment memory (`activeLocationDependentEnchantments`; not
    /// saved).
    pub location: crate::enchant::location::LocationEffectState,
    /// `LivingEntity.lastPos`: the block of the last location-changed run (not saved).
    pub last_block: Option<BlockPos>,
    /// M11c2 MP: the child hitboxes of a multipart entity (the ender dragon); never saved
    /// (vanilla's parts are not entities of the level's save). The store files them for
    /// collisions and damage routing.
    pub parts: Option<Box<PartList<MAX_PARTS>>>,
}

impl Default for MobState {
    fn default() -> Self {
        Self {
            target: None,
            equipment: Equipment::default(),
            last_sent_equipment: Equipment::default(),
            applied_equipment: Equipment::default(),
            drop_chances: DropChances::default(),
            can_pick_up_loot: false,
            persistence_required: false,
            left_handed: false,
            no_ai: false,
            aware: true,
            aggressive: false,
            leash: None,
            home: None,
            sleeping_pos: None,
            death_loot_table: None,
            body: MobBody::default(),
            ageable: None,
            last_hurt_by_mob: None,
            last_hurt_by_player: None,
            last_hurt_by_mob_stamp: 0,
            ai_inbox: Vec::new(),
            location: crate::enchant::location::LocationEffectState::default(),
            last_block: None,
            parts: None,
        }
    }
}

/// The body of a mob: rotations, movement inputs, the jump and the body timers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MobBody {
    /// `yHeadRot`.
    pub head_yaw: f32,
    /// `yHeadRotO`.
    pub old_head_yaw: f32,
    /// `yBodyRot`.
    pub body_yaw: f32,
    /// `yBodyRotO`.
    pub old_body_yaw: f32,
    /// `xxa` (strafe input).
    pub xxa: f32,
    /// `yya` (vertical input).
    pub yya: f32,
    /// `zza` (forward input).
    pub zza: f32,
    /// `jumping`.
    pub jumping: bool,
    /// `speed`.
    pub speed: f32,
    /// `noJumpDelay`.
    pub no_jump_delay: i32,
    /// `noActionTime`.
    pub no_action_time: i32,
    /// `ambientSoundTime`.
    pub ambient_sound_time: i32,
    /// 26.4's `overrideLookControl`: a command turned the mob, so the look control and the
    /// move control's turning rest until the end of its next tick. Not saved.
    pub override_look_control: bool,
}

impl MobBody {
    /// `Mob.disableLookControlThisTick`, which only 26.4 has.
    pub fn disable_look_control_this_tick(&mut self) {
        self.override_look_control =
            plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    }
}

/// `AgeableMob` and `Animal` fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgeableState {
    /// `age` (negative: a baby).
    pub age: i32,
    /// `forcedAge`.
    pub forced_age: i32,
    /// `forcedAgeTimer`.
    pub forced_age_timer: i32,
    /// Paper's age lock.
    pub age_locked: bool,
    /// The age lock's cooldown.
    pub age_lock_cooldown: i32,
    /// `inLove` ticks.
    pub in_love: i32,
    /// `loveCause`: the player who fed it.
    pub love_cause: Option<u128>,
}

/// A write to a detached AI, applied when it is put back (design §3.1 rule 2).
#[derive(Debug, Clone, PartialEq)]
pub enum AiNote {
    /// Set a brain memory, with an optional time to live.
    SetMemory(MemoryId, MemoryValue, Option<i64>),
    /// Erase a brain memory.
    EraseMemory(MemoryId),
    /// A block update the navigation hears.
    BlockUpdated(BlockPos),
    /// An equipment slot changed (`onEquipItem`'s goal part: the skeleton's
    /// `reassessWeaponGoal`, ZS).
    Equipped(plank_items::components::equippable::EquipmentSlot),
    /// `getNavigation().stop()` (ES: an enderman's teleport while its AI is out).
    StopNavigation,
}
