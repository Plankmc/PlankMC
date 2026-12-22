//! Trial spawners (M11b design D10): the saved state machine of `TrialSpawner` as Paper runs
//! it, ticked by [`crate::world::be_tickers`]. Its state is the block's `trial_spawner_state`
//! (and `ominous`); its data and configuration live in the block entity's NBT.
//!
//! # Saved state
//!
//! [`TrialSpawner::decode`] reads the packed state data (`registered_players` and
//! `current_mobs`, lists of int-array UUIDs; `cooldown_ends_at` and `next_mob_spawns_at`,
//! longs; `total_mobs_spawned`, a non-negative int; `spawn_data`; `ejecting_loot_table`), each
//! leniently (an invalid field is its default), and the full configuration: `normal_config`
//! and `ominous_config` (a `minecraft:trial_spawner` registry id, resolved by
//! [`registry_config`], or an inline config), `target_cooldown_length` (non-negative, 36000)
//! and `required_player_range` (1 to 128, 14). As in vanilla, a configuration that does not
//! decode (an unknown id, a field out of range) makes the whole configuration the default one.
//! [`TrialSpawner::encode`] writes the state data and the configuration in place as the codecs
//! do: a field at its default is removed, a registry config is written back as its id and an
//! inline one as its compound (after a spawn egg, [`override_entity`], both are inline). Keys it
//! does not own stay.
//!
//! # The tick (`TrialSpawner.tickServer`, `TrialSpawnerState.tickAndGetNext`)
//!
//! First, tracked mobs that are gone, dead or farther than 47 blocks (block position to the
//! spawner, squared) are dropped, which pushes the next spawn to `now + ticks_between_spawn`.
//! Then the state ticks (the active config is the ominous one while the block is ominous):
//!
//! * `inactive` → `waiting_for_players` once the next spawn data (drawn from the active
//!   potentials with `L` when unset) names an entity type (vanilla's display entity);
//! * `waiting_for_players`: without the `spawner_blocks_work` rule, with peaceful or without
//!   `spawn_mobs` the statistics reset; without a mob to spawn → `inactive`; otherwise the
//!   player detection runs and a detected player makes it `active`;
//! * `active`: the same checks (a failed level check → `waiting_for_players`), the count of
//!   additional players (detected minus one), the detection, then either the end of the wave
//!   (all `total_mobs + total_mobs_added_per_player × additional` spawned and every tracked mob
//!   gone: the cooldown ends at `now + target_cooldown_length` →
//!   `waiting_for_reward_ejection`) or, once the next spawn time is reached and fewer than
//!   `simultaneous_mobs + simultaneous_mobs_added_per_player × additional` mobs are tracked, a
//!   spawn: tracked, counted, the next spawn at `now + ticks_between_spawn` and a new spawn
//!   data drawn from the potentials;
//! * `waiting_for_reward_ejection` → `ejecting_reward` 40 ticks after the cooldown started
//!   (the open-shutter sound);
//! * `ejecting_reward`: every 30 ticks of the cooldown, one detected player is rewarded: the
//!   loot table to eject is drawn once with `L` from the config's weighted list, rolled with
//!   its random sequence and dropped above the spawner like a dispenser dropping upwards
//!   (level event 3014 when it dropped something); with nobody left → `cooldown` (the
//!   close-shutter sound);
//! * `cooldown` → `waiting_for_players` once the cooldown ends (the block stops being ominous
//!   and the data resets).
//!
//! Player detection runs when `(pos.asLong() + gameTime) % 20 == 0`: survival and adventure
//! players whose block position is closer than `required_player_range` to the spawner; the
//! first ones must also see the spawner's centre from their eyes. Newly detected players delay
//! the next spawn to at least `now + 40` and give level event 3013 (3019 ominous) with the
//! detected count.
//!
//! A spawn (`spawnMob`): the next spawn data's entity names a type; its explicit `Pos` or the
//! five `L` draws of the normal spawner with the active `spawn_range`; a collision-free spawn
//! box; a line of sight from the position to the spawner's centre; the type's placement rule
//! for `TRIAL_SPAWNER` (which ignores light); the custom light rules; the construction (`E`)
//! and a yaw from `L`; the obstruction check; `finalizeSpawn(TRIAL_SPAWNER)` for an id-only
//! entity; persistence; then [`spawn::add_mob`] (the `entity.spawn` hook is Paper's
//! `TrialSpawnerSpawnEvent`). Level events 3011 (at the spawner) and 3012 (at the mob) follow.
//! A type Plank does not simulate fails the attempt and stays configured.
//!
//! State changes count a `setChanged` and set the block state (`setBlockAndUpdate`); a new
//! spawn data counts one and sends the block again (`markUpdated`). Other changes are written
//! quietly.
//!
//! # Omens
//!
//! Player detection also converts omens (`TrialSpawnerData.tryDetectPlayers`): a detected
//! player's trial omen (or the last detected player's bad omen, converted into a trial omen of
//! 18000 ticks per level) makes the spawner ominous ([`apply_ominous`]: the block state, level
//! event 3020, the current wave discarded, the ominous config and its item spawner cooldown),
//! exactly as `applyOminous`/`resetAfterBecomingOminous` do. The omen change itself is queued
//! for the application, which owns the players ([`crate::world::OmenUpdate`]).
//!
//! # Known gaps
//!
//! Ominous item spawners are not dispensed yet; equipment tables are kept but not applied;
//! the display entity's constructor draws are not made.

use std::sync::OnceLock;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::spawner::{
    construct, containing, custom_rules_pass, decode_potentials, explicit_pos, is_spawn_data,
    level_event, pick_weighted, random_pos, set_spawn_yaw, spawn_box_free,
};
use crate::blocks::families::state;
use crate::entity::Entity;
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::RemovalReason;
use crate::entity::mob::{placement, spawn};
use crate::entity::types::type_id;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center, post_equip_event};
use crate::world::{OmenUpdate, PlayerFacts};

/// `DEFAULT_TARGET_COOLDOWN_LENGTH`.
pub const DEFAULT_TARGET_COOLDOWN_LENGTH: i32 = 36_000;
/// `DEFAULT_PLAYER_SCAN_RANGE`.
pub const DEFAULT_REQUIRED_PLAYER_RANGE: i32 = 14;
/// `MAX_MOB_TRACKING_DISTANCE`.
pub const MAX_MOB_TRACKING_DISTANCE: i32 = 47;
/// `DETECT_PLAYER_SPAWN_BUFFER`.
pub const DETECT_PLAYER_SPAWN_BUFFER: i64 = 40;
/// Ticks between two reward ejections (`TIME_BETWEEN_EACH_EJECTION`).
pub const TIME_BETWEEN_EJECTIONS: f32 = 30.0;
/// Ticks from the cooldown's start to the open shutter.
pub const DELAY_BEFORE_EJECT: f32 = 40.0;
/// Level event: players detected.
pub const EVENT_DETECTED: i32 = 3013;
/// Level event: players detected by an ominous spawner.
pub const EVENT_DETECTED_OMINOUS: i32 = 3019;
/// Level event: flames at the spawner after a spawn.
pub const EVENT_SPAWNED_AT_SPAWNER: i32 = 3011;
/// Level event: flames at the spawned mob.
pub const EVENT_SPAWNED_AT_MOB: i32 = 3012;
/// Level event: a reward was ejected.
pub const EVENT_EJECTED: i32 = 3014;
/// Level event 3020: omen particles (data 1 at a spawner that became ominous, data 0 at a
/// detected player's eyes).
pub const EVENT_OMEN: i32 = 3020;
/// `TrialSpawnerData.TRIAL_OMEN_PER_BAD_OMEN_LEVEL`: 15 minutes of trial omen per bad omen
/// level.
pub const TRIAL_OMEN_PER_BAD_OMEN_LEVEL: i32 = 18_000;
/// `TrialSpawnerConfig.ticksBetweenItemSpawners`: the delay between two ominous item
/// spawners.
pub const TICKS_BETWEEN_ITEM_SPAWNERS: i64 = 160;

/// `TrialSpawnerState`, the block's `trial_spawner_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialState {
    /// `inactive`.
    Inactive,
    /// `waiting_for_players`.
    WaitingForPlayers,
    /// `active`.
    Active,
    /// `waiting_for_reward_ejection`.
    WaitingForRewardEjection,
    /// `ejecting_reward`.
    EjectingReward,
    /// `cooldown`.
    Cooldown,
}

