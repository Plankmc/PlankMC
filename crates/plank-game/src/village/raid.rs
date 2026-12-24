//! One raid's stored record and runtime (M11e SK-W, RS): `Raid.MAP_CODEC`, the tick skeleton
//! and the boss bar.
//!
//! A raid is saved as `{id, started, active, ticks_active, raid_omen_level, groups_spawned,
//! cooldown_ticks, post_raid_ticks, total_health, group_count, status, center,
//! heroes_of_the_village}` inside the `raids` list of `minecraft:raids` ([`super::raid_store`]).
//! [`RaidData`] reads and writes exactly those keys and keeps every other key of the stored
//! compound untouched, so unknown data (Paper's `BukkitValues`, a newer field) survives a load
//! and a save.
//!
//! [`tick_raids`] is the tick skeleton of `Raids.tick` and `Raid.tick`: it owns the branch
//! order, the status transitions, the player tracking and the boss bar state, and routes the
//! parts other packages own through [`RaidWorld`] (the level) and [`RaidHost`] (wave spawning,
//! raider cleanup, hero rewards and boss bar packets). No entity is ever referenced: raiders
//! are UUIDs in [`RaidMembership`], and a reload reconciles them by UUID
//! ([`RaidRuntimes::reconcile_raider`]).
//!
//! The constants are the source's: the pre-raid countdown, the timeout, the celebration and
//! post-raid limits, the active search radius, the omen cap and the hero duration.

use std::collections::BTreeMap;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, TextComponent};

use crate::hooks::{GameHooks, Observed, PlayerRef, RaidStopReason, Scope};
use crate::loot::random::{LegacyRandom, RandomSource};

use super::raid_raider::{RaidMembership, RaiderHooks};
use super::raid_rewards::{HeroAward, RaidRewardHooks};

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
/// `Raid.RAID_REMOVAL_THRESHOLD_SQR`: how far from its centre a raider is dropped.
pub const RAID_REMOVAL_THRESHOLD_SQR: i32 = 12544;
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

/// `Difficulty.PEACEFUL`'s id.
pub const PEACEFUL: i32 = 0;

/// `BlockPos.distSqr` (double, as the source compares it to a squared radius).
pub fn dist_sqr(a: BlockPos, b: BlockPos) -> f64 {
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    let dz = f64::from(a.z) - f64::from(b.z);
    dx * dx + dy * dy + dz * dz
}

/// `Mth.clamp(float, min, max)`: NaN stays NaN (both comparisons are false, unlike
/// [`f32::clamp`]'s assertion).
#[allow(
    clippy::manual_clamp,
    reason = "Mth.clamp has no min <= max assertion; f32::clamp panics on it"
)]
fn mth_clamp(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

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

    /// A new raid `id` at `center` for `difficulty` (`Raid(BlockPos, Difficulty)`): active,
    /// pre-raid cooldown [`DEFAULT_PRE_RAID_TICKS`], the difficulty's group count, ongoing.
    pub fn create(id: i32, center: BlockPos, difficulty: i32) -> Self {
        let mut raid = Self::new(id);
        raid.active = true;
        raid.cooldown_ticks = DEFAULT_PRE_RAID_TICKS;
        raid.group_count = num_groups(difficulty);
        raid.center = center;
        raid
    }

    /// The record stored in `nbt` (`Raid.MAP_CODEC` inside `RaidWithId`): a missing or
    /// mistyped key takes its default, and every key not read here is kept in [`Self::extra`].
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut extra = nbt.clone();
        for key in KEYS {
            extra.remove(key);
        }
        let mut heroes: Vec<u128> = nbt
            .list("heroes_of_the_village")
            .map_or_default(|list| list.iter().filter_map(uuid).collect());
        // A UUID set: a duplicate in a hand-edited file collapses on load.
        let mut seen = std::collections::BTreeSet::new();
        heroes.retain(|uuid| seen.insert(*uuid));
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
            heroes_of_the_village: heroes,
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

    /// `isOver`: `victory` or `loss`.
    pub const fn is_over(&self) -> bool {
        self.is_victory() || self.is_loss()
    }

    /// `isStopped`.
    pub const fn is_stopped(&self) -> bool {
        matches!(self.status, RaidStatus::Stopped)
    }

    /// `isVictory`.
    pub const fn is_victory(&self) -> bool {
        matches!(self.status, RaidStatus::Victory)
    }

    /// `isLoss`.
    pub const fn is_loss(&self) -> bool {
        matches!(self.status, RaidStatus::Loss)
    }

    /// `hasFirstWaveSpawned`.
    pub const fn has_first_wave_spawned(&self) -> bool {
        self.groups_spawned > 0
    }

    /// `isFinalWave`.
    pub const fn is_final_wave(&self) -> bool {
        self.groups_spawned == self.group_count
    }

    /// `hasBonusWave`: the omen level adds one.
    pub const fn has_bonus_wave(&self) -> bool {
        self.raid_omen_level > 1
    }

    /// `hasSpawnedBonusWave`.
    pub const fn has_spawned_bonus_wave(&self) -> bool {
        self.groups_spawned > self.group_count
    }

    /// `hasMoreWaves`.
    pub const fn has_more_waves(&self) -> bool {
        if self.has_bonus_wave() {
            !self.has_spawned_bonus_wave()
        } else {
            !self.is_final_wave()
        }
    }

    /// `shouldSpawnBonusGroup` for a raid with `raiders_alive` raiders.
    pub const fn should_spawn_bonus_group(&self, raiders_alive: i32) -> bool {
        self.is_final_wave() && raiders_alive == 0 && self.has_bonus_wave()
    }

    /// `isBetweenWaves` for a raid with `raiders_alive` raiders.
    pub const fn is_between_waves(&self, raiders_alive: i32) -> bool {
        self.has_first_wave_spawned() && raiders_alive == 0 && self.cooldown_ticks > 0
    }
}

