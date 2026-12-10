//! One raid's stored record (M11e SK-W): `Raid.MAP_CODEC` plus the store's id.
//!
//! A raid is saved as `{id, started, active, ticks_active, raid_omen_level, groups_spawned,
//! cooldown_ticks, post_raid_ticks, total_health, group_count, status, center,
//! heroes_of_the_village}` inside the `raids` list of `minecraft:raids` ([`super::raid_store`]).
//! [`RaidData`] reads and writes exactly those keys and keeps every other key of the stored
//! compound untouched, so unknown data (a newer field, a Paper addition) survives a load and a
//! save.
//!
//! The constants are the source's: the pre-raid countdown, the timeout, the celebration and
//! post-raid limits, the active search radius, the omen cap and the hero duration. RS owns
//! what ticks them ([`RaidData`] only records).

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

/// `Raid.DEFAULT_PRE_RAID_TICKS`: the pre-raid countdown of a new raid.
pub const DEFAULT_PRE_RAID_TICKS: i32 = 300;
/// `Raid.RAID_TIMEOUT_TICKS`: how long an inactive raid may run.
pub const RAID_TIMEOUT_TICKS: i32 = 48000;
/// `Raid.MAX_NO_ACTION_TIME`.
pub const MAX_NO_ACTION_TIME: i32 = 2400;
/// `Raid.MAX_CELEBRATION_TICKS`.
pub const MAX_CELEBRATION_TICKS: i32 = 600;
/// `Raid.POST_RAID_TICK_LIMIT`.
pub const POST_RAID_TICK_LIMIT: i32 = 40;
/// `Raid.VALID_RAID_RADIUS`: how far from its centre a raid stays valid.
pub const VALID_RAID_RADIUS: i32 = 96;
/// `Raid.VALID_RAID_RADIUS_SQR` (the squared radius the bounds checks use).
pub const VALID_RAID_RADIUS_SQR: i32 = VALID_RAID_RADIUS * VALID_RAID_RADIUS;
/// `Raid.DEFAULT_MAX_RAID_OMEN_LEVEL`: the omen level cap.
pub const DEFAULT_MAX_RAID_OMEN_LEVEL: i32 = 5;
/// `Raid.HERO_OF_THE_VILLAGE_DURATION`: the hero effect's duration in ticks.
pub const HERO_OF_THE_VILLAGE_DURATION: i32 = 48000;
/// `Raid.NUM_SPAWN_ATTEMPTS`: how often a wave tries a spawn position.
pub const NUM_SPAWN_ATTEMPTS: i32 = 5;
/// `Raid.VILLAGE_RADIUS_BUFFER`.
pub const VILLAGE_RADIUS_BUFFER: i32 = 16;
/// `Raid.SECTION_RADIUS_FOR_FINDING_NEW_VILLAGE_CENTER`.
pub const SECTION_RADIUS_FOR_FINDING_NEW_VILLAGE_CENTER: i32 = 2;
/// `Raid.VILLAGE_SEARCH_RADIUS`.
pub const VILLAGE_SEARCH_RADIUS: i32 = 32;
/// `Raid.OUTSIDE_RAID_BOUNDS_TIMEOUT`.
pub const OUTSIDE_RAID_BOUNDS_TIMEOUT: i32 = 30;
/// `Raid.LOW_MOB_THRESHOLD`.
pub const LOW_MOB_THRESHOLD: i32 = 2;
/// `Raid.ALLOW_SPAWNING_WITHIN_VILLAGE_SECONDS_THRESHOLD`.
pub const ALLOW_SPAWNING_WITHIN_VILLAGE_SECONDS_THRESHOLD: i32 = 7;

/// A raid's status (`Raid.RaidStatus`), saved by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RaidStatus {
    /// `ongoing`.
    #[default]
    Ongoing,
    /// `victory`.
    Victory,
    /// `loss`.
    Loss,
    /// `stopped`.
    Stopped,
}

impl RaidStatus {
    /// The saved name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ongoing => "ongoing",
            Self::Victory => "victory",
            Self::Loss => "loss",
            Self::Stopped => "stopped",
        }
    }

    /// The status named `name`, `None` for an unknown name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "ongoing" => Self::Ongoing,
            "victory" => Self::Victory,
            "loss" => Self::Loss,
            "stopped" => Self::Stopped,
            _ => return None,
        })
    }
}

/// One raid as the store keeps it: the record's id and the fields of `Raid.MAP_CODEC`.
#[derive(Debug, Clone, PartialEq)]
pub struct RaidData {
    /// The raid's id in the store (`Raids.RaidWithId.CODEC`'s `id`).
    pub id: i32,
    /// `started`.
    pub started: bool,
    /// `active`.
    pub active: bool,
    /// `ticks_active`.
    pub ticks_active: i64,
    /// `raid_omen_level`.
    pub raid_omen_level: i32,
    /// `groups_spawned`.
    pub groups_spawned: i32,
    /// `cooldown_ticks` (`raidCooldownTicks`).
    pub cooldown_ticks: i32,
    /// `post_raid_ticks`.
    pub post_raid_ticks: i32,
    /// `total_health`.
    pub total_health: f32,
    /// `group_count` (`numGroups`).
    pub group_count: i32,
    /// `status`.
    pub status: RaidStatus,
    /// `center`.
    pub center: BlockPos,
    /// `heroes_of_the_village`, in stored order.
    pub heroes_of_the_village: Vec<u128>,
    /// The keys the record does not own, kept in insertion order for a lossless save.
    extra: Compound,
}