impl TrialState {
    /// The serialized name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::WaitingForPlayers => "waiting_for_players",
            Self::Active => "active",
            Self::WaitingForRewardEjection => "waiting_for_reward_ejection",
            Self::EjectingReward => "ejecting_reward",
            Self::Cooldown => "cooldown",
        }
    }

    /// The state of the block state `block` (`inactive` without the property).
    pub fn of(block: u16) -> Self {
        match state::get(block, "trial_spawner_state") {
            Some("waiting_for_players") => Self::WaitingForPlayers,
            Some("active") => Self::Active,
            Some("waiting_for_reward_ejection") => Self::WaitingForRewardEjection,
            Some("ejecting_reward") => Self::EjectingReward,
            Some("cooldown") => Self::Cooldown,
            _ => Self::Inactive,
        }
    }
}

/// The omen effect a detected player carries (`TrialSpawnerData.findPlayerWithOminousEffect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OminousEffect {
    /// `minecraft:trial_omen`: the player already started an ominous trial.
    TrialOmen,
    /// `minecraft:bad_omen`: converted into a trial omen when the spawner sees the player.
    BadOmen,
}

/// `TrialSpawnerData.findPlayerWithOminousEffect`: the first detected player with trial omen,
/// else the last detected player with bad omen (the UUIDs are in detection order).
pub fn find_ominous_player(
    detected: &[u128],
    players: &[PlayerFacts],
) -> Option<(u128, OminousEffect)> {
    let mut bad_omen = None;
    for uuid in detected {
        let Some(player) = players.iter().find(|player| player.uuid == *uuid) else {
            continue;
        };
        if player.trial_omen.is_some() {
            return Some((*uuid, OminousEffect::TrialOmen));
        }
        if player.bad_omen.is_some() {
            bad_omen = Some(*uuid);
        }
    }
    bad_omen.map(|uuid| (uuid, OminousEffect::BadOmen))
}

/// `TrialSpawnerData.transformBadOmenIntoTrialOmen`: the trial omen duration a bad omen of
/// `amplifier` becomes, `18000 × (amplifier + 1)` ticks.
pub fn trial_omen_duration(amplifier: i32) -> i32 {
    TRIAL_OMEN_PER_BAD_OMEN_LEVEL * (amplifier + 1)
}

/// The reward tables (`loot_tables_to_eject` defaults).
const CONSUMABLES: &str = "minecraft:spawners/trial_chamber/consumables";
const KEY: &str = "minecraft:spawners/trial_chamber/key";
const OMINOUS_CONSUMABLES: &str = "minecraft:spawners/ominous/trial_chamber/consumables";
const OMINOUS_KEY: &str = "minecraft:spawners/ominous/trial_chamber/key";
const ITEMS_WHEN_OMINOUS: &str = "minecraft:spawners/trial_chamber/items_to_drop_when_ominous";
const EQUIPMENT_MELEE: &str = "minecraft:equipment/trial_chamber_melee";
const EQUIPMENT_RANGED: &str = "minecraft:equipment/trial_chamber_ranged";

/// `TrialSpawnerConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrialConfig {
    /// `spawn_range` (1 to 128).
    pub spawn_range: i32,
    /// `total_mobs`.
    pub total_mobs: f32,
    /// `simultaneous_mobs`.
    pub simultaneous_mobs: f32,
    /// `total_mobs_added_per_player`.
    pub total_mobs_added_per_player: f32,
    /// `simultaneous_mobs_added_per_player`.
    pub simultaneous_mobs_added_per_player: f32,
    /// `ticks_between_spawn`.
    pub ticks_between_spawn: i32,
    /// `spawn_potentials`: weights and `SpawnData` compounds.
    pub spawn_potentials: Vec<(i32, Compound)>,
    /// `loot_tables_to_eject`: weights and table ids.
    pub loot_tables_to_eject: Vec<(i32, String)>,
    /// `items_to_drop_when_ominous`.
    pub items_to_drop_when_ominous: String,
}

impl Default for TrialConfig {
    fn default() -> Self {
        Self {
            spawn_range: 4,
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ticks_between_spawn: 40,
            spawn_potentials: Vec::new(),
            loot_tables_to_eject: vec![(1, CONSUMABLES.to_owned()), (1, KEY.to_owned())],
            items_to_drop_when_ominous: ITEMS_WHEN_OMINOUS.to_owned(),
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) Math.floor of a float sum"
)]
fn floor_count(base: f32, per_player: f32, additional: i32) -> i32 {
    #[allow(clippy::cast_precision_loss, reason = "Java's int to float promotion")]
    let additional = additional as f32;
    f64::from(base + per_player * additional).floor() as i32
}

impl TrialConfig {
    /// `calculateTargetTotalMobs`.
    pub fn target_total_mobs(&self, additional_players: i32) -> i32 {
        floor_count(
            self.total_mobs,
            self.total_mobs_added_per_player,
            additional_players,
        )
    }

    /// `calculateTargetSimultaneousMobs`.
    pub fn target_simultaneous_mobs(&self, additional_players: i32) -> i32 {
        floor_count(
            self.simultaneous_mobs,
            self.simultaneous_mobs_added_per_player,
            additional_players,
        )
    }

    /// `withSpawning(type)` (or `withSpawning(entityData)` with `data`, merged after the `id`):
    /// the same config spawning only `name`.
    #[must_use]
    pub fn with_spawning(&self, name: &str, data: Option<&Compound>) -> Self {
        let mut entity = Compound::new();
        super::spawner::load_entity_data(&mut entity, name, data);
        Self {
            spawn_potentials: vec![(1, Compound::new().with("entity", entity))],
            ..self.clone()
        }
    }

    /// The inline form (`DIRECT_CODEC`): fields at their default are omitted.
    pub fn encode(&self) -> Compound {
        let default = Self::default();
        let mut out = Compound::new();
        if self.spawn_range != default.spawn_range {
            out.insert("spawn_range", self.spawn_range);
        }
        let floats = [
            ("total_mobs", self.total_mobs, default.total_mobs),
            (
                "simultaneous_mobs",
                self.simultaneous_mobs,
                default.simultaneous_mobs,
            ),
            (
                "total_mobs_added_per_player",
                self.total_mobs_added_per_player,
                default.total_mobs_added_per_player,
            ),
            (
                "simultaneous_mobs_added_per_player",
                self.simultaneous_mobs_added_per_player,
                default.simultaneous_mobs_added_per_player,
            ),
        ];
        for (key, value, default) in floats {
            if value.to_bits() != default.to_bits() {
                out.insert(key, Tag::Float(value));
            }
        }
        if self.ticks_between_spawn != default.ticks_between_spawn {
            out.insert("ticks_between_spawn", self.ticks_between_spawn);
        }
        if !self.spawn_potentials.is_empty() {
            out.insert(
                "spawn_potentials",
                Tag::List(
                    self.spawn_potentials
                        .iter()
                        .map(|(weight, data)| {
                            Tag::Compound(
                                Compound::new()
                                    .with("data", data.clone())
                                    .with("weight", *weight),
                            )
                        })
                        .collect(),
                ),
            );
        }
        if self.loot_tables_to_eject != default.loot_tables_to_eject {
            out.insert(
                "loot_tables_to_eject",
                Tag::List(
                    self.loot_tables_to_eject
                        .iter()
                        .map(|(weight, id)| {
                            Tag::Compound(
                                Compound::new()
                                    .with("data", id.as_str())
                                    .with("weight", *weight),
                            )
                        })
                        .collect(),
                ),
            );
        }
        if self.items_to_drop_when_ominous != default.items_to_drop_when_ominous {
            out.insert(
                "items_to_drop_when_ominous",
                self.items_to_drop_when_ominous.as_str(),
            );
        }
        out
    }