impl Default for RaidData {
    fn default() -> Self {
        Self::new(0)
    }
}

/// `Raid.getNumGroups`: the group count of `difficulty` (0 peaceful, 1 easy, 2 normal, 3
/// hard).
pub const fn num_groups(difficulty: i32) -> i32 {
    match difficulty {
        0 => 0,
        1 => 3,
        2 => 5,
        _ => 7,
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

/// `Mth.createInsecureUUID`: two `nextLong` draws, the first with version bits 4, the second
/// with the variant bits of a random UUID.
pub fn insecure_uuid(random: &mut dyn RandomSource) -> u128 {
    let most = random.next_long() & -0xF001_i64 | 0x4000_i64;
    let least = random.next_long() & 0x3FFF_FFFF_FFFF_FFFF_i64 | i64::MIN;
    (u128::from(most.cast_unsigned()) << 64) | u128::from(least.cast_unsigned())
}

// ---------------------------------------------------------------------------------------------
// The boss bar
// ---------------------------------------------------------------------------------------------

/// The translation key of a raid boss bar's plain name (`event.minecraft.raid`).
pub const RAID_BAR_NAME: &str = "event.minecraft.raid";
/// The victory name (`event.minecraft.raid.victory.full`).
pub const RAID_BAR_VICTORY_NAME: &str = "event.minecraft.raid.victory.full";
/// The defeat name (`event.minecraft.raid.defeat.full`).
pub const RAID_BAR_DEFEAT_NAME: &str = "event.minecraft.raid.defeat.full";
/// The remaining-raiders suffix (`event.minecraft.raid.raiders_remaining`).
pub const RAIDERS_REMAINING_NAME: &str = "event.minecraft.raid.raiders_remaining";
/// The raid bar's colour (`BossEvent.BossBarColor.RED`).
pub const RAID_BAR_COLOR: &str = "red";
/// The raid bar's overlay (`BossEvent.BossBarOverlay.NOTCHED_10`).
pub const RAID_BAR_OVERLAY: &str = "notched_10";

/// What a raid boss bar says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BossBarName {
    /// The plain `event.minecraft.raid`.
    Raid,
    /// The plain name with ` - ` and `event.minecraft.raid.raiders_remaining` (count).
    RaidersRemaining(i32),
    /// `event.minecraft.raid.victory.full`.
    Victory,
    /// `event.minecraft.raid.defeat.full`.
    Defeat,
}

impl BossBarName {
    /// The component the client shows.
    pub fn text(self) -> TextComponent {
        match self {
            Self::Raid => TextComponent::translatable(RAID_BAR_NAME, Vec::new()),
            Self::Victory => TextComponent::translatable(RAID_BAR_VICTORY_NAME, Vec::new()),
            Self::Defeat => TextComponent::translatable(RAID_BAR_DEFEAT_NAME, Vec::new()),
            Self::RaidersRemaining(count) => TextComponent::translatable(RAID_BAR_NAME, Vec::new())
                .append(TextComponent::text(" - "))
                .append(TextComponent::translatable_with(
                    RAIDERS_REMAINING_NAME,
                    vec![count.into()],
                )),
        }
    }
}

/// One boss bar packet the raid produces, as `ClientboundBossEventPacket` builds it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BossBarPacket {
    /// The ADD packet sent to one player (the bar's current name, progress and visibility).
    Add {
        /// The player's UUID.
        player: u128,
        /// The bar's UUID.
        id: u128,
        /// The bar's name.
        name: BossBarName,
        /// The bar's progress.
        progress: f32,
    },
    /// The REMOVE packet sent to one player.
    Remove {
        /// The player's UUID.
        player: u128,
        /// The bar's UUID.
        id: u128,
    },
    /// The `UPDATE_NAME` packet, broadcast to every tracked player.
    Name(BossBarName),
    /// The `UPDATE_PROGRESS` packet, broadcast to every tracked player.
    Progress(f32),
}

/// One raid's boss bar (`ServerBossEvent`): id, name, progress, visibility and the tracked
/// players.
///
/// Every mutator appends the packets the source sends to `out`, in source order: an update
/// only when the value differs and only while visible, an ADD/REMOVE per player when the
/// visibility flips, and ADD/REMOVE on join/leave only while visible. The tracked players are
/// UUIDs (a set; the order here is the join order).
#[derive(Debug, Clone, PartialEq)]
pub struct RaidBossBar {
    id: u128,
    name: BossBarName,
    progress: f32,
    visible: bool,
    players: Vec<u128>,
}

impl RaidBossBar {
    /// A bar `id` as `BossEvent`'s constructor leaves it: plain name, progress 1, visible, no
    /// players. `Raid`'s constructor then sets the progress to 0.
    pub fn new(id: u128) -> Self {
        Self {
            id,
            name: BossBarName::Raid,
            progress: 1.0,
            visible: true,
            players: Vec::new(),
        }
    }

    /// The bar's UUID.
    pub const fn id(&self) -> u128 {
        self.id
    }

    /// The current name.
    pub const fn name(&self) -> BossBarName {
        self.name
    }

    /// The current progress.
    pub const fn progress(&self) -> f32 {
        self.progress
    }