impl RaidData {
    /// A new raid `id` with the source's defaults: not started nor active, no ticks, omen
    /// level 0, no groups, ongoing, centred on the origin, no heroes.
    pub fn new(id: i32) -> Self {
        Self {
            id,
            started: false,
            active: false,
            ticks_active: 0,
            raid_omen_level: 0,
            groups_spawned: 0,
            cooldown_ticks: 0,
            post_raid_ticks: 0,
            total_health: 0.0,
            group_count: 0,
            status: RaidStatus::Ongoing,
            center: BlockPos::new(0, 0, 0),
            heroes_of_the_village: Vec::new(),
            extra: Compound::new(),
        }
    }

    /// The record stored in `nbt` (`Raid.MAP_CODEC` inside `RaidWithId`): a missing or
    /// mistyped key takes its default, and every key not read here is kept in [`Self::extra`].
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut extra = nbt.clone();
        for key in KEYS {
            extra.remove(key);
        }
        Self {
            id: nbt.int("id").unwrap_or(0),
            started: nbt.boolean("started").unwrap_or(false),
            active: nbt.boolean("active").unwrap_or(false),
            ticks_active: nbt.long("ticks_active").unwrap_or(0),
            raid_omen_level: nbt.int("raid_omen_level").unwrap_or(0),
            groups_spawned: nbt.int("groups_spawned").unwrap_or(0),
            cooldown_ticks: nbt.int("cooldown_ticks").unwrap_or(0),
            post_raid_ticks: nbt.int("post_raid_ticks").unwrap_or(0),
            total_health: nbt.float("total_health").unwrap_or(0.0),
            group_count: nbt.int("group_count").unwrap_or(0),
            status: nbt
                .string("status")
                .and_then(RaidStatus::from_name)
                .unwrap_or_default(),
            center: nbt
                .get("center")
                .and_then(block_pos)
                .unwrap_or(BlockPos::new(0, 0, 0)),
            heroes_of_the_village: nbt
                .list("heroes_of_the_village")
                .map_or_default(|list| list.iter().filter_map(uuid).collect()),
            extra,
        }
    }

    /// The stored compound: every field of `Raid.MAP_CODEC` and the id, then the unknown keys.
    pub fn to_nbt(&self) -> Compound {
        let mut out = self.extra.clone();
        out.insert("id", self.id);
        out.insert("started", self.started);
        out.insert("active", self.active);
        out.insert("ticks_active", self.ticks_active);
        out.insert("raid_omen_level", self.raid_omen_level);
        out.insert("groups_spawned", self.groups_spawned);
        out.insert("cooldown_ticks", self.cooldown_ticks);
        out.insert("post_raid_ticks", self.post_raid_ticks);
        out.insert("total_health", self.total_health);
        out.insert("group_count", self.group_count);
        out.insert("status", self.status.name());
        out.insert(
            "center",
            Tag::IntArray(vec![self.center.x, self.center.y, self.center.z]),
        );
        out.insert(
            "heroes_of_the_village",
            Tag::List(
                self.heroes_of_the_village
                    .iter()
                    .copied()
                    .map(uuid_tag)
                    .collect(),
            ),
        );
        out
    }

    /// The stored keys the record does not own.
    pub fn extra(&self) -> &Compound {
        &self.extra
    }

    /// Whether `uuid` is one of the village's heroes.
    pub fn is_hero(&self, uuid: u128) -> bool {
        self.heroes_of_the_village.contains(&uuid)
    }

    /// Records `uuid` as a hero once.
    pub fn add_hero(&mut self, uuid: u128) {
        if !self.is_hero(uuid) {
            self.heroes_of_the_village.push(uuid);
        }
    }
}

impl Default for RaidData {
    fn default() -> Self {
        Self::new(0)
    }
}

/// The keys [`RaidData`] reads and writes (the id and the fields of `Raid.MAP_CODEC`).
const KEYS: [&str; 13] = [
    "id",
    "started",
    "active",
    "ticks_active",
    "raid_omen_level",
    "groups_spawned",
    "cooldown_ticks",
    "post_raid_ticks",
    "total_health",
    "group_count",
    "status",
    "center",
    "heroes_of_the_village",
];

/// A position stored leniently (`BlockPos.CODEC`: an int array, or any numeric collection of
/// three elements).
fn block_pos(tag: &Tag) -> Option<BlockPos> {
    #[allow(clippy::cast_possible_truncation, reason = "Java's `(int) long`")]
    let values: Vec<i32> = match tag {
        Tag::IntArray(values) => values.clone(),
        Tag::List(items) => items.iter().map(Tag::to_int).collect::<Option<_>>()?,
        Tag::LongArray(values) => values.iter().map(|&v| v as i32).collect(),
        Tag::ByteArray(values) => values.iter().map(|&v| i32::from(v)).collect(),
        _ => return None,
    };
    let [x, y, z] = values[..] else {
        return None;
    };
    Some(BlockPos::new(x, y, z))
}

/// A UUID as vanilla's `UUIDUtil.CODEC` writes it: four big-endian 32-bit words as an int
/// array.
fn uuid_tag(uuid: u128) -> Tag {
    #[allow(clippy::cast_possible_truncation, reason = "the four 32-bit words")]
    let word = |shift: u32| ((uuid >> shift) as u32).cast_signed();
    Tag::IntArray(vec![word(96), word(64), word(32), word(0)])
}

/// The inverse of [`uuid_tag`], leniently (an int array or a list of numbers of four).
fn uuid(tag: &Tag) -> Option<u128> {
    let words: Vec<i32> = match tag {
        Tag::IntArray(words) => words.clone(),
        Tag::List(items) => items.iter().map(Tag::to_int).collect::<Option<_>>()?,
        _ => return None,
    };
    let [a, b, c, d] = words[..] else {
        return None;
    };
    let word = |value: i32| u128::from(value.cast_unsigned());
    Some(word(a) << 96 | word(b) << 64 | word(c) << 32 | word(d))
}

#[cfg(test)]
mod tests;