    /// The inline form, strictly (`DIRECT_CODEC`): a field of the wrong type or out of range
    /// fails the whole config.
    pub fn decode(nbt: &Compound) -> Option<Self> {
        let default = Self::default();
        let int_in = |key: &str, min: i32, max: i32, default: i32| match nbt.get(key) {
            None => Some(default),
            Some(tag) => tag.to_int().filter(|value| (min..=max).contains(value)),
        };
        let float = |key: &str, default: f32| match nbt.get(key) {
            None => Some(default),
            Some(tag) => tag.to_float().filter(|value| *value >= 0.0),
        };
        let spawn_potentials = match nbt.get("spawn_potentials") {
            None => Vec::new(),
            Some(Tag::List(list)) => decode_potentials(list),
            Some(_) => return None,
        };
        let loot_tables_to_eject = match nbt.get("loot_tables_to_eject") {
            None => default.loot_tables_to_eject.clone(),
            Some(Tag::List(list)) => list
                .iter()
                .map(|tag| {
                    let entry = tag.as_compound()?;
                    let weight = entry.int("weight").filter(|weight| *weight >= 0)?;
                    Some((weight, entry.string("data")?.to_owned()))
                })
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        };
        let items_to_drop_when_ominous = match nbt.get("items_to_drop_when_ominous") {
            None => default.items_to_drop_when_ominous.clone(),
            Some(tag) => tag.as_str()?.to_owned(),
        };
        Some(Self {
            spawn_range: int_in("spawn_range", 1, 128, default.spawn_range)?,
            total_mobs: float("total_mobs", default.total_mobs)?,
            simultaneous_mobs: float("simultaneous_mobs", default.simultaneous_mobs)?,
            total_mobs_added_per_player: float(
                "total_mobs_added_per_player",
                default.total_mobs_added_per_player,
            )?,
            simultaneous_mobs_added_per_player: float(
                "simultaneous_mobs_added_per_player",
                default.simultaneous_mobs_added_per_player,
            )?,
            ticks_between_spawn: int_in(
                "ticks_between_spawn",
                0,
                i32::MAX,
                default.ticks_between_spawn,
            )?,
            spawn_potentials,
            loot_tables_to_eject,
            items_to_drop_when_ominous,
        })
    }
}

/// The spawn data of `name` with optional extra entity keys and an equipment table.
fn spawn_data(name: &str, extra: Option<(&str, Tag)>, equipment: Option<&str>) -> Compound {
    let mut entity = Compound::new().with("id", name);
    if let Some((key, value)) = extra {
        entity.insert(key, value);
    }
    let mut data = Compound::new().with("entity", entity);
    if let Some(table) = equipment {
        data.insert(
            "equipment",
            Compound::new()
                .with("loot_table", table)
                .with("slot_drop_chances", Tag::Float(0.0)),
        );
    }
    data
}

/// The `minecraft:trial_spawner` registry (vanilla's built-in trial chamber configs), by id.
pub fn registry_config(id: &str) -> Option<TrialConfig> {
    registry_entry(id).map(|(_, config)| config.clone())
}

/// The registry entry of `id` (its key as saved and its config).
fn registry_entry(id: &str) -> Option<&'static (String, TrialConfig)> {
    static REGISTRY: OnceLock<Vec<(String, TrialConfig)>> = OnceLock::new();
    REGISTRY
        .get_or_init(build_registry)
        .iter()
        .find(|(key, _)| key == id)
}

#[allow(
    clippy::too_many_lines,
    reason = "one table of the 28 registry entries"
)]
fn build_registry() -> Vec<(String, TrialConfig)> {
    // (simultaneous, simultaneous per player, ticks between spawns, total, total per player).
    type Shape = (f32, f32, i32, f32, f32);
    const BASE: Shape = (3.0, 0.5, 20, 6.0, 2.0);
    const MELEE_OMINOUS: Shape = (4.0, 0.5, 20, 12.0, 2.0);
    const SLOW_RANGED: Shape = (4.0, 2.0, 160, 6.0, 2.0);
    const BABY: Shape = (2.0, 0.5, 20, 6.0, 2.0);
    const BREEZE: Shape = (1.0, 0.5, 20, 2.0, 1.0);
    const BREEZE_OMINOUS: Shape = (2.0, 0.5, 20, 4.0, 1.0);
    let config = |shape: Shape, potentials: Vec<(i32, Compound)>, ominous: bool| {
        let (simultaneous, simultaneous_added, ticks, total, total_added) = shape;
        TrialConfig {
            simultaneous_mobs: simultaneous,
            simultaneous_mobs_added_per_player: simultaneous_added,
            ticks_between_spawn: ticks,
            total_mobs: total,
            total_mobs_added_per_player: total_added,
            spawn_potentials: potentials,
            loot_tables_to_eject: if ominous {
                vec![
                    (3, OMINOUS_KEY.to_owned()),
                    (7, OMINOUS_CONSUMABLES.to_owned()),
                ]
            } else {
                TrialConfig::default().loot_tables_to_eject
            },
            ..TrialConfig::default()
        }
    };
    let one = |name: &str, equipment: Option<&str>| vec![(1, spawn_data(name, None, equipment))];
    let slimes = || {
        vec![
            (
                3,
                spawn_data("minecraft:slime", Some(("Size", Tag::Byte(1))), None),
            ),
            (
                1,
                spawn_data("minecraft:slime", Some(("Size", Tag::Byte(2))), None),
            ),
        ]
    };
    let baby = |equipment| {
        vec![(
            1,
            spawn_data(
                "minecraft:zombie",
                Some(("IsBaby", Tag::Byte(1))),
                equipment,
            ),
        )]
    };
    let entries: Vec<(&str, TrialConfig, TrialConfig)> = vec![
        (
            "breeze",
            config(BREEZE, one("minecraft:breeze", None), false),
            config(BREEZE_OMINOUS, one("minecraft:breeze", None), true),
        ),
        (
            "melee/husk",
            config(BASE, one("minecraft:husk", None), false),
            config(BASE, one("minecraft:husk", Some(EQUIPMENT_MELEE)), true),
        ),
        (
            "melee/spider",
            config(BASE, one("minecraft:spider", None), false),
            config(MELEE_OMINOUS, one("minecraft:spider", None), true),
        ),
        (
            "melee/zombie",
            config(BASE, one("minecraft:zombie", None), false),
            config(BASE, one("minecraft:zombie", Some(EQUIPMENT_MELEE)), true),
        ),
        (
            "ranged/poison_skeleton",
            config(BASE, one("minecraft:bogged", None), false),
            config(BASE, one("minecraft:bogged", Some(EQUIPMENT_RANGED)), true),
        ),
        (
            "ranged/skeleton",
            config(BASE, one("minecraft:skeleton", None), false),
            config(
                BASE,
                one("minecraft:skeleton", Some(EQUIPMENT_RANGED)),
                true,
            ),
        ),
        (
            "ranged/stray",
            config(BASE, one("minecraft:stray", None), false),
            config(BASE, one("minecraft:stray", Some(EQUIPMENT_RANGED)), true),
        ),
        (
            "slow_ranged/poison_skeleton",
            config(SLOW_RANGED, one("minecraft:bogged", None), false),
            config(
                SLOW_RANGED,
                one("minecraft:bogged", Some(EQUIPMENT_RANGED)),
                true,
            ),
        ),
        (
            "slow_ranged/skeleton",
            config(SLOW_RANGED, one("minecraft:skeleton", None), false),
            config(
                SLOW_RANGED,
                one("minecraft:skeleton", Some(EQUIPMENT_RANGED)),
                true,
            ),
        ),
        (
            "slow_ranged/stray",
            config(SLOW_RANGED, one("minecraft:stray", None), false),
            config(
                SLOW_RANGED,
                one("minecraft:stray", Some(EQUIPMENT_RANGED)),
                true,
            ),
        ),
        (
            "small_melee/baby_zombie",
            config(BABY, baby(None), false),
            config(BABY, baby(Some(EQUIPMENT_MELEE)), true),
        ),
        (
            "small_melee/cave_spider",
            config(BASE, one("minecraft:cave_spider", None), false),
            config(MELEE_OMINOUS, one("minecraft:cave_spider", None), true),
        ),
        (
            "small_melee/silverfish",
            config(BASE, one("minecraft:silverfish", None), false),
            config(MELEE_OMINOUS, one("minecraft:silverfish", None), true),
        ),
        (
            "small_melee/slime",
            config(BASE, slimes(), false),
            config(MELEE_OMINOUS, slimes(), true),
        ),
    ];
    entries
        .into_iter()
        .flat_map(|(key, normal, ominous)| {
            [
                (format!("minecraft:trial_chamber/{key}/normal"), normal),
                (format!("minecraft:trial_chamber/{key}/ominous"), ominous),
            ]
        })
        .collect()
}

/// `TrialSpawner.FullConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct FullConfig {
    /// `normal_config`.
    pub normal: TrialConfig,
    /// `ominous_config`.
    pub ominous: TrialConfig,
    /// `target_cooldown_length`.
    pub target_cooldown_length: i32,
    /// `required_player_range`.
    pub required_player_range: i32,
    /// The registry key `normal` came from (a reference holder, saved as its id), if any.
    pub normal_id: Option<String>,
    /// The registry key `ominous` came from, if any.
    pub ominous_id: Option<String>,
}

impl Default for FullConfig {
    fn default() -> Self {
        Self {
            normal: TrialConfig::default(),
            ominous: TrialConfig::default(),
            target_cooldown_length: DEFAULT_TARGET_COOLDOWN_LENGTH,
            required_player_range: DEFAULT_REQUIRED_PLAYER_RANGE,
            normal_id: None,
            ominous_id: None,
        }
    }
}