    /// Whether updates are sent (the bar's visibility, not whether players track it).
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// The tracked players' UUIDs, in join order.
    pub fn players(&self) -> &[u128] {
        &self.players
    }

    /// Whether `player` is tracked.
    pub fn has_player(&self, player: u128) -> bool {
        self.players.contains(&player)
    }

    /// Stops tracking a player that left the server, with no packet: the source's bar keeps
    /// the departed player object, and the one that joins again is new to it.
    pub fn forget_player(&mut self, player: u128) {
        self.players.retain(|tracked| *tracked != player);
    }

    /// `setName`: an `UPDATE_NAME` packet when the name differs and the bar is visible.
    pub fn set_name(&mut self, name: BossBarName, out: &mut Vec<BossBarPacket>) {
        if name != self.name {
            self.name = name;
            if self.visible {
                out.push(BossBarPacket::Name(name));
            }
        }
    }

    /// `setProgress`: an `UPDATE_PROGRESS` packet when the value differs (`!=`, so NaN always
    /// differs) and the bar is visible.
    #[allow(
        clippy::float_cmp,
        reason = "ServerBossEvent.setProgress compares with `!=` (NaN always differs)"
    )]
    pub fn set_progress(&mut self, progress: f32, out: &mut Vec<BossBarPacket>) {
        if progress != self.progress {
            self.progress = progress;
            if self.visible {
                out.push(BossBarPacket::Progress(progress));
            }
        }
    }

    /// `setVisible`: flipping to visible sends ADD to every tracked player, flipping to hidden
    /// sends REMOVE to each.
    pub fn set_visible(&mut self, visible: bool, out: &mut Vec<BossBarPacket>) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        for &player in &self.players {
            out.push(self.player_packet(player, visible));
        }
    }

    /// `addPlayer`: tracks the player and, while visible, sends it ADD.
    pub fn add_player(&mut self, player: u128, out: &mut Vec<BossBarPacket>) {
        if self.players.contains(&player) {
            return;
        }
        self.players.push(player);
        if self.visible {
            out.push(self.player_packet(player, true));
        }
    }

    /// `removePlayer`: stops tracking the player and, while visible, sends it REMOVE.
    pub fn remove_player(&mut self, player: u128, out: &mut Vec<BossBarPacket>) {
        let Some(index) = self.players.iter().position(|tracked| *tracked == player) else {
            return;
        };
        self.players.remove(index);
        if self.visible {
            out.push(self.player_packet(player, false));
        }
    }

    /// `removeAllPlayers`: removes every tracked player, in the tracked order.
    pub fn remove_all_players(&mut self, out: &mut Vec<BossBarPacket>) {
        let players = std::mem::take(&mut self.players);
        if self.visible {
            for player in players {
                out.push(BossBarPacket::Remove {
                    player,
                    id: self.id,
                });
            }
        }
    }

    /// The ADD (`added`) or REMOVE packet of one player.
    fn player_packet(&self, player: u128, added: bool) -> BossBarPacket {
        if added {
            BossBarPacket::Add {
                player,
                id: self.id,
                name: self.name,
                progress: self.progress,
            }
        } else {
            BossBarPacket::Remove {
                player,
                id: self.id,
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Runtime state and reconcile on load (E8)
// ---------------------------------------------------------------------------------------------

/// What a raid keeps beside its saved record: the raider membership (by UUID), the boss bar,
/// the celebration countdown, the cached wave spawn position and the raid's private random
/// stream.
///
/// None of it is saved: a reload rebuilds it from the store and the raiders' own records, as
/// the source does. The private random matches `Raid.random`: the boss bar UUID is drawn from
/// it at construction (two `nextLong`s), so RA's later draws start at the same stream
/// position.
#[derive(Debug, Clone)]
pub struct RaidRuntime {
    membership: RaidMembership,
    boss_bar: RaidBossBar,
    celebration_ticks: i32,
    wave_spawn_pos: Option<BlockPos>,
    random: LegacyRandom,
}

impl RaidRuntime {
    /// The runtime of a raid whose private random is seeded with `seed`: the boss bar UUID is
    /// the source's two draws.
    pub fn new(seed: i64) -> Self {
        let mut random = LegacyRandom::new(seed);
        let boss_bar = RaidBossBar::new(insecure_uuid(&mut random));
        Self {
            membership: RaidMembership::new(),
            boss_bar,
            celebration_ticks: 0,
            wave_spawn_pos: None,
            random,
        }
    }

    /// The raider membership.
    pub const fn membership(&self) -> &RaidMembership {
        &self.membership
    }

    /// The raider membership, for change.
    pub fn membership_mut(&mut self) -> &mut RaidMembership {
        &mut self.membership
    }

    /// The boss bar.
    pub const fn boss_bar(&self) -> &RaidBossBar {
        &self.boss_bar
    }

    /// The celebration countdown (`Raid.celebrationTicks`, not saved).
    pub const fn celebration_ticks(&self) -> i32 {
        self.celebration_ticks
    }

    /// The cached wave spawn position (`Raid.waveSpawnPos`, not saved).
    pub const fn wave_spawn_pos(&self) -> Option<BlockPos> {
        self.wave_spawn_pos
    }

    /// `Raid.updateBossbar`: the bar's progress is the living raiders' share of the total
    /// health (NaN stays NaN, as `Mth.clamp` leaves it); returns the packets it sends.
    pub(crate) fn update_bar(&mut self, health: f32, total_health: f32) -> Vec<BossBarPacket> {
        let mut packets = Vec::new();
        self.boss_bar
            .set_progress(mth_clamp(health / total_health, 0.0, 1.0), &mut packets);
        packets
    }

    /// The raid's private random stream (`Raid.random`): the boss bar's draws and RA's spawn
    /// draws share it.
    pub fn random_mut(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
}

/// The runtimes of a level's raids, by raid id.
///
/// Created from a loaded [`super::raid_store::RaidsStore`] ([`Self::load`]), kept in step with
/// it (a removed raid's runtime is dropped), and repopulated by the raiders that load
/// ([`Self::reconcile_raider`]). Not an object graph: only ids and UUIDs, never entities.
#[derive(Debug, Clone, Default)]
pub struct RaidRuntimes {
    raids: BTreeMap<i32, RaidRuntime>,
}

impl RaidRuntimes {
    /// No raids.
    pub fn new() -> Self {
        Self::default()
    }

    /// One runtime per stored raid, in stored order, seeded by `seed(id)`.
    pub fn load(store: &super::raid_store::RaidsStore, mut seed: impl FnMut(i32) -> i64) -> Self {
        let raids = store
            .raids()
            .iter()
            .map(|raid| (raid.id, RaidRuntime::new(seed(raid.id))))
            .collect();
        Self { raids }
    }

    /// The runtime of raid `id`.
    pub fn get(&self, id: i32) -> Option<&RaidRuntime> {
        self.raids.get(&id)
    }

    /// The runtime of raid `id`, for change.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut RaidRuntime> {
        self.raids.get_mut(&id)
    }

    /// The runtime of raid `id`, created with `seed` when absent.
    pub fn entry(&mut self, id: i32, seed: impl FnOnce() -> i64) -> &mut RaidRuntime {
        self.raids
            .entry(id)
            .or_insert_with(|| RaidRuntime::new(seed()))
    }

    /// Inserts `runtime` for raid `id`, returning the previous one.
    pub fn insert(&mut self, id: i32, runtime: RaidRuntime) -> Option<RaidRuntime> {
        self.raids.insert(id, runtime)
    }

    /// [`RaidBossBar::forget_player`] on every raid's bar.
    pub fn forget_player(&mut self, player: u128) {
        for runtime in self.raids.values_mut() {
            runtime.boss_bar.forget_player(player);
        }
    }

    /// Removes the runtime of raid `id`.
    pub fn remove(&mut self, id: i32) -> Option<RaidRuntime> {
        self.raids.remove(&id)
    }

    /// The number of runtimes.
    pub fn len(&self) -> usize {
        self.raids.len()
    }

    /// Whether there is no runtime.
    pub fn is_empty(&self) -> bool {
        self.raids.is_empty()
    }

    /// The raid ids, ascending.
    pub fn ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.raids.keys().copied()
    }

    /// The raid `(id, wave)` that has raider `uuid` as a member, `None` when none does.
    ///
    /// The source keeps the association on the raider (`getCurrentRaid`); Plank keeps it in the
    /// runtime's membership, so a goal finds it here. The scan is over the level's raids (a
    /// handful), never over the world's entities.
    pub fn raider_raid(&self, uuid: u128) -> Option<(i32, i32)> {
        self.raids.iter().find_map(|(id, runtime)| {
            runtime
                .membership()
                .contains(uuid)
                .then(|| (*id, runtime.membership().wave_of(uuid).unwrap_or(0)))
        })
    }

    /// Drops the runtimes of raids no longer in `store` (a reload replaced the saved data).
    pub fn retain_raids(&mut self, store: &super::raid_store::RaidsStore) {
        self.raids.retain(|id, _| store.get(*id).is_some());
    }

    /// Reconciles one raider that loaded (`Raider.readAdditionalSaveData`): when its stored
    /// `RaidId` names a raid of `store` and that raid has a runtime, joins the raider's UUID
    /// to it in its saved wave (a duplicate UUID collapses) and makes it that wave's leader
    /// when it is a patrol leader.
    ///
    /// Returns the raid it joined.
    pub fn reconcile_raider(
        &mut self,
        store: &super::raid_store::RaidsStore,
        raider: &LoadedRaider,
    ) -> Option<i32> {
        let id = raider.raid_id?;
        store.get(id)?;
        let runtime = self.raids.get_mut(&id)?;
        runtime.membership.join_loaded(raider);
        Some(id)
    }
}

/// A raider as its entity record stores it when it loads (`Raider.readAdditionalSaveData`):
/// the UUID that identifies it in a raid, the entity id, and the saved raid association.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadedRaider {
    /// The raider's UUID (`RaidMembership`'s identity).
    pub uuid: u128,
    /// The raider's entity id.
    pub entity: i32,
    /// The stored `RaidId`, absent when the raider had no raid.
    pub raid_id: Option<i32>,
    /// The stored `Wave` (default 0).
    pub wave: i32,
    /// Whether the raider is a patrol leader (it becomes its wave's leader).
    pub patrol_leader: bool,
}

// ---------------------------------------------------------------------------------------------
// The tick skeleton
// ---------------------------------------------------------------------------------------------

/// A player as the raid's player tracking sees them (`ServerPlayer` in `updatePlayers`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaidPlayer {
    /// The player's entity id and UUID.
    pub player: PlayerRef,
    /// The player's block position.
    pub pos: BlockPos,
    /// Whether the player is alive.
    pub alive: bool,
}