impl FullConfig {
    /// The configuration of `nbt`, or the default one when any part fails to decode.
    pub fn decode(nbt: &Compound) -> Self {
        Self::try_decode(nbt).unwrap_or_default()
    }

    fn try_decode(nbt: &Compound) -> Option<Self> {
        let holder = |key: &str| match nbt.get(key) {
            None => Some((TrialConfig::default(), None)),
            Some(Tag::String(id)) => {
                registry_entry(id).map(|(key, config)| (config.clone(), Some(key.clone())))
            }
            Some(Tag::Compound(inline)) => TrialConfig::decode(inline).map(|config| (config, None)),
            Some(_) => None,
        };
        let target_cooldown_length = match nbt.get("target_cooldown_length") {
            None => DEFAULT_TARGET_COOLDOWN_LENGTH,
            Some(tag) => tag.to_int().filter(|value| *value >= 0)?,
        };
        let required_player_range = match nbt.get("required_player_range") {
            None => DEFAULT_REQUIRED_PLAYER_RANGE,
            Some(tag) => tag.to_int().filter(|value| (1..=128).contains(value))?,
        };
        let (normal, normal_id) = holder("normal_config")?;
        let (ominous, ominous_id) = holder("ominous_config")?;
        Some(Self {
            normal,
            ominous,
            target_cooldown_length,
            required_player_range,
            normal_id,
            ominous_id,
        })
    }

    /// `FullConfig.MAP_CODEC` into `out` in place: a registry config as its id, an inline one
    /// as its compound, and every field at its default removed (the codec omits it).
    pub fn encode(&self, out: &mut Compound) {
        let holder = |config: &TrialConfig, id: &Option<String>| {
            if let Some(id) = id {
                return Some(Tag::String(id.as_str().into()));
            }
            let inline = config.encode();
            (!inline.is_empty()).then_some(Tag::Compound(inline))
        };
        put(out, "normal_config", holder(&self.normal, &self.normal_id));
        put(
            out,
            "ominous_config",
            holder(&self.ominous, &self.ominous_id),
        );
        put(
            out,
            "target_cooldown_length",
            (self.target_cooldown_length != DEFAULT_TARGET_COOLDOWN_LENGTH)
                .then_some(Tag::Int(self.target_cooldown_length)),
        );
        put(
            out,
            "required_player_range",
            (self.required_player_range != DEFAULT_REQUIRED_PLAYER_RANGE)
                .then_some(Tag::Int(self.required_player_range)),
        );
    }
}

/// `TrialSpawnerStateData` as saved (`Packed`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrialData {
    /// `registered_players`, in detection order.
    pub detected_players: Vec<u128>,
    /// `current_mobs`, in spawn order.
    pub current_mobs: Vec<u128>,
    /// `cooldown_ends_at`.
    pub cooldown_ends_at: i64,
    /// `next_mob_spawns_at`.
    pub next_mob_spawns_at: i64,
    /// `total_mobs_spawned`.
    pub total_mobs_spawned: i32,
    /// `spawn_data`: the next `SpawnData`.
    pub next_spawn_data: Option<Compound>,
    /// `ejecting_loot_table`.
    pub ejecting_loot_table: Option<String>,
}

impl TrialData {
    /// `reset`.
    pub fn reset(&mut self) {
        self.current_mobs.clear();
        self.next_spawn_data = None;
        self.reset_statistics();
    }

    /// `resetStatistics`.
    pub fn reset_statistics(&mut self) {
        self.detected_players.clear();
        self.total_mobs_spawned = 0;
        self.next_mob_spawns_at = 0;
        self.cooldown_ends_at = 0;
    }

    fn decode(nbt: &Compound) -> Self {
        let long = |key: &str| nbt.get(key).and_then(Tag::to_long).unwrap_or(0);
        Self {
            detected_players: uuids(nbt, "registered_players"),
            current_mobs: uuids(nbt, "current_mobs"),
            cooldown_ends_at: long("cooldown_ends_at"),
            next_mob_spawns_at: long("next_mob_spawns_at"),
            total_mobs_spawned: nbt
                .int("total_mobs_spawned")
                .filter(|total| *total >= 0)
                .unwrap_or(0),
            next_spawn_data: nbt
                .compound("spawn_data")
                .filter(|data| is_spawn_data(data))
                .cloned(),
            ejecting_loot_table: nbt.string("ejecting_loot_table").map(str::to_owned),
        }
    }

    fn encode(&self, out: &mut Compound) {
        let list = |ids: &[u128]| {
            (!ids.is_empty()).then(|| Tag::List(ids.iter().map(|&id| uuid_tag(id)).collect()))
        };
        put(out, "registered_players", list(&self.detected_players));
        put(out, "current_mobs", list(&self.current_mobs));
        put(
            out,
            "cooldown_ends_at",
            (self.cooldown_ends_at != 0).then_some(Tag::Long(self.cooldown_ends_at)),
        );
        put(
            out,
            "next_mob_spawns_at",
            (self.next_mob_spawns_at != 0).then_some(Tag::Long(self.next_mob_spawns_at)),
        );
        put(
            out,
            "total_mobs_spawned",
            (self.total_mobs_spawned != 0).then_some(Tag::Int(self.total_mobs_spawned)),
        );
        // An unreadable saved spawn data is left as it was.
        if let Some(data) = &self.next_spawn_data {
            put(out, "spawn_data", Some(Tag::Compound(data.clone())));
        } else if out.compound("spawn_data").is_some_and(is_spawn_data) {
            put(out, "spawn_data", None);
        }
        put(
            out,
            "ejecting_loot_table",
            self.ejecting_loot_table
                .as_deref()
                .map(|id| Tag::String(id.into())),
        );
    }
}

/// Writes `value` at `key`, or removes the key (a field at its default).
fn put(out: &mut Compound, key: &str, value: Option<Tag>) {
    match value {
        Some(value) => {
            out.insert(key, value);
        }
        None => {
            out.remove(key);
        }
    }
}

/// A UUID as the int array of four.
fn uuid_tag(uuid: u128) -> Tag {
    #[allow(clippy::cast_possible_truncation, reason = "the four 32-bit words")]
    let word = |shift: u32| ((uuid >> shift) as u32).cast_signed();
    Tag::IntArray(vec![word(96), word(64), word(32), word(0)])
}

/// A list of int-array UUIDs, leniently: anything invalid makes it empty.
fn uuids(nbt: &Compound, key: &str) -> Vec<u128> {
    let Some(list) = nbt.list(key) else {
        return Vec::new();
    };
    let parsed: Option<Vec<u128>> = list
        .iter()
        .map(|tag| match tag {
            Tag::IntArray(words) if words.len() == 4 => Some(
                words
                    .iter()
                    .fold(0_u128, |acc, w| (acc << 32) | u128::from(w.cast_unsigned())),
            ),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for id in parsed.unwrap_or_default() {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The saved state of a trial spawner; see the module documentation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrialSpawner {
    /// The state data.
    pub data: TrialData,
    /// The configuration.
    pub config: FullConfig,
}

impl TrialSpawner {
    /// `TrialSpawner.load` (see the module documentation).
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            data: TrialData::decode(nbt),
            config: FullConfig::decode(nbt),
        }
    }

    /// `TrialSpawner.store` into `out` in place (see the module documentation).
    pub fn encode(&self, out: &mut Compound) {
        self.data.encode(out);
        self.config.encode(out);
    }

    /// The active config (`activeConfig`).
    pub fn active_config(&self, ominous: bool) -> &TrialConfig {
        if ominous {
            &self.config.ominous
        } else {
            &self.config.normal
        }
    }
}

/// What one tick decided besides the data.
#[derive(Debug, Default)]
struct Effects {
    /// A `setChanged` was counted (the chunk becomes unsaved).
    changed: bool,
    /// `sendBlockUpdated` (the update tag goes out again).
    resend: bool,
    /// `removeOminous`.
    remove_ominous: bool,
}

/// One tick's view of the spawner.
struct Tick<'a> {
    pos: BlockPos,
    now: i64,
    ominous: bool,
    state: TrialState,
    spawner: &'a mut TrialSpawner,
    effects: Effects,
}

impl Tick<'_> {
    fn config(&self) -> &TrialConfig {
        self.spawner.active_config(self.ominous)
    }

    /// `markUpdated`.
    fn mark_updated(&mut self) {
        self.effects.changed = true;
        self.effects.resend = true;
    }

    /// `getOrCreateNextSpawnData`: the next spawn data, drawn from the active potentials with
    /// `L` when unset (`markUpdated`).
    fn next_spawn_data(&mut self, world: &mut dyn BlockWorld) -> Compound {
        if let Some(data) = &self.spawner.data.next_spawn_data {
            return data.clone();
        }
        let potentials = self.config().spawn_potentials.clone();
        let selected = pick_weighted(&potentials, &mut world.context().random);
        let data = selected.unwrap_or_else(|| Compound::new().with("entity", Compound::new()));
        self.spawner.data.next_spawn_data = Some(data.clone());
        self.mark_updated();
        data
    }

    /// `hasMobToSpawn`.
    fn has_mob_to_spawn(&mut self, world: &mut dyn BlockWorld) -> bool {
        let data = self.next_spawn_data(world);
        data.compound("entity")
            .is_some_and(|entity| entity.string("id").is_some())
            || !self.config().spawn_potentials.is_empty()
    }
}

/// Whether the block entity at `pos` is a trial spawner's.
fn is_trial_spawner(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.block_entity(pos).is_some_and(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
            == Some("minecraft:trial_spawner")
    })
}

/// `canSpawnInLevel`.
fn can_spawn_in_level(world: &dyn BlockWorld) -> bool {
    let context = world.context_ref();
    context.rules.spawner_blocks_work
        && context.environment.difficulty != 0
        && context.rules.spawn_mobs
}

/// `BlockPos.asLong`.
fn as_long(pos: BlockPos) -> i64 {
    ((i64::from(pos.x) & 0x3FF_FFFF) << 38)
        | ((i64::from(pos.z) & 0x3FF_FFFF) << 12)
        | (i64::from(pos.y) & 0xFFF)
}

/// The centre of `pos`.
fn center(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    )
}

/// `inLineOfSight`: the segment from `from` to the centre of `pos` hits nothing, or hits the
/// block at `pos` first (the visual shapes, as `ClipContext.Block.VISUAL`).
fn in_line_of_sight(world: &dyn BlockWorld, pos: BlockPos, from: Vec3) -> bool {
    crate::interaction::clip::clip_visual(world, from, center(pos)).is_none_or(|hit| hit.pos == pos)
}

/// `PlayerDetector.NO_CREATIVE_PLAYERS`: the UUIDs of the survival and adventure players
/// whose block position is closer than `range` to `pos`, seeing the spawner when `sight`.
fn detect_players(world: &dyn BlockWorld, pos: BlockPos, range: i32, sight: bool) -> Vec<u128> {
    let range = f64::from(range);
    world
        .players()
        .iter()
        .filter(|player| {
            if player.spectator || player.game_mode == plank_types::GameMode::Creative {
                return false;
            }
            let block = containing(player.feet);
            let (dx, dy, dz) = (
                f64::from(block.x - pos.x),
                f64::from(block.y - pos.y),
                f64::from(block.z - pos.z),
            );
            dx * dx + dy * dy + dz * dz < range * range
        })
        .filter(|player| !sight || in_line_of_sight(world, pos, player.eyes))
        .map(|player| player.uuid)
        .collect()
}

/// `tryDetectPlayers` (see the module documentation).
fn try_detect_players(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) {
    if as_long(tick.pos).wrapping_add(tick.now) % 20 != 0 {
        return;
    }
    if tick.state == TrialState::Cooldown && tick.ominous {
        return;
    }
    let range = tick.spawner.config.required_player_range;
    let in_sight = detect_players(world.as_dyn(), tick.pos, range, true);
    let mut became_ominous = false;
    if !tick.ominous && !in_sight.is_empty() {
        let players = world.players().to_vec();
        if let Some((uuid, kind)) = find_ominous_player(&in_sight, &players) {
            let player = players.iter().find(|player| player.uuid == uuid);
            if kind == OminousEffect::BadOmen {
                let amplifier = player.and_then(|player| player.bad_omen).unwrap_or(0);
                if let Some(player) = player {
                    world.context().omen_updates.push(OmenUpdate {
                        player: player.entity_id,
                        remove_bad_omen: true,
                        trial_omen: trial_omen_duration(amplifier),
                    });
                }
            }
            // `levelEvent(3020, BlockPos.containing(player.getEyePosition()), 0)`.
            if let Some(player) = player {
                level_event(world, EVENT_OMEN, containing(player.eyes), 0);
            }
            apply_ominous(world, tick);
            became_ominous = true;
        }
    }
    if tick.state != TrialState::Cooldown || became_ominous {
        let found = if tick.spawner.data.detected_players.is_empty() {
            in_sight
        } else {
            detect_players(world.as_dyn(), tick.pos, range, false)
        };
        let data = &mut tick.spawner.data;
        let mut added = false;
        for id in found {
            if !data.detected_players.contains(&id) {
                data.detected_players.push(id);
                added = true;
            }
        }
        if added {
            data.next_mob_spawns_at = data
                .next_mob_spawns_at
                .max(tick.now + DETECT_PLAYER_SPAWN_BUFFER);
            // The conversion sends no detected-players event this tick (vanilla's `!hasOminous`).
            if !became_ominous {
                let event = if tick.ominous {
                    EVENT_DETECTED_OMINOUS
                } else {
                    EVENT_DETECTED
                };
                let count = i32::try_from(data.detected_players.len()).unwrap_or(i32::MAX);
                level_event(world, event, tick.pos, count);
            }
        }
    }
}

/// `TrialSpawner.applyOminous` and `TrialSpawnerData.resetAfterBecomingOminous`: the block
/// becomes ominous (level event 3020 data 1), the tracked mobs are discarded with their
/// preserved equipment, the ominous config takes over and the item spawner cooldown starts.
fn apply_ominous(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) {
    let block = world.state(tick.pos);
    world.set_block_default(
        tick.pos,
        state::with_bool(block, "ominous", true),
        UpdateFlags::ALL,
    );
    level_event(world, EVENT_OMEN, tick.pos, 1);
    tick.ominous = true;
    let current = std::mem::take(&mut tick.spawner.data.current_mobs);
    for uuid in current {
        let Some(id) = world.context_ref().entities.id_of_uuid(uuid) else {
            continue;
        };
        let position = world
            .context_ref()
            .entities
            .get(id)
            .map_or(tick.pos, |entity| entity.base.block_pos());
        level_event(world, EVENT_SPAWNED_AT_MOB, position, 0);
        drop_preserved_equipment(world, id);
        crate::entity::remove_entity(world, id, RemovalReason::Discarded);
    }
    let ominous = tick.spawner.config.ominous.clone();
    if !ominous.spawn_potentials.is_empty() {
        tick.spawner.data.next_spawn_data = None;
    }
    tick.spawner.data.total_mobs_spawned = 0;
    tick.spawner.data.current_mobs.clear();
    tick.spawner.data.next_mob_spawns_at = tick.now + i64::from(ominous.ticks_between_spawn);
    tick.mark_updated();
    tick.spawner.data.cooldown_ends_at = tick.now + TICKS_BETWEEN_ITEM_SPAWNERS;
}

/// `TrialSpawnerStateData.getDispensingItems`: the ominous item table rolled with the
/// position-seeded random (`getRandomItems(params, seed)`, so no shared sequence moves), each
/// stack of weight its count.
fn dispensing_items(
    world: &mut dyn BlockWorld,
    config: &TrialConfig,
    pos: BlockPos,
) -> Vec<(i32, ItemStack)> {
    let Some(table) = reward_table(&config.items_to_drop_when_ominous) else {
        return Vec::new();
    };
    let seed = world
        .context_ref()
        .loot_sequences
        .world_seed()
        .wrapping_add(low_resolution_pos(pos));
    let mut random = crate::util::java_random::JavaRandom::new(seed);
    let ctx = crate::loot::eval::LootContext {
        world: world.as_dyn(),
        pos,
        state: 0,
        block_entity: None,
        tool: None,
        entity_present: false,
        luck: 0.0,
        maps: world.exploration_maps(),
    };
    crate::loot::eval::generate(table, &ctx, &mut random)
        .into_iter()
        .filter(|stack| !stack.is_empty())
        .map(|stack| (stack.count(), stack.copy_with_count(1)))
        .collect()
}

/// `TrialSpawnerStateData.lowResolutionPosition`: the position divided by 30 (20 in y), as a
/// packed long.
fn low_resolution_pos(pos: BlockPos) -> i64 {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "Java's float division and floor"
    )]
    let (x, y, z) = (
        (pos.x as f32 / 30.0).floor() as i32,
        (pos.y as f32 / 20.0).floor() as i32,
        (pos.z as f32 / 30.0).floor() as i32,
    );
    as_long(BlockPos::new(x, y, z))
}