/// What the raid tick asks of its level (`ServerLevel`): the queries of `Raid.tick`.
///
/// The defaults are the neutral level (loaded, normal difficulty, no village, no players, no
/// raids); the application's level implements them over the real world and the POI manager.
pub trait RaidWorld {
    /// The level's key for event scopes, e.g. `minecraft:overworld`.
    fn level_key(&self) -> &'static str {
        "minecraft:overworld"
    }

    /// `Level.hasChunkAt`: whether the chunk of `pos` is loaded.
    fn has_chunk_at(&self, _pos: BlockPos) -> bool {
        true
    }

    /// The difficulty id (0 peaceful, 1 easy, 2 normal, 3 hard).
    fn difficulty(&self) -> i32 {
        2
    }

    /// `ServerLevel.isVillage`: whether `pos` is within one section of a village.
    fn is_village(&self, _pos: BlockPos) -> bool {
        false
    }

    /// `ServerLevel.isPositionEntityTicking`: whether entities tick at `pos`.
    fn is_position_entity_ticking(&self, _pos: BlockPos) -> bool {
        true
    }

    /// `Level.getHeight(WORLD_SURFACE, x, z)`.
    fn surface_height(&self, _x: i32, _z: i32) -> i32 {
        0
    }

    /// The level's players, in level order.
    fn players(&self) -> Vec<RaidPlayer> {
        Vec::new()
    }

    /// `ServerLevel.getRaidAt(pos)`: the id of the nearest active raid within the squared
    /// distance, `None` when there is none ([`super::raid_store::RaidsStore::get_nearby_raid`]).
    fn nearest_active_raid(&self, _pos: BlockPos, _max_dist_sqr: i32) -> Option<i32> {
        None
    }

    /// `level.getEntity(uuid)` when it is a living, non-spectator player hero.
    fn living_hero(&self, _uuid: u128) -> Option<PlayerRef> {
        None
    }
}