/// `TrialSpawnerState.spawnOminousOminousItemSpawner`: while the ominous spawner is active,
/// one weighted ominous item is drawn with the level random every tick; when the item spawner
/// cooldown is over, it is placed above a nearby mob or player and the cooldown restarts.
fn spawn_ominous_item_spawner(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) {
    let config = tick.config().clone();
    let items = dispensing_items(world, &config, tick.pos);
    let chosen = pick_weighted(&items, &mut world.context().random).unwrap_or(ItemStack::EMPTY);
    if chosen.is_empty() {
        return;
    }
    if tick.now < tick.spawner.data.cooldown_ends_at {
        return;
    }
    let Some(at) = calculate_item_spawner_pos(world, tick) else {
        return;
    };
    if crate::entity::ominous_item_spawner::spawn(world, at, chosen).is_none() {
        return;
    }
    let pitch = {
        let random = &mut world.context().random;
        (random.next_float() - random.next_float()) * 0.2 + 1.0
    };
    play_sound_with(
        world,
        containing(at),
        "minecraft:block.trial_spawner.spawn_item_begin",
        crate::world::events::SoundSource::Blocks,
        1.0,
        pitch,
    );
    tick.spawner.data.cooldown_ends_at = tick.now + TICKS_BETWEEN_ITEM_SPAWNERS;
}

/// `TrialSpawnerState.calculatePositionToSpawnSpawner`: above a random nearby mob or player.
fn calculate_item_spawner_pos(world: &mut dyn BlockWorld, tick: &Tick<'_>) -> Option<Vec3> {
    let range = f64::from(tick.spawner.config.required_player_range);
    let center = center(tick.pos);
    let players = world.players().to_vec();
    let nearby_players: Vec<(Vec3, f64)> = tick
        .spawner
        .data
        .detected_players
        .iter()
        .filter_map(|uuid| players.iter().find(|player| player.uuid == *uuid))
        .filter(|player| {
            !player.spectator
                && player.game_mode != plank_types::GameMode::Creative
                && player.alive
                && player.feet.distance_squared(center) <= range * range
        })
        .map(|player| (player.feet, player.bounding_box[4] - player.bounding_box[1]))
        .collect();
    if nearby_players.is_empty() {
        return None;
    }
    let nearby_mobs: Vec<(Vec3, f64)> = tick
        .spawner
        .data
        .current_mobs
        .iter()
        .filter_map(|uuid| {
            world
                .context_ref()
                .entities
                .iter()
                .find(|entity| entity.base.uuid == *uuid)
        })
        .filter(|entity| {
            entity.base.is_alive() && entity.base.pos.distance_squared(center) <= range * range
        })
        .map(|entity| (entity.base.pos, f64::from(entity.base.height)))
        .collect();
    let random = &mut world.context().random;
    let eligible: &[(Vec3, f64)] = if random.next_boolean() {
        &nearby_mobs
    } else {
        &nearby_players
    };
    let (from, height) = match eligible {
        [] => return None,
        [one] => *one,
        many => {
            let index = usize::try_from(
                random.next_int_bounded(i32::try_from(many.len()).unwrap_or(i32::MAX)),
            )
            .unwrap_or(0);
            many[index]
        }
    };
    position_above(world, from, height)
}

/// `TrialSpawnerState.calculatePositionAbove`: `bbHeight + 2 + nextInt(4)` above, clipped
/// down to the centre of the first hit block minus one, when the block below is not solid.
/// A miss uses the block at the end of the segment, as vanilla's `BlockHitResult.miss` does.
fn position_above(world: &mut dyn BlockWorld, from: Vec3, bb_height: f64) -> Option<Vec3> {
    let up = bb_height + 2.0 + f64::from(world.context().random.next_int_bounded(4));
    let target = Vec3::new(from.x, from.y + up, from.z);
    let hit = crate::interaction::clip::clip_visual(world.as_dyn(), from, target);
    let hit = hit.map_or_else(|| containing(target), |hit| hit.pos);
    let down = Vec3::new(
        f64::from(hit.x) + 0.5,
        f64::from(hit.y) - 0.5,
        f64::from(hit.z) + 0.5,
    );
    let below = containing(down);
    let state = world.state(below);
    let shape = crate::entity::physics::shapes::collision_shape_for(
        world.as_dyn(),
        state,
        below,
        &crate::entity::physics::shapes::CollisionContext::empty(),
    );
    shape.is_empty().then_some(down)
}

/// `level.playSound(null, pos, sound, source, volume, pitch)`.
fn play_sound_with(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    sound: &str,
    source: crate::world::events::SoundSource,
    volume: f32,
    pitch: f32,
) {
    crate::redstone::interact::play_sound(world, pos, sound, source, volume, pitch, None);
}

/// `Mob.dropPreservedEquipment(level)`: every equipment slot whose drop chance is above one is
/// dropped at the mob's position and cleared.
fn drop_preserved_equipment(world: &mut dyn BlockWorld, id: i32) {
    let position = world
        .context_ref()
        .entities
        .get(id)
        .map_or(BlockPos::new(0, 0, 0), |entity| entity.base.block_pos());
    let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        return;
    };
    let mut dropped = Vec::new();
    for slot in crate::enchant::EQUIPMENT_ORDER {
        let stack = mob.mob.equipment.get(slot).clone();
        if stack.is_empty() || mob.mob.drop_chances.get(slot) <= 1.0 {
            continue;
        }
        mob.mob.equipment.set(slot, plank_items::ItemStack::EMPTY);
        dropped.push((slot, stack));
    }
    for (slot, stack) in dropped {
        post_equip_event(
            world,
            EntityRef::Stored(id),
            slot,
            &stack,
            &plank_items::ItemStack::EMPTY,
        );
        let motion = crate::entity::item::default_motion(&mut world.context().entity_random);
        world
            .context()
            .events
            .push(crate::world::events::WorldEvent::SpawnItem {
                pos: [
                    f64::from(position.x) + 0.5,
                    f64::from(position.y) + 0.5,
                    f64::from(position.z) + 0.5,
                ],
                stack,
                motion: Some(motion),
                pickup_delay: crate::entity::item::DEFAULT_PICKUP_DELAY,
                thrower: None,
                owner: None,
            });
    }
}

/// Whether a tracked mob is lost (`shouldMobBeUntracked`), for every tracked UUID; one query
/// of the spawner's surroundings through the spatial index, then the players (they live
/// outside that index, while vanilla's `level.getEntity` finds them too).
fn untracked(world: &dyn BlockWorld, pos: BlockPos, tracked: &[u128]) -> Vec<bool> {
    let reach = f64::from(MAX_MOB_TRACKING_DISTANCE + 1);
    let area = [
        f64::from(pos.x) - reach,
        f64::from(pos.y) - reach,
        f64::from(pos.z) - reach,
        f64::from(pos.x) + 1.0 + reach,
        f64::from(pos.y) + 1.0 + reach,
        f64::from(pos.z) + 1.0 + reach,
    ];
    let mut kept = vec![false; tracked.len()];
    let limit = i64::from(MAX_MOB_TRACKING_DISTANCE * MAX_MOB_TRACKING_DISTANCE);
    world.context_ref().entities.query_each(&area, |_, entity| {
        let Some(entity) = entity else {
            return;
        };
        let Some(index) = tracked.iter().position(|&id| id == entity.base.uuid) else {
            return;
        };
        let block = entity.base.block_pos();
        let (dx, dy, dz) = (
            i64::from(block.x - pos.x),
            i64::from(block.y - pos.y),
            i64::from(block.z - pos.z),
        );
        if entity.base.is_alive() && dx * dx + dy * dy + dz * dz <= limit {
            kept[index] = true;
        }
    });
    for index in 0..kept.len() {
        if kept[index] {
            continue;
        }
        let Some(player) = world
            .players()
            .iter()
            .find(|player| player.uuid == tracked[index])
        else {
            continue;
        };
        let block = containing(player.feet);
        let (dx, dy, dz) = (
            i64::from(block.x - pos.x),
            i64::from(block.y - pos.y),
            i64::from(block.z - pos.z),
        );
        if player.alive && dx * dx + dy * dy + dz * dz <= limit {
            kept[index] = true;
        }
    }
    kept.into_iter().map(|kept| !kept).collect()
}