/// One spawn-position search (`Raid.findRandomSpawnPos(level, maxTries)`), RA's.
pub struct SpawnSearch<'a> {
    /// The raid's id.
    pub raid: i32,
    /// The raid centre.
    pub center: BlockPos,
    /// The pre-raid cooldown (it shrinks the search radius).
    pub cooldown: i32,
    /// How many positions to try.
    pub max_tries: i32,
    /// The raid's private random (RA's draws).
    pub random: &'a mut dyn RandomSource,
}

/// One raider a spawned group created, as membership and the wave event see it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnedRaider {
    /// Its UUID (the membership identity).
    pub uuid: u128,
    /// Its entity id.
    pub entity: i32,
    /// Its health (added to the raid's total).
    pub health: f32,
    /// Whether it is the wave's leader (the ominous banner carrier).
    pub leader: bool,
}

/// The raiders of one spawned group.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnedGroup {
    /// In spawn order.
    pub raiders: Vec<SpawnedRaider>,
}

/// One raider the cleanup (`updateRaiders`) drops: its membership identity, its entity and its
/// health at removal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaiderLoss {
    /// Its UUID.
    pub uuid: u128,
    /// Its entity id.
    pub entity: i32,
    /// Its health (subtracted from the raid's total).
    pub health: f32,
    /// `isPatrolLeader`: its wave loses its leader with it.
    pub patrol_leader: bool,
}

/// What the raid tick asks of the packages that own the rest (`Raid`'s call sites outside RS):
/// the wave spawner (RA), the raider cleanup and rewards (RV) and the boss bar's packets (the
/// application).
///
/// Every method has a neutral default, so a test or a level without raids changes nothing.
/// The skeleton keeps the source's branch order around these calls; implementations must not
/// draw from a random of their own (the raid's private stream is passed in).
pub trait RaidHost: RaiderHooks + RaidRewardHooks {
    /// A boss bar packet of `raid`.
    fn boss_bar(&mut self, _raid: i32, _packet: BossBarPacket) {}

    /// Finds a spawn position for the next wave, drawing from `search.random`.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "a one-shot request holding the raid's random"
    )]
    fn find_spawn_pos(
        &mut self,
        _world: &dyn RaidWorld,
        _search: SpawnSearch<'_>,
    ) -> Option<BlockPos> {
        None
    }

    /// Spawns wave `wave` of `raid` at `pos` (`Raid.spawnGroup`'s raider creation, riders,
    /// captain and buffs), drawing from `random`. `group_count` is the raid's saved
    /// `numGroups`: the bonus wave reads its table column.
    #[allow(
        clippy::needless_pass_by_value,
        clippy::too_many_arguments,
        reason = "the raid's random is handed over for the whole spawn, with its saved group count"
    )]
    fn spawn_group(
        &mut self,
        _world: &dyn RaidWorld,
        _raid: i32,
        _group_count: i32,
        _wave: i32,
        _pos: BlockPos,
        _bonus: bool,
        _random: &mut dyn RandomSource,
    ) -> SpawnedGroup {
        SpawnedGroup::default()
    }

    /// Plays the raid horn at `pos` (`Raid.playSound`), drawing the sound seed from the raid's
    /// private random.
    fn play_sound(&mut self, _raid: i32, _pos: BlockPos, _random: &mut dyn RandomSource) {}

    /// The raiders that must leave (`Raid.updateRaiders`): dead, removed, in another level, too
    /// far from the raid's current `center`, or outside a raid for too long.
    fn update_raiders(
        &mut self,
        _raid: i32,
        _center: BlockPos,
        _membership: &RaidMembership,
    ) -> Vec<RaiderLoss> {
        Vec::new()
    }

    /// The summed health of the raid's living raiders (`Raid.getHealthOfLivingRaiders`).
    fn living_health(&mut self, _raid: i32, _membership: &RaidMembership) -> f32 {
        0.0
    }
}

/// The neutral host: nothing spawns, no raider leaves, no reward is given, no packet is sent.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRaidHost;

impl RaiderHooks for NoRaidHost {}

impl RaidRewardHooks for NoRaidHost {}

impl RaidHost for NoRaidHost {}

/// One tick of a level's raids: the level, the host and the hooks the tick reports to.
pub struct RaidTick<'a> {
    /// The level's queries.
    pub world: &'a mut dyn RaidWorld,
    /// The wave, raider, reward and boss bar seams.
    pub host: &'a mut dyn RaidHost,
    /// The plugin hooks (raid stop and finish post-events).
    pub hooks: &'a dyn GameHooks,
    /// The `raids` game rule: off stops every raid.
    pub raids_enabled: bool,
    /// Whether the saved data changed this tick; the caller writes it when set.
    pub dirty: bool,
}

/// One tick of the `minecraft:raids` saved data (`Raids.tick` followed by each `Raid.tick`).
///
/// Increments the store's tick, stops every raid when the game rule is off, ticks the rest,
/// removes the stopped ones, and returns whether the saved data must be written (a removed
/// raid, an active raid's tick, or every 200th tick).
pub fn tick_raids(
    store: &mut super::raid_store::RaidsStore,
    runtimes: &mut RaidRuntimes,
    tick: &mut RaidTick<'_>,
) -> bool {
    store.advance_tick();
    let ids: Vec<i32> = store.raids().iter().map(|raid| raid.id).collect();
    for id in ids {
        let (Some(data), Some(runtime)) = (store.get_mut(id), runtimes.get_mut(id)) else {
            continue;
        };
        let stopped = {
            let mut raid = Raid { data, runtime };
            if tick.raids_enabled {
                raid.tick(tick);
            } else {
                // `Raids.tick`'s game-rule branch: no Paper stop event here.
                raid.stop(tick, None);
            }
            raid.data.status == RaidStatus::Stopped
        };
        if stopped {
            let _ = store.remove(id);
            let _ = runtimes.remove(id);
            tick.dirty = true;
        }
    }
    if store.tick_count() % 200 == 0 {
        tick.dirty = true;
    }
    tick.dirty
}

/// A raid borrowing its saved record and its runtime state for one tick.
struct Raid<'a> {
    data: &'a mut RaidData,
    runtime: &'a mut RaidRuntime,
}