/// The trial spawner tick: see the module documentation.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if !is_trial_spawner(world.as_dyn(), pos) {
        return;
    }
    let Some(nbt) = world.block_entity(pos).map(|entity| &entity.nbt) else {
        return;
    };
    let mut spawner = TrialSpawner::decode(nbt);
    let before = spawner.clone();
    let block = world.state(pos);
    let ominous = state::get_bool(block, "ominous");
    let now = world.game_time();
    let mut tick = Tick {
        pos,
        now,
        ominous,
        state: TrialState::of(block),
        spawner: &mut spawner,
        effects: Effects::default(),
    };
    if !tick.spawner.data.current_mobs.is_empty() {
        let lost = untracked(world.as_dyn(), pos, &tick.spawner.data.current_mobs);
        if lost.iter().any(|&lost| lost) {
            let mut flags = lost.into_iter();
            tick.spawner
                .data
                .current_mobs
                .retain(|_| !flags.next().unwrap_or(false));
            tick.spawner.data.next_mob_spawns_at =
                now + i64::from(tick.config().ticks_between_spawn);
        }
    }
    let next = tick_and_get_next(world, &mut tick);
    let mut effects = tick.effects;
    let current = tick.state;
    if next != current {
        effects.changed = true;
    }
    if spawner != before || effects.changed {
        let entity = if effects.changed {
            world.block_entity_mut(pos)
        } else {
            world.block_entity_quiet_mut(pos)
        };
        if let Some(entity) = entity {
            spawner.encode(&mut entity.nbt);
        }
    }
    if effects.resend {
        world.block_changed(pos);
    }
    if effects.remove_ominous {
        let state = world.state(pos);
        world.set_block_default(
            pos,
            state::with_bool(state, "ominous", false),
            UpdateFlags::ALL,
        );
    }
    if next != current {
        let state = world.state(pos);
        world.set_block_default(
            pos,
            state::with(state, "trial_spawner_state", next.name()),
            UpdateFlags::ALL,
        );
    }
}

/// `TrialSpawnerState.tickAndGetNext`.
fn tick_and_get_next(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) -> TrialState {
    use TrialState as S;
    match tick.state {
        S::Inactive => {
            let data = tick.next_spawn_data(world);
            let named = data
                .compound("entity")
                .and_then(|entity| entity.string("id"))
                .and_then(type_id)
                .is_some();
            if named {
                S::WaitingForPlayers
            } else {
                S::Inactive
            }
        }
        S::WaitingForPlayers => {
            if !can_spawn_in_level(world.as_dyn()) {
                tick.spawner.data.reset_statistics();
                S::WaitingForPlayers
            } else if !tick.has_mob_to_spawn(world) {
                S::Inactive
            } else {
                try_detect_players(world, tick);
                if tick.spawner.data.detected_players.is_empty() {
                    S::WaitingForPlayers
                } else {
                    S::Active
                }
            }
        }
        S::Active => tick_active(world, tick),
        S::WaitingForRewardEjection => {
            let started = tick.spawner.data.cooldown_ends_at
                - i64::from(tick.spawner.config.target_cooldown_length);
            #[allow(clippy::cast_precision_loss, reason = "Java's long to float")]
            let ready = tick.now as f32 >= started as f32 + DELAY_BEFORE_EJECT;
            if ready {
                play_sound(
                    world,
                    tick.pos,
                    "minecraft:block.trial_spawner.open_shutter",
                );
                S::EjectingReward
            } else {
                S::WaitingForRewardEjection
            }
        }
        S::EjectingReward => tick_ejecting(world, tick),
        S::Cooldown => {
            try_detect_players(world, tick);
            if !tick.spawner.data.detected_players.is_empty() {
                tick.spawner.data.total_mobs_spawned = 0;
                tick.spawner.data.next_mob_spawns_at = 0;
                S::Active
            } else if tick.now >= tick.spawner.data.cooldown_ends_at {
                tick.effects.remove_ominous = true;
                tick.spawner.data.reset();
                S::WaitingForPlayers
            } else {
                S::Cooldown
            }
        }
    }
}

/// The `active` state.
fn tick_active(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) -> TrialState {
    if !can_spawn_in_level(world.as_dyn()) {
        tick.spawner.data.reset_statistics();
        return TrialState::WaitingForPlayers;
    }
    if !tick.has_mob_to_spawn(world) {
        return TrialState::Inactive;
    }
    let additional =
        i32::try_from(tick.spawner.data.detected_players.len().saturating_sub(1)).unwrap_or(0);
    try_detect_players(world, tick);
    if tick.ominous {
        spawn_ominous_item_spawner(world, tick);
    }
    let config = tick.config().clone();
    let data = &tick.spawner.data;
    if data.total_mobs_spawned >= config.target_total_mobs(additional) {
        if data.current_mobs.is_empty() {
            let data = &mut tick.spawner.data;
            data.cooldown_ends_at =
                tick.now + i64::from(tick.spawner.config.target_cooldown_length);
            data.total_mobs_spawned = 0;
            data.next_mob_spawns_at = 0;
            return TrialState::WaitingForRewardEjection;
        }
    } else if tick.now >= data.next_mob_spawns_at
        && i32::try_from(data.current_mobs.len()).unwrap_or(i32::MAX)
            < config.target_simultaneous_mobs(additional)
        && let Some(uuid) = spawn_mob(world, tick)
    {
        let data = &mut tick.spawner.data;
        data.current_mobs.push(uuid);
        data.total_mobs_spawned = data.total_mobs_spawned.saturating_add(1);
        data.next_mob_spawns_at = tick.now + i64::from(config.ticks_between_spawn);
        if let Some(entry) = pick_weighted(&config.spawn_potentials, &mut world.context().random) {
            tick.spawner.data.next_spawn_data = Some(entry);
            tick.mark_updated();
        }
    }
    TrialState::Active
}

/// The `ejecting_reward` state.
fn tick_ejecting(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) -> TrialState {
    let started =
        tick.spawner.data.cooldown_ends_at - i64::from(tick.spawner.config.target_cooldown_length);
    #[allow(clippy::cast_precision_loss, reason = "Java's long to float")]
    let elapsed = (tick.now - started) as f32;
    if elapsed % TIME_BETWEEN_EJECTIONS != 0.0 {
        return TrialState::EjectingReward;
    }
    if tick.spawner.data.detected_players.is_empty() {
        play_sound(
            world,
            tick.pos,
            "minecraft:block.trial_spawner.close_shutter",
        );
        tick.spawner.data.ejecting_loot_table = None;
        return TrialState::Cooldown;
    }
    if tick.spawner.data.ejecting_loot_table.is_none() {
        let tables = tick.config().loot_tables_to_eject.clone();
        tick.spawner.data.ejecting_loot_table = pick_weighted(&tables, &mut world.context().random);
    }
    if let Some(table) = tick.spawner.data.ejecting_loot_table.clone() {
        eject_reward(world, tick.pos, &table);
    }
    tick.spawner.data.detected_players.remove(0);
    TrialState::EjectingReward
}

/// `level.playSound(null, pos, sound, BLOCKS)`.
fn play_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    crate::redstone::interact::play_sound(
        world,
        pos,
        sound,
        crate::world::events::SoundSource::Blocks,
        1.0,
        1.0,
        None,
    );
}

/// The reward tables Plank ships (vanilla's `spawners/` tables), as loot JSON.
const REWARD_TABLES: [(&str, &str); 5] = [
    (
        CONSUMABLES,
        r#""#,
    ),
    (
        KEY,
        r#""#,
    ),
    (
        OMINOUS_CONSUMABLES,
        r#""#,
    ),
    (
        OMINOUS_KEY,
        r#""#,
    ),
    (
        ITEMS_WHEN_OMINOUS,
        r#""#,
    ),
];

/// The decoded reward table `id`.
pub fn reward_table(id: &str) -> Option<&'static crate::loot::table::LootTable> {
    static TABLES: OnceLock<Vec<(&'static str, crate::loot::table::LootTable)>> = OnceLock::new();
    TABLES
        .get_or_init(|| {
            let predicates = serde_json::Map::new();
            REWARD_TABLES
                .iter()
                .filter_map(|(id, json)| {
                    let value: serde_json::Value = serde_json::from_str(json).ok()?;
                    let table =
                        crate::loot::table::decode_entity_table(&value, &predicates).ok()?;
                    Some((*id, table))
                })
                .collect()
        })
        .iter()
        .find(|(key, _)| *key == id)
        .map(|(_, table)| table)
}