impl Raid<'_> {
    /// The number of raiders alive (`getTotalRaidersAlive`; the per-wave sets are flat here).
    fn raiders_alive(&self) -> i32 {
        i32::try_from(self.runtime.membership.len()).unwrap_or(i32::MAX)
    }

    /// `shouldSpawnGroup`.
    fn should_spawn_group(&self) -> bool {
        let raiders_alive = self.raiders_alive();
        self.data.cooldown_ticks == 0
            && (self.data.groups_spawned < self.data.group_count
                || self.data.should_spawn_bonus_group(raiders_alive))
            && raiders_alive == 0
    }

    /// Sends the bar packets of `raid`.
    fn send(&mut self, tick: &mut RaidTick<'_>, packets: Vec<BossBarPacket>) {
        for packet in packets {
            tick.host.boss_bar(self.data.id, packet);
        }
    }

    /// `raidEvent.setName`.
    fn set_name(&mut self, tick: &mut RaidTick<'_>, name: BossBarName) {
        let mut packets = Vec::new();
        self.runtime.boss_bar.set_name(name, &mut packets);
        self.send(tick, packets);
    }

    /// `raidEvent.setProgress`.
    fn set_progress(&mut self, tick: &mut RaidTick<'_>, progress: f32) {
        let mut packets = Vec::new();
        self.runtime.boss_bar.set_progress(progress, &mut packets);
        self.send(tick, packets);
    }

    /// `raidEvent.setVisible`.
    fn set_visible(&mut self, tick: &mut RaidTick<'_>, visible: bool) {
        let mut packets = Vec::new();
        self.runtime.boss_bar.set_visible(visible, &mut packets);
        self.send(tick, packets);
    }

    /// `updateBossbar`: progress from the living raiders' share of the total.
    fn update_bossbar(&mut self, tick: &mut RaidTick<'_>) {
        let health = tick
            .host
            .living_health(self.data.id, self.runtime.membership());
        let packets = self.runtime.update_bar(health, self.data.total_health);
        self.send(tick, packets);
    }

    /// `updatePlayers`: tracks every alive player whose nearest active raid is this one and
    /// sends the bar's ADD/REMOVE packets.
    fn update_players(&mut self, tick: &mut RaidTick<'_>) {
        let id = self.data.id;
        let members: Vec<u128> = tick
            .world
            .players()
            .iter()
            .filter(|player| {
                player.alive
                    && tick
                        .world
                        .nearest_active_raid(player.pos, VALID_RAID_RADIUS_SQR)
                        == Some(id)
            })
            .map(|player| player.player.uuid)
            .collect();
        // Who has to leave does not depend on the additions: only non-members are listed.
        let departed: Vec<u128> = self
            .runtime
            .boss_bar
            .players()
            .iter()
            .copied()
            .filter(|viewer| !members.contains(viewer))
            .collect();
        // Every add packet goes out before the first remove packet.
        let mut packets = Vec::new();
        for &newcomer in &members {
            self.runtime.boss_bar.add_player(newcomer, &mut packets);
        }
        for viewer in departed {
            self.runtime.boss_bar.remove_player(viewer, &mut packets);
        }
        self.send(tick, packets);
    }

    /// `updateRaiders`: the host names the raiders to drop, the raid removes them from its
    /// membership and total health and updates the bar.
    fn update_raiders(&mut self, tick: &mut RaidTick<'_>) {
        let losses =
            tick.host
                .update_raiders(self.data.id, self.data.center, self.runtime.membership());
        for loss in losses {
            let wave = self.runtime.membership.wave_of(loss.uuid);
            if self.runtime.membership.leave(loss.uuid) {
                if let Some(wave) = wave.filter(|_| loss.patrol_leader) {
                    let _ = self.runtime.membership.remove_leader(wave);
                }
                self.data.total_health -= loss.health;
                tick.host.left(self.data.id, loss.entity);
                self.update_bossbar(tick);
                tick.dirty = true;
            }
        }
    }

    /// `spawnGroup`'s bookkeeping: the host creates the raiders, the raid joins them by UUID,
    /// sums their health, resets the wave position and updates the bar, then the wave event.
    fn spawn_group(&mut self, tick: &mut RaidTick<'_>, pos: BlockPos) {
        let wave = self.data.groups_spawned + 1;
        self.data.total_health = 0.0;
        let bonus = self.data.should_spawn_bonus_group(self.raiders_alive());
        let spawned = tick.host.spawn_group(
            tick.world,
            self.data.id,
            self.data.group_count,
            wave,
            pos,
            bonus,
            &mut self.runtime.random,
        );
        let mut leader = None;
        let mut raider_ids = Vec::new();
        for raider in &spawned.raiders {
            self.runtime
                .membership
                .join_in_wave(raider.uuid, wave, raider.leader);
            self.data.total_health += raider.health;
            tick.host.joined(self.data.id, raider.entity);
            if raider.leader {
                leader = Some(raider.entity);
            }
            raider_ids.push(raider.entity);
        }
        self.runtime.wave_spawn_pos = None;
        self.data.groups_spawned += 1;
        self.update_bossbar(tick);
        tick.dirty = true;
        let raid = self.data.id;
        let scope = scope(tick.world);
        tick.hooks.tell(scope, || Observed::RaidWaveSpawned {
            raid,
            wave,
            leader,
            raiders: raider_ids,
        });
    }

    /// `stop`: the Paper stop event (when `reason` is some), then active off, the bar's players
    /// removed and the status stopped.
    fn stop(&mut self, tick: &mut RaidTick<'_>, reason: Option<RaidStopReason>) {
        if let Some(reason) = reason {
            let raid = self.data.id;
            let scope = scope(tick.world);
            tick.hooks
                .tell(scope, || Observed::RaidStopped { raid, reason });
        }
        self.data.active = false;
        let mut packets = Vec::new();
        self.runtime.boss_bar.remove_all_players(&mut packets);
        self.send(tick, packets);
        self.data.status = RaidStatus::Stopped;
    }

    /// The Paper finish event (observed).
    fn finish(&mut self, tick: &mut RaidTick<'_>, winners: &[PlayerRef]) {
        let raid = self.data.id;
        let winners = winners.to_vec();
        let scope = scope(tick.world);
        tick.hooks
            .tell(scope, || Observed::RaidFinished { raid, winners });
    }

    /// The victory's hero rewards (`Raid.tick`'s hero loop), then the finish event.
    fn reward_heroes(&mut self, tick: &mut RaidTick<'_>) {
        let omen_level = self.data.raid_omen_level;
        let mut winners = Vec::new();
        for hero in &self.data.heroes_of_the_village {
            let Some(player) = tick.world.living_hero(*hero) else {
                continue;
            };
            if tick.host.can_reward(self.data.id, player) {
                tick.host
                    .rewarded(self.data.id, HeroAward { player, omen_level });
                winners.push(player);
            }
        }
        self.finish(tick, &winners);
    }

    /// One `Raid.tick`.
    fn tick(&mut self, tick: &mut RaidTick<'_>) {
        if self.data.is_stopped() {
            return;
        }
        if self.data.status == RaidStatus::Ongoing {
            self.tick_ongoing(tick);
        } else if self.data.is_over() {
            self.tick_over(tick);
        }
    }

    /// The ongoing branch of `Raid.tick`, in source order.
    fn tick_ongoing(&mut self, tick: &mut RaidTick<'_>) {
        let old_active = self.data.active;
        self.data.active = tick.world.has_chunk_at(self.data.center);
        if tick.world.difficulty() == PEACEFUL {
            self.stop(tick, Some(RaidStopReason::Peace));
            return;
        }
        if old_active != self.data.active {
            self.set_visible(tick, self.data.active);
        }
        if !self.data.active {
            return;
        }
        if !tick.world.is_village(self.data.center)
            && let Some(center) = nearest_village_center(tick.world, self.data.center)
        {
            self.data.center = center;
        }
        if !tick.world.is_village(self.data.center) {
            if self.data.groups_spawned > 0 {
                self.data.status = RaidStatus::Loss;
                self.finish(tick, &[]);
            } else {
                self.stop(tick, Some(RaidStopReason::NotInVillage));
            }
        }
        self.data.ticks_active += 1;
        if self.data.ticks_active >= i64::from(RAID_TIMEOUT_TICKS) {
            self.stop(tick, Some(RaidStopReason::Timeout));
            return;
        }
        let raiders_alive = self.raiders_alive();
        if raiders_alive == 0 && self.data.has_more_waves() {
            if self.data.cooldown_ticks <= 0 {
                if self.data.cooldown_ticks == 0 && self.data.groups_spawned > 0 {
                    self.data.cooldown_ticks = DEFAULT_PRE_RAID_TICKS;
                    self.set_name(tick, BossBarName::Raid);
                    return;
                }
            } else {
                self.tick_cooldown(tick);
            }
        }
        if self.data.ticks_active % 20 == 0 {
            self.update_players(tick);
            self.update_raiders(tick);
            if raiders_alive > 0 && raiders_alive <= LOW_MOB_THRESHOLD {
                self.set_name(tick, BossBarName::RaidersRemaining(raiders_alive));
            } else {
                self.set_name(tick, BossBarName::Raid);
            }
        }
        self.tick_spawn(tick);
        if self.data.started && !self.data.has_more_waves() && raiders_alive == 0 {
            if self.data.post_raid_ticks < POST_RAID_TICK_LIMIT {
                self.data.post_raid_ticks += 1;
            } else {
                self.data.status = RaidStatus::Victory;
                self.reward_heroes(tick);
            }
        }
        tick.dirty = true;
    }

    /// The between-waves cooldown of `Raid.tick`: cache the wave spawn position, track players
    /// and animate the bar.
    fn tick_cooldown(&mut self, tick: &mut RaidTick<'_>) {
        let mut should_try =
            self.runtime.wave_spawn_pos.is_none() && self.data.cooldown_ticks % 5 == 0;
        if let Some(pos) = self.runtime.wave_spawn_pos
            && !tick.world.is_position_entity_ticking(pos)
        {
            should_try = true;
        }
        if should_try {
            self.runtime.wave_spawn_pos = tick.host.find_spawn_pos(
                tick.world,
                SpawnSearch {
                    raid: self.data.id,
                    center: self.data.center,
                    cooldown: self.data.cooldown_ticks,
                    max_tries: 8,
                    random: &mut self.runtime.random,
                },
            );
        }
        if self.data.cooldown_ticks == DEFAULT_PRE_RAID_TICKS || self.data.cooldown_ticks % 20 == 0
        {
            self.update_players(tick);
        }
        self.data.cooldown_ticks -= 1;
        #[allow(clippy::cast_precision_loss, reason = "the source's int-to-float")]
        let progress = mth_clamp(
            (DEFAULT_PRE_RAID_TICKS - self.data.cooldown_ticks) as f32
                / DEFAULT_PRE_RAID_TICKS as f32,
            0.0,
            1.0,
        );
        self.set_progress(tick, progress);
    }

    /// The group spawn loop of `Raid.tick`: at most six failed position searches stop the
    /// raid (`UNSPAWNABLE`), a spawn plays the horn once.
    fn tick_spawn(&mut self, tick: &mut RaidTick<'_>) {
        let mut sound_played = false;
        let mut attempts = 0;
        while self.should_spawn_group() {
            let spawn_pos = self.runtime.wave_spawn_pos.or_else(|| {
                tick.host.find_spawn_pos(
                    tick.world,
                    SpawnSearch {
                        raid: self.data.id,
                        center: self.data.center,
                        cooldown: self.data.cooldown_ticks,
                        max_tries: 20,
                        random: &mut self.runtime.random,
                    },
                )
            });
            if let Some(pos) = spawn_pos {
                self.data.started = true;
                self.spawn_group(tick, pos);
                if !sound_played {
                    let raid = self.data.id;
                    tick.host.play_sound(raid, pos, &mut self.runtime.random);
                    sound_played = true;
                }
            } else {
                attempts += 1;
            }
            if attempts > 5 {
                self.stop(tick, Some(RaidStopReason::Unspawnable));
                break;
            }
        }
    }

    /// The over branch of `Raid.tick`: the celebration countdown and the bar's victory or
    /// defeat name.
    fn tick_over(&mut self, tick: &mut RaidTick<'_>) {
        self.runtime.celebration_ticks += 1;
        if self.runtime.celebration_ticks >= MAX_CELEBRATION_TICKS {
            self.stop(tick, Some(RaidStopReason::Finished));
            return;
        }
        if self.runtime.celebration_ticks % 20 == 0 {
            self.update_players(tick);
            self.set_visible(tick, true);
            if self.data.is_victory() {
                self.set_progress(tick, 0.0);
                self.set_name(tick, BossBarName::Victory);
            } else {
                self.set_name(tick, BossBarName::Defeat);
            }
        }
    }
}

/// The event scope of a level.
fn scope(world: &dyn RaidWorld) -> Scope {
    Scope::level(world.level_key())
}

/// `Raid.moveRaidCenterToNearbyVillageSection`: the centre of the nearest village section in
/// the 5x5x5 cube around `center`'s section, in the source's cursor order (x fastest, then y,
/// then z) with ties keeping the first, or `None` when no section is a village.
fn nearest_village_center(world: &dyn RaidWorld, center: BlockPos) -> Option<BlockPos> {
    let radius = SECTION_RADIUS_FOR_FINDING_NEW_VILLAGE_CENTER;
    let (sx, sy, sz) = (center.x >> 4, center.y >> 4, center.z >> 4);
    let mut best: Option<(BlockPos, f64)> = None;
    for z in (sz - radius)..=(sz + radius) {
        for y in (sy - radius)..=(sy + radius) {
            for x in (sx - radius)..=(sx + radius) {
                let pos = BlockPos::new((x << 4) + 8, (y << 4) + 8, (z << 4) + 8);
                if !world.is_village(pos) {
                    continue;
                }
                let distance = dist_sqr(pos, center);
                if best.is_none_or(|(_, best_distance)| distance < best_distance) {
                    best = Some((pos, distance));
                }
            }
        }
    }
    best.map(|(pos, _)| pos)
}

#[cfg(test)]
mod tests;