/// `ejectReward`: the table rolled with its random sequence (empty parameters), each stack
/// dropped from 1.2 above the bottom centre upwards (dispenser accuracy 2), then level event
/// 3014 when something dropped. An unknown table drops nothing.
fn eject_reward(world: &mut dyn BlockWorld, pos: BlockPos, id: &str) {
    let Some(table) = reward_table(id) else {
        return;
    };
    let sequence = table
        .random_sequence
        .clone()
        .unwrap_or_else(|| id.to_owned());
    let mut sequences = std::mem::replace(
        &mut world.context().loot_sequences,
        crate::loot::random::RandomSequences::new(0),
    );
    let mut random = sequences.get(&sequence).clone();
    let items = {
        let ctx = crate::loot::eval::LootContext {
            world: world.as_dyn(),
            pos,
            state: 0,
            block_entity: None,
            tool: None,
            entity_present: false,
            luck: 0.0,
            maps: None,
        };
        crate::loot::eval::generate(table, &ctx, &mut random)
    };
    *sequences.get(&sequence) = random;
    world.context().loot_sequences = sequences;
    if items.is_empty() {
        return;
    }
    let at = [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 1.2,
        f64::from(pos.z) + 0.5,
    ];
    for item in items {
        crate::redstone::dispenser::spawn_item(world, item, 2, crate::world::Direction::Up, at);
    }
    level_event(world, EVENT_EJECTED, pos, 0);
}

/// `SpawnData.getEquipment`: a loot table and the drop chance of each equipped slot.
#[derive(Debug, Clone, Default, PartialEq)]
struct EquipmentTable {
    /// `loot_table`.
    loot_table: String,
    /// `slot_drop_chances` given as one float for every slot.
    all_drop_chances: Option<f32>,
    /// `slot_drop_chances` given per slot.
    drop_chances: Vec<(EquipmentSlot, f32)>,
}

impl EquipmentTable {
    /// Decodes the `equipment` compound of a spawn data; `None` when absent or without a
    /// table id (the codec requires `loot_table`).
    fn decode(compound: Option<&Compound>) -> Option<Self> {
        let compound = compound?;
        let loot_table = compound.string("loot_table")?.to_owned();
        let mut table = Self {
            loot_table,
            ..Self::default()
        };
        if let Some(tag) = compound.get("slot_drop_chances") {
            match tag.to_float() {
                Some(chance) => table.all_drop_chances = Some(chance),
                None => {
                    if let Tag::Compound(map) = tag {
                        for (name, value) in map.iter() {
                            let Some(slot) =
                                EquipmentSlot::ALL.iter().find(|slot| slot.name() == name)
                            else {
                                continue;
                            };
                            if let Some(chance) = value.to_float() {
                                table.drop_chances.push((*slot, chance));
                            }
                        }
                    }
                }
            }
        }
        Some(table)
    }

    /// The drop chance for `slot`, `None` to keep the mob's default.
    fn drop_chance(&self, slot: EquipmentSlot) -> Option<f32> {
        self.drop_chances
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, chance)| *chance)
            .or(self.all_drop_chances)
    }
}

/// `EquipmentUser.equip`: rolls the equipment table with its random sequence and puts each
/// stack in its slot (the equippable component's, else the main hand), setting the table's
/// drop chance.
fn equip_mob(world: &mut dyn BlockWorld, mob: &mut Entity, equipment: &EquipmentTable) {
    let Some(table) = crate::loot::trial_chamber::table(&equipment.loot_table) else {
        return;
    };
    let sequence = table
        .random_sequence
        .clone()
        .unwrap_or_else(|| equipment.loot_table.clone());
    let mut sequences = std::mem::replace(
        &mut world.context().loot_sequences,
        crate::loot::random::RandomSequences::new(0),
    );
    let mut random = sequences.get(&sequence).clone();
    let items = {
        let ctx = crate::loot::eval::LootContext {
            world: world.as_dyn(),
            pos: mob.base.block_pos(),
            state: 0,
            block_entity: None,
            tool: None,
            entity_present: false,
            luck: 0.0,
            maps: None,
        };
        crate::loot::eval::generate(table, &ctx, &mut random)
    };
    *sequences.get(&sequence) = random;
    world.context().loot_sequences = sequences;
    let EntityKind::Mob(state) = &mut mob.kind else {
        return;
    };
    let mut inserted: Vec<EquipmentSlot> = Vec::new();
    for stack in items {
        let Some(slot) = resolve_equipment_slot(&stack, &inserted) else {
            continue;
        };
        let stack = match slot {
            EquipmentSlot::Mainhand | EquipmentSlot::Offhand => stack,
            _ => stack.copy_with_count(1),
        };
        state.mob.equipment.set(slot, stack);
        if let Some(chance) = equipment.drop_chance(slot) {
            state.mob.drop_chances.set(slot, chance);
        }
        inserted.push(slot);
    }
}

/// `EquipmentUser.resolveSlot`: the equippable component's slot when it was not filled yet,
/// else the main hand.
fn resolve_equipment_slot(stack: &ItemStack, inserted: &[EquipmentSlot]) -> Option<EquipmentSlot> {
    if stack.is_empty() {
        return None;
    }
    if let Some(ComponentValue::Equippable(equippable)) = stack.get(ComponentType::EQUIPPABLE) {
        let slot = equippable.slot;
        if !inserted.contains(&slot) {
            return Some(slot);
        }
    } else if !inserted.contains(&EquipmentSlot::Mainhand) {
        return Some(EquipmentSlot::Mainhand);
    }
    None
}

/// `spawnMob` (see the module documentation): the tracked mob's UUID.
fn spawn_mob(world: &mut dyn BlockWorld, tick: &mut Tick<'_>) -> Option<u128> {
    let reason = SpawnReason::TrialSpawner;
    let data = tick.next_spawn_data(world);
    let equipment = EquipmentTable::decode(data.compound("equipment"));
    let entity_tag = data.compound("entity")?.clone();
    let kind = entity_tag.string("id").and_then(type_id)?;
    let range = tick.config().spawn_range;
    let at = match explicit_pos(&entity_tag) {
        Some(at) => at,
        None => random_pos(tick.pos, range, &mut world.context().random),
    };
    if !(at.x.is_finite() && at.y.is_finite() && at.z.is_finite()) {
        return None;
    }
    if !spawn_box_free(world.as_dyn(), kind, at) || !in_line_of_sight(world.as_dyn(), tick.pos, at)
    {
        return None;
    }
    let block = containing(at);
    if crate::entity::mob::species::Species::for_type(kind).has_runtime_codec() {
        let mut l = world.context_ref().random.clone();
        let ok = placement::check_type_rule(world.as_dyn(), kind, reason, block, &mut l);
        world.context().random = l;
        if !ok {
            return None;
        }
    }
    if custom_rules_pass(world.as_dyn(), &data, block) == Some(false) {
        return None;
    }
    let mut mob = construct(world, kind, &entity_tag, at)?;
    let yaw = world.context().random.next_float() * 360.0;
    set_spawn_yaw(&mut mob, yaw);
    if !placement::check_obstruction(world.as_dyn(), &mob) {
        return None;
    }
    if entity_tag.len() == 1 {
        spawn::finalize_spawn(
            world,
            &mut mob,
            reason,
            &mut spawn::SpawnGroupData::default(),
        );
    }
    if let EntityKind::Mob(state) = &mut mob.kind {
        state.mob.persistence_required = true;
    }
    if let Some(equipment) = &equipment {
        equip_mob(world, &mut mob, equipment);
    }
    let uuid = mob.base.uuid;
    let id = spawn::add_mob(world, mob, reason)?;
    let flame = i32::from(tick.ominous);
    level_event(world, EVENT_SPAWNED_AT_SPAWNER, tick.pos, flame);
    level_event(world, EVENT_SPAWNED_AT_MOB, block, flame);
    world.post_game_event(
        GameEvent::ENTITY_PLACE,
        block_center(block),
        &GameEventContext::of(EntityRef::Stored(id)),
    );
    Some(uuid)
}

/// `TrialSpawner.overrideEntityToSpawn` (a spawn egg): the data resets, both configs spawn only
/// `name`, and the state becomes `inactive` (`setChanged`, `setBlockAndUpdate`).
pub fn override_entity(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    name: &str,
    entity_data: Option<&Compound>,
) {
    let Some(nbt) = world.block_entity(pos).map(|entity| &entity.nbt) else {
        return;
    };
    let mut spawner = TrialSpawner::decode(nbt);
    spawner.data.reset();
    // `overrideEntity`: direct holders, saved inline.
    spawner.config.normal = spawner.config.normal.with_spawning(name, entity_data);
    spawner.config.ominous = spawner.config.ominous.with_spawning(name, entity_data);
    spawner.config.normal_id = None;
    spawner.config.ominous_id = None;
    if let Some(entity) = world.block_entity_mut(pos) {
        spawner.encode(&mut entity.nbt);
    }
    let state = world.state(pos);
    world.set_block_default(
        pos,
        state::with(state, "trial_spawner_state", TrialState::Inactive.name()),
        UpdateFlags::ALL,
    );
}

#[cfg(test)]
mod tests;
