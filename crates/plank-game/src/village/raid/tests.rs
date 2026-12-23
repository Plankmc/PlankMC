//! The raid record and store seam tests (M11e SK-W).
//!
//! These pin the lossless round trip of `Raid.MAP_CODEC` and `Raids.CODEC`: every known key is
//! read and written, unknown keys survive, absent keys take the source's defaults, and the
//! store keeps its raids.

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::hooks::recording::RecordingHooks;
use crate::hooks::{Observed, PlayerRef, RaidStopReason};
use crate::loot::random::{LegacyRandom, RandomSource};

use super::super::raid::{
    BossBarName, BossBarPacket, DEFAULT_PRE_RAID_TICKS, LoadedRaider, RAID_TIMEOUT_TICKS,
    RaidBossBar, RaidData, RaidHost, RaidPlayer, RaidRuntime, RaidRuntimes, RaidStatus, RaidTick,
    RaidWorld, RaiderLoss, SpawnSearch, SpawnedGroup, SpawnedRaider, dist_sqr, insecure_uuid,
    num_groups, tick_raids,
};
use super::super::raid_raider::RaidMembership;
use super::super::raid_rewards::HeroAward;
use super::super::raid_store::{RaidsStore, TYPE};

/// A stored raid with every key and two unknown ones (one nested).
fn stored_raid() -> Compound {
    Compound::new()
        .with("id", 3i32)
        .with("started", true)
        .with("active", true)
        .with("ticks_active", 1234i64)
        .with("raid_omen_level", 2i32)
        .with("groups_spawned", 4i32)
        .with("cooldown_ticks", 7i32)
        .with("post_raid_ticks", 8i32)
        .with("total_health", 42.5f32)
        .with("group_count", 5i32)
        .with("status", "victory")
        .with("center", Tag::IntArray(vec![100, 64, -200]))
        .with(
            "heroes_of_the_village",
            Tag::List(vec![Tag::IntArray(vec![1, 2, 3, 4])]),
        )
        .with("PaperFuture", "kept")
        .with("Nested", Compound::new().with("Inner", 9i32))
}

#[test]
fn m11e_seam_raid_record_defaults() {
    let raid = RaidData::new(7);
    assert_eq!(raid.id, 7);
    assert!(!raid.started && !raid.active);
    assert_eq!(raid.ticks_active, 0);
    assert_eq!(raid.raid_omen_level, 0);
    assert_eq!(raid.status, RaidStatus::Ongoing);
    assert_eq!(raid.center, BlockPos::new(0, 0, 0));
    assert!(raid.heroes_of_the_village.is_empty());
    assert!(raid.extra().is_empty());
    assert_eq!(RaidData::default(), RaidData::new(0));
}

#[test]
fn m11e_seam_raid_record_reads_every_field() {
    let raid = RaidData::from_nbt(&stored_raid());
    assert_eq!(raid.id, 3);
    assert!(raid.started && raid.active);
    assert_eq!(raid.ticks_active, 1234);
    assert_eq!(raid.raid_omen_level, 2);
    assert_eq!(raid.groups_spawned, 4);
    assert_eq!(raid.cooldown_ticks, 7);
    assert_eq!(raid.post_raid_ticks, 8);
    assert_eq!(raid.total_health, 42.5);
    assert_eq!(raid.group_count, 5);
    assert_eq!(raid.status, RaidStatus::Victory);
    assert_eq!(raid.center, BlockPos::new(100, 64, -200));
    assert_eq!(
        raid.heroes_of_the_village,
        [0x0000_0001_0000_0002_0000_0003_0000_0004]
    );
    assert_eq!(raid.extra().string("PaperFuture"), Some("kept"));
    assert_eq!(
        raid.extra().compound("Nested").and_then(|n| n.int("Inner")),
        Some(9)
    );
}

#[test]
fn m11e_seam_raid_record_round_trips_unknown_keys() {
    let raid = RaidData::from_nbt(&stored_raid());
    let saved = raid.to_nbt();
    assert_eq!(saved.string("PaperFuture"), Some("kept"));
    assert_eq!(
        saved.compound("Nested").and_then(|n| n.int("Inner")),
        Some(9)
    );
    assert_eq!(RaidData::from_nbt(&saved), raid);
    // A second trip is stable.
    assert_eq!(RaidData::from_nbt(&saved).to_nbt(), saved);
}

#[test]
fn m11e_seam_raid_record_defaults_missing_and_mistyped_keys() {
    let nbt = Compound::new().with("started", "not a bool").with(
        "center",
        Tag::List(vec![Tag::Int(1), Tag::Int(2), Tag::Int(3)]),
    );
    let raid = RaidData::from_nbt(&nbt);
    assert!(!raid.started);
    assert_eq!(raid.center, BlockPos::new(1, 2, 3));
    assert_eq!(raid.status, RaidStatus::Ongoing);
    // The mistyped key was owned (and is rewritten with the default), so it is not extra.
    assert!(raid.extra().is_empty());
}

#[test]
fn m11e_seam_raid_status_names() {
    for (status, name) in [
        (RaidStatus::Ongoing, "ongoing"),
        (RaidStatus::Victory, "victory"),
        (RaidStatus::Loss, "loss"),
        (RaidStatus::Stopped, "stopped"),
    ] {
        assert_eq!(status.name(), name);
        assert_eq!(RaidStatus::from_name(name), Some(status));
    }
    assert_eq!(RaidStatus::from_name("unknown"), None);
}

#[test]
fn m11e_seam_raid_heroes_are_added_once() {
    let mut raid = RaidData::new(1);
    raid.add_hero(9);
    raid.add_hero(9);
    raid.add_hero(4);
    assert_eq!(raid.heroes_of_the_village, [9, 4]);
    assert!(raid.is_hero(9) && raid.is_hero(4) && !raid.is_hero(5));
}

#[test]
fn m11e_seam_raids_store_type_is_raids() {
    assert_eq!(TYPE, "minecraft:raids");
}

#[test]
fn m11e_seam_raids_store_reads_and_round_trips() {
    let nbt = Compound::new()
        .with("raids", Tag::List(vec![Tag::Compound(stored_raid())]))
        .with("next_id", 9i32)
        .with("tick", 77i32)
        .with("PaperFuture", 1i32);
    let store = RaidsStore::from_nbt(&nbt);
    assert_eq!(store.raids().len(), 1);
    assert_eq!(
        store.get(3).map(|raid| raid.status),
        Some(RaidStatus::Victory)
    );
    assert_eq!(store.peek_next_id(), 9);
    assert_eq!(store.tick_count(), 77);
    assert_eq!(store.extra().int("PaperFuture"), Some(1));
    let saved = store.to_nbt();
    assert_eq!(saved.int("PaperFuture"), Some(1));
    assert_eq!(RaidsStore::from_nbt(&saved), store);
}

#[test]
fn m11e_seam_raids_store_defaults() {
    let store = RaidsStore::new();
    assert!(store.raids().is_empty());
    assert_eq!(store.peek_next_id(), 1);
    assert_eq!(store.tick_count(), 0);
    assert_eq!(RaidsStore::default(), store);
    // An absent document decodes to the defaults, like the source's fallback.
    let empty = RaidsStore::from_nbt(&Compound::new());
    assert!(empty.raids().is_empty());
    assert_eq!(empty.peek_next_id(), 1);
}

#[test]
fn m11e_seam_raids_store_ids() {
    let mut store = RaidsStore::new();
    let first = store.next_id();
    let second = store.next_id();
    // `Raids.getUniqueId` is `++nextId`: a fresh store's first raid is 2.
    assert_eq!((first, second), (2, 3));
    assert_eq!(store.peek_next_id(), 3);
    store.put(RaidData::new(first));
    assert_eq!(store.get(first).map(|raid| raid.id), Some(first));
    assert_eq!(store.remove(first).map(|raid| raid.id), Some(first));
    assert!(store.get(first).is_none());
    assert!(store.remove(first).is_none());
}

#[test]
fn m11e_seam_raid_level_hook_is_neutral() {
    use super::super::raid_store::{NoRaids, RaidLevel};
    let mut level = NoRaids;
    assert!(level.raids().is_none());
    assert!(level.raids_mut().is_none());
    level.mark_raids_dirty();
}

// =============================================================================================
// RS: the raid runtime, the boss bar and the tick skeleton
// =============================================================================================

/// A raid `id` at the origin on normal difficulty, as `RaidData::create` makes it.
fn new_raid(id: i32) -> RaidData {
    RaidData::create(id, BlockPos::new(0, 64, 0), 2)
}

/// A player fact: entity `entity` at `pos`, its UUID derived from the entity id.
fn raid_player(entity: i32, pos: BlockPos) -> RaidPlayer {
    RaidPlayer {
        player: PlayerRef {
            entity_id: entity,
            uuid: u128::from(entity.cast_unsigned()),
        },
        pos,
        alive: true,
    }
}

/// The harness world: everything loaded, in a village, normal difficulty, no players.
struct FakeWorld {
    loaded: bool,
    village: bool,
    village_at: Vec<BlockPos>,
    difficulty: i32,
    ticking: bool,
    players: Vec<RaidPlayer>,
    nearest: Vec<(BlockPos, i32)>,
    hero: Option<PlayerRef>,
}

impl Default for FakeWorld {
    fn default() -> Self {
        Self {
            loaded: true,
            village: true,
            village_at: Vec::new(),
            difficulty: 2,
            ticking: true,
            players: Vec::new(),
            nearest: Vec::new(),
            hero: None,
        }
    }
}

impl RaidWorld for FakeWorld {
    fn has_chunk_at(&self, _pos: BlockPos) -> bool {
        self.loaded
    }

    fn difficulty(&self) -> i32 {
        self.difficulty
    }

    fn is_village(&self, pos: BlockPos) -> bool {
        self.village || self.village_at.contains(&pos)
    }

    fn is_position_entity_ticking(&self, _pos: BlockPos) -> bool {
        self.ticking
    }

    fn surface_height(&self, _x: i32, _z: i32) -> i32 {
        64
    }

    fn players(&self) -> Vec<RaidPlayer> {
        self.players.clone()
    }

    fn nearest_active_raid(&self, pos: BlockPos, _max_dist_sqr: i32) -> Option<i32> {
        self.nearest
            .iter()
            .find(|(at, _)| *at == pos)
            .map(|(_, id)| *id)
    }

    fn living_hero(&self, uuid: u128) -> Option<PlayerRef> {
        self.hero.filter(|player| player.uuid == uuid)
    }
}

/// The harness host: records every seam call and answers from its queues.
#[derive(Default)]
struct FakeHost {
    packets: Vec<(i32, BossBarPacket)>,
    spawn_searches: Vec<(i32, i32, i32)>,
    spawn_positions: Vec<Option<BlockPos>>,
    spawned: Vec<SpawnedGroup>,
    spawn_groups: Vec<(i32, i32, i32, BlockPos, bool)>,
    sounds: Vec<(i32, BlockPos, i64)>,
    losses: Vec<RaiderLoss>,
    health: f32,
    joins: Vec<(i32, i32)>,
    leaves: Vec<(i32, i32)>,
    rewards: Vec<(i32, HeroAward)>,
    can_reward: bool,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            can_reward: true,
            ..Self::default()
        }
    }
}

impl super::super::raid_raider::RaiderHooks for FakeHost {
    fn joined(&mut self, raid: i32, raider: i32) {
        self.joins.push((raid, raider));
    }

    fn left(&mut self, raid: i32, raider: i32) {
        self.leaves.push((raid, raider));
    }
}

impl super::super::raid_rewards::RaidRewardHooks for FakeHost {
    fn can_reward(&mut self, _raid: i32, _player: PlayerRef) -> bool {
        self.can_reward
    }

    fn rewarded(&mut self, raid: i32, award: HeroAward) {
        self.rewards.push((raid, award));
    }
}

impl RaidHost for FakeHost {
    fn boss_bar(&mut self, raid: i32, packet: BossBarPacket) {
        self.packets.push((raid, packet));
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "the trait's one-shot request"
    )]
    fn find_spawn_pos(
        &mut self,
        _world: &dyn RaidWorld,
        search: SpawnSearch<'_>,
    ) -> Option<BlockPos> {
        self.spawn_searches
            .push((search.raid, search.cooldown, search.max_tries));
        if self.spawn_positions.is_empty() {
            None
        } else {
            self.spawn_positions.remove(0)
        }
    }

    #[allow(
        clippy::needless_pass_by_value,
        clippy::too_many_arguments,
        reason = "the trait's hand-over of the raid random, with its saved group count"
    )]
    fn spawn_group(
        &mut self,
        _world: &dyn RaidWorld,
        raid: i32,
        group_count: i32,
        wave: i32,
        pos: BlockPos,
        bonus: bool,
        _random: &mut dyn RandomSource,
    ) -> SpawnedGroup {
        self.spawn_groups
            .push((raid, group_count, wave, pos, bonus));
        if self.spawned.is_empty() {
            SpawnedGroup::default()
        } else {
            self.spawned.remove(0)
        }
    }

    fn play_sound(&mut self, raid: i32, pos: BlockPos, random: &mut dyn RandomSource) {
        self.sounds.push((raid, pos, random.next_long()));
    }

    fn update_raiders(
        &mut self,
        _raid: i32,
        _center: BlockPos,
        _membership: &RaidMembership,
    ) -> Vec<RaiderLoss> {
        std::mem::take(&mut self.losses)
    }

    fn living_health(&mut self, _raid: i32, _membership: &RaidMembership) -> f32 {
        self.health
    }
}

/// The store, runtimes, world, host and hooks of one raid tick.
struct Harness {
    store: RaidsStore,
    runtimes: RaidRuntimes,
    world: FakeWorld,
    host: FakeHost,
    hooks: RecordingHooks,
}

impl Harness {
    fn new(raid: RaidData) -> Self {
        let mut store = RaidsStore::new();
        store.put(raid);
        let runtimes = RaidRuntimes::load(&store, |id| i64::from(id) * 31);
        Self {
            store,
            runtimes,
            world: FakeWorld::default(),
            host: FakeHost::new(),
            hooks: RecordingHooks::new(),
        }
    }

    fn tick_with(&mut self, raids_enabled: bool) -> bool {
        let mut tick = RaidTick {
            world: &mut self.world,
            host: &mut self.host,
            hooks: &self.hooks,
            raids_enabled,
            dirty: false,
        };
        tick_raids(&mut self.store, &mut self.runtimes, &mut tick)
    }

    fn tick(&mut self) -> bool {
        self.tick_with(true)
    }

    fn observed(&self) -> Vec<Observed> {
        self.hooks.observed()
    }
}

/// The first progress packet of the host, if any.
fn progress_packet(host: &FakeHost) -> Option<f32> {
    host.packets.iter().find_map(|(_, packet)| match packet {
        BossBarPacket::Progress(progress) => Some(*progress),
        _ => None,
    })
}

// --- record and store -----------------------------------------------------------------------

#[test]
fn m11e_rs_num_groups() {
    assert_eq!(num_groups(0), 0, "peaceful");
    assert_eq!(num_groups(1), 3, "easy");
    assert_eq!(num_groups(2), 5, "normal");
    assert_eq!(num_groups(3), 7, "hard");
    assert_eq!(num_groups(9), 7, "the source's switch has no other arm");
}

#[test]
fn m11e_rs_new_raid_matches_the_source_constructor() {
    let raid = RaidData::create(9, BlockPos::new(1, 2, 3), 3);
    assert_eq!(raid.id, 9);
    assert!(raid.active);
    assert!(!raid.started);
    assert_eq!(raid.cooldown_ticks, DEFAULT_PRE_RAID_TICKS);
    assert_eq!(raid.group_count, 7);
    assert_eq!(raid.status, RaidStatus::Ongoing);
    assert_eq!(raid.center, BlockPos::new(1, 2, 3));
    assert_eq!(raid.ticks_active, 0);
    assert_eq!(raid.raid_omen_level, 0);
}

#[test]
fn m11e_rs_wave_predicates() {
    let mut raid = new_raid(1);
    raid.group_count = 3;
    assert!(raid.has_more_waves(), "no wave spawned yet");
    raid.groups_spawned = 3;
    assert!(raid.is_final_wave());
    assert!(!raid.has_more_waves(), "no bonus without omen");
    raid.raid_omen_level = 2;
    assert!(raid.has_bonus_wave());
    assert!(raid.has_more_waves(), "the bonus wave is still to come");
    raid.groups_spawned = 4;
    assert!(raid.has_spawned_bonus_wave());
    assert!(!raid.has_more_waves());
    raid.groups_spawned = 2;
    raid.cooldown_ticks = 5;
    assert!(!raid.is_between_waves(1));
    assert!(raid.is_between_waves(0));
    raid.cooldown_ticks = 0;
    assert!(!raid.is_between_waves(0));
}

#[test]
fn m11e_rs_heroes_are_a_set() {
    let nbt = Compound::new().with(
        "heroes_of_the_village",
        Tag::List(vec![
            Tag::IntArray(vec![1, 2, 3, 4]),
            Tag::IntArray(vec![1, 2, 3, 4]),
            Tag::IntArray(vec![5, 6, 7, 8]),
        ]),
    );
    let raid = RaidData::from_nbt(&nbt);
    assert_eq!(
        raid.heroes_of_the_village,
        [
            0x0000_0001_0000_0002_0000_0003_0000_0004,
            0x0000_0005_0000_0006_0000_0007_0000_0008
        ]
    );
}

#[test]
fn m11e_rs_store_tick_counter_wraps_like_java() {
    let mut store = RaidsStore::new();
    assert_eq!(store.advance_tick(), 1);
    assert_eq!(store.tick_count(), 1);
    let mut max = RaidsStore::from_nbt(&Compound::new().with("tick", i32::MAX));
    assert_eq!(max.advance_tick(), i32::MIN);
}

#[test]
fn m11e_rs_store_nearby_raid() {
    let mut store = RaidsStore::new();
    store.put(RaidData::create(2, BlockPos::new(10, 64, 0), 2));
    store.put(RaidData::create(3, BlockPos::new(50, 64, 0), 2));
    let origin = BlockPos::new(0, 64, 0);
    assert_eq!(store.get_nearby_raid(origin, 9216), Some(2), "nearest wins");
    assert_eq!(
        store.get_nearby_raid(origin, 100),
        None,
        "distance must be strictly below the max (100 here)"
    );
    // The inactive raid is skipped.
    let mut near = store.get(2).cloned().unwrap();
    near.active = false;
    store.put(near);
    assert_eq!(store.get_nearby_raid(origin, 9216), Some(3));
    // A tie keeps the first stored.
    let mut store = RaidsStore::new();
    store.put(RaidData::create(5, BlockPos::new(3, 64, 0), 2));
    store.put(RaidData::create(6, BlockPos::new(-3, 64, 0), 2));
    assert_eq!(store.get_nearby_raid(origin, 9216), Some(5));
}

#[test]
fn m11e_rs_dist_sqr_is_double() {
    assert!((dist_sqr(BlockPos::new(3, 4, 0), BlockPos::new(0, 0, 0)) - 25.0).abs() < f64::EPSILON);
    assert!(
        (dist_sqr(BlockPos::new(-1, -2, -2), BlockPos::new(0, 0, 0)) - 9.0).abs() < f64::EPSILON
    );
}

// --- boss bar -------------------------------------------------------------------------------

#[test]
fn m11e_rs_boss_bar_starts_like_the_source() {
    let bar = RaidBossBar::new(7);
    assert_eq!(bar.id(), 7);
    assert_eq!(bar.name(), BossBarName::Raid);
    assert!((bar.progress() - 1.0).abs() < f32::EPSILON);
    assert!(bar.visible());
    assert!(bar.players().is_empty());
}

#[test]
fn m11e_rs_boss_bar_join_and_leave_only_while_visible() {
    let mut bar = RaidBossBar::new(7);
    let mut out = Vec::new();
    bar.add_player(10, &mut out);
    assert_eq!(
        out,
        [BossBarPacket::Add {
            player: 10,
            id: 7,
            name: BossBarName::Raid,
            progress: 1.0
        }]
    );
    out.clear();
    bar.add_player(10, &mut out);
    assert!(out.is_empty(), "a player joins once");
    bar.set_visible(false, &mut out);
    assert_eq!(out, [BossBarPacket::Remove { player: 10, id: 7 }]);
    out.clear();
    bar.add_player(11, &mut out);
    assert!(out.is_empty(), "no ADD while hidden");
    bar.remove_player(10, &mut out);
    assert!(out.is_empty(), "no REMOVE while hidden");
    bar.set_visible(true, &mut out);
    assert_eq!(
        out,
        [BossBarPacket::Add {
            player: 11,
            id: 7,
            name: BossBarName::Raid,
            progress: 1.0
        }]
    );
}

#[test]
fn m11e_rs_boss_bar_updates_only_on_change_and_visibility() {
    let mut bar = RaidBossBar::new(7);
    let mut out = Vec::new();
    bar.add_player(10, &mut out);
    out.clear();
    bar.set_name(BossBarName::Raid, &mut out);
    bar.set_progress(1.0, &mut out);
    assert!(out.is_empty(), "equal values broadcast nothing");
    bar.set_name(BossBarName::Victory, &mut out);
    bar.set_progress(0.5, &mut out);
    assert_eq!(
        out,
        [
            BossBarPacket::Name(BossBarName::Victory),
            BossBarPacket::Progress(0.5)
        ]
    );
    out.clear();
    bar.set_visible(false, &mut out);
    out.clear();
    bar.set_name(BossBarName::Defeat, &mut out);
    bar.set_progress(0.0, &mut out);
    assert!(out.is_empty(), "no update while hidden");
    assert_eq!(bar.name(), BossBarName::Defeat);
    assert!((bar.progress() - 0.0).abs() < f32::EPSILON);
}

#[test]
fn m11e_rs_boss_bar_remove_all() {
    let mut bar = RaidBossBar::new(7);
    let mut out = Vec::new();
    bar.add_player(1, &mut out);
    bar.add_player(2, &mut out);
    out.clear();
    bar.remove_all_players(&mut out);
    assert_eq!(
        out,
        [
            BossBarPacket::Remove { player: 1, id: 7 },
            BossBarPacket::Remove { player: 2, id: 7 }
        ]
    );
    assert!(bar.players().is_empty());
}

#[test]
fn m11e_rs_boss_bar_names() {
    assert_eq!(
        BossBarName::Raid.text(),
        plank_types::TextComponent::translatable("event.minecraft.raid", Vec::new())
    );
    assert_eq!(
        BossBarName::Victory.text(),
        plank_types::TextComponent::translatable("event.minecraft.raid.victory.full", Vec::new())
    );
    assert_eq!(
        BossBarName::Defeat.text(),
        plank_types::TextComponent::translatable("event.minecraft.raid.defeat.full", Vec::new())
    );
    let remaining = BossBarName::RaidersRemaining(2).text();
    assert_eq!(remaining.extra.len(), 2);
    assert_eq!(remaining.extra[0], plank_types::TextComponent::text(" - "));
    assert_eq!(
        remaining.extra[1],
        plank_types::TextComponent::translatable_with(
            "event.minecraft.raid.raiders_remaining",
            vec![2.into()]
        )
    );
}

#[test]
fn m11e_rs_insecure_uuid_is_two_draws() {
    let mut drawn = LegacyRandom::new(7);
    let uuid = insecure_uuid(&mut drawn);
    // Same seed, same UUID; the stream advanced by exactly two nextLong.
    let mut expected = LegacyRandom::new(7);
    let _ = (expected.next_long(), expected.next_long());
    assert_eq!(drawn.next_long(), expected.next_long());
    assert_eq!(uuid, insecure_uuid(&mut LegacyRandom::new(7)));
    // Version 4 and the random UUID variant.
    assert_eq!((uuid >> 64) & 0xF000, 0x4000);
    assert_eq!((uuid >> 62) & 0b11, 0b10);
}

#[test]
fn m11e_rs_runtime_bar_uuid_shares_the_private_stream() {
    let mut runtime = RaidRuntime::new(11);
    let mut expected = LegacyRandom::new(11);
    let _ = (expected.next_long(), expected.next_long());
    assert_eq!(runtime.random_mut().next_long(), expected.next_long());
}

#[test]
fn m11e_rs_runtimes_load_one_per_raid() {
    let mut store = RaidsStore::new();
    store.put(new_raid(4));
    store.put(new_raid(5));
    let runtimes = RaidRuntimes::load(&store, i64::from);
    assert_eq!(runtimes.len(), 2);
    assert_eq!(runtimes.ids().collect::<Vec<_>>(), [4, 5]);
    assert_ne!(
        runtimes.get(4).unwrap().boss_bar().id(),
        runtimes.get(5).unwrap().boss_bar().id(),
        "each raid draws its own bar UUID"
    );
}

#[test]
fn m11e_rs_runtimes_retain_only_stored_raids() {
    let mut store = RaidsStore::new();
    store.put(new_raid(4));
    let mut runtimes = RaidRuntimes::load(&store, |_| 1);
    let _ = runtimes.insert(99, RaidRuntime::new(2));
    runtimes.retain_raids(&store);
    assert_eq!(runtimes.ids().collect::<Vec<_>>(), [4]);
}

#[test]
fn m11e_rs_reconcile_raider_by_uuid() {
    let mut store = RaidsStore::new();
    store.put(new_raid(3));
    let mut runtimes = RaidRuntimes::load(&store, |_| 1);
    let raider = LoadedRaider {
        uuid: 9,
        entity: 70,
        raid_id: Some(3),
        wave: 1,
        patrol_leader: true,
    };
    assert_eq!(runtimes.reconcile_raider(&store, &raider), Some(3));
    let runtime = runtimes.get(3).unwrap();
    assert!(runtime.membership().contains(9));
    assert_eq!(runtime.membership().leader(), Some(9));
    // The same raider loading twice does not duplicate.
    assert_eq!(runtimes.reconcile_raider(&store, &raider), Some(3));
    assert_eq!(runtimes.get(3).unwrap().membership().len(), 1);
    // A raid absent from the store, or no RaidId, joins nothing.
    let unknown = LoadedRaider {
        raid_id: Some(99),
        ..raider
    };
    assert_eq!(runtimes.reconcile_raider(&store, &unknown), None);
    let absent = LoadedRaider {
        raid_id: None,
        ..raider
    };
    assert_eq!(runtimes.reconcile_raider(&store, &absent), None);
    assert_eq!(runtimes.get(3).unwrap().membership().len(), 1);
}

// --- tick skeleton --------------------------------------------------------------------------

#[test]
fn m11e_rs_tick_advances_the_store_tick() {
    let mut harness = Harness::new(new_raid(1));
    harness.tick();
    assert_eq!(harness.store.tick_count(), 1);
    harness.tick();
    assert_eq!(harness.store.tick_count(), 2);
}

#[test]
fn m11e_rs_tick_peaceful_stops_and_removes() {
    let mut harness = Harness::new(new_raid(1));
    harness.world.difficulty = 0;
    assert!(harness.tick(), "the removal marks the data dirty");
    assert!(harness.store.get(1).is_none());
    assert!(harness.runtimes.get(1).is_none());
    assert_eq!(
        harness.observed(),
        [Observed::RaidStopped {
            raid: 1,
            reason: RaidStopReason::Peace
        }]
    );
}

#[test]
fn m11e_rs_tick_disabled_rule_stops_without_event() {
    let mut harness = Harness::new(new_raid(1));
    assert!(harness.tick_with(false));
    assert!(harness.store.get(1).is_none());
    assert!(
        harness.observed().is_empty(),
        "the game-rule stop has no event"
    );
}

#[test]
fn m11e_rs_tick_removes_a_stored_stopped_raid() {
    let mut raid = new_raid(1);
    raid.status = RaidStatus::Stopped;
    let mut harness = Harness::new(raid);
    assert!(harness.tick());
    assert!(harness.store.get(1).is_none());
    assert!(harness.observed().is_empty());
}

#[test]
fn m11e_rs_tick_unloaded_chunk_hides_the_bar_and_keeps_the_raid() {
    let mut harness = Harness::new(new_raid(1));
    let at = BlockPos::new(0, 64, 0);
    harness.world.players = vec![raid_player(10, at)];
    harness.world.nearest = vec![(at, 1)];
    harness.tick();
    assert!(
        harness
            .host
            .packets
            .iter()
            .any(|(_, packet)| matches!(packet, BossBarPacket::Add { player: 10, .. })),
        "the player in range gets the bar"
    );
    harness.host.packets.clear();
    harness.world.loaded = false;
    harness.tick();
    let raid = harness.store.get(1).unwrap();
    assert!(!raid.active);
    assert_eq!(raid.ticks_active, 1, "an inactive raid does not tick");
    assert_eq!(
        harness.host.packets,
        [(
            1,
            BossBarPacket::Remove {
                player: 10,
                id: harness.runtimes.get(1).unwrap().boss_bar().id()
            }
        )]
    );
}

#[test]
fn m11e_rs_tick_not_in_village_stops_without_wave() {
    let mut harness = Harness::new(new_raid(1));
    harness.world.village = false;
    harness.tick();
    assert!(harness.store.get(1).is_none());
    assert!(harness.observed().contains(&Observed::RaidStopped {
        raid: 1,
        reason: RaidStopReason::NotInVillage
    }));
}

#[test]
fn m11e_rs_tick_not_in_village_loses_after_a_wave() {
    let mut raid = new_raid(1);
    raid.groups_spawned = 1;
    let mut harness = Harness::new(raid);
    harness.world.village = false;
    harness.tick();
    assert_eq!(harness.store.get(1).unwrap().status, RaidStatus::Loss);
    assert!(harness.observed().contains(&Observed::RaidFinished {
        raid: 1,
        winners: Vec::new()
    }));
}

#[test]
fn m11e_rs_tick_relocates_the_centre_to_a_village_section() {
    let mut harness = Harness::new(new_raid(1));
    harness.world.village = false;
    let village = BlockPos::new(8, 72, 8);
    harness.world.village_at = vec![village];
    harness.tick();
    assert_eq!(harness.store.get(1).unwrap().center, village);
}

#[test]
fn m11e_rs_tick_times_out() {
    let mut raid = new_raid(1);
    raid.ticks_active = i64::from(RAID_TIMEOUT_TICKS) - 1;
    let mut harness = Harness::new(raid);
    harness.tick();
    assert!(harness.store.get(1).is_none());
    assert!(harness.observed().contains(&Observed::RaidStopped {
        raid: 1,
        reason: RaidStopReason::Timeout
    }));
}

#[test]
fn m11e_rs_tick_between_waves_resets_the_cooldown() {
    let mut raid = new_raid(1);
    raid.groups_spawned = 1;
    raid.cooldown_ticks = 0;
    let mut harness = Harness::new(raid);
    harness.tick();
    let raid = harness.store.get(1).unwrap();
    assert_eq!(raid.cooldown_ticks, DEFAULT_PRE_RAID_TICKS);
    assert_eq!(raid.ticks_active, 1);
    assert!(
        harness.host.packets.is_empty(),
        "the name is already the raid name"
    );
}

#[test]
fn m11e_rs_tick_cooldown_counts_down_and_animates_the_bar() {
    let mut raid = new_raid(1);
    raid.groups_spawned = 1;
    raid.cooldown_ticks = 300;
    let mut harness = Harness::new(raid);
    harness.tick();
    assert_eq!(harness.store.get(1).unwrap().cooldown_ticks, 299);
    let progress = progress_packet(&harness.host).unwrap();
    assert!((progress - 1.0 / 300.0).abs() < 1e-6, "{progress}");
    assert_eq!(harness.host.spawn_searches, [(1, 300, 8)]);
}

#[test]
fn m11e_rs_tick_cooldown_caches_the_wave_position() {
    let mut raid = new_raid(1);
    raid.groups_spawned = 1;
    raid.cooldown_ticks = 295;
    let mut harness = Harness::new(raid);
    let pos = BlockPos::new(3, 70, 4);
    harness.host.spawn_positions = vec![Some(pos)];
    harness.tick();
    assert_eq!(harness.runtimes.get(1).unwrap().wave_spawn_pos(), Some(pos));
    assert_eq!(harness.host.spawn_searches, [(1, 295, 8)]);
    // A cached position in a non-ticking chunk is searched again even off the %5 grid.
    harness.world.ticking = false;
    harness.tick();
    assert_eq!(harness.host.spawn_searches.len(), 2);
    assert_eq!(harness.host.spawn_searches[1].1, 294);
}

#[test]
fn m11e_rs_tick_spawns_a_group_plays_the_horn_and_joins_by_uuid() {
    let mut raid = new_raid(1);
    raid.cooldown_ticks = 0;
    let mut harness = Harness::new(raid);
    let pos = BlockPos::new(5, 65, 6);
    harness.host.spawn_positions = vec![Some(pos)];
    harness.host.spawned = vec![SpawnedGroup {
        raiders: vec![SpawnedRaider {
            uuid: 50,
            entity: 60,
            health: 10.0,
            leader: true,
        }],
    }];
    harness.host.health = 4.0;
    harness.tick();
    let raid = harness.store.get(1).unwrap();
    assert!(raid.started);
    assert_eq!(raid.groups_spawned, 1);
    assert!((raid.total_health - 10.0).abs() < f32::EPSILON);
    let runtime = harness.runtimes.get(1).unwrap();
    assert_eq!(runtime.membership().len(), 1);
    assert!(runtime.membership().contains(50));
    assert_eq!(runtime.membership().leader(), Some(50));
    assert_eq!(harness.host.joins, [(1, 60)]);
    assert_eq!(harness.host.sounds.len(), 1);
    assert_eq!(
        (harness.host.sounds[0].0, harness.host.sounds[0].1),
        (1, pos)
    );
    assert_eq!(harness.host.spawn_groups, [(1, 5, 1, pos, false)]);
    assert!(harness.observed().contains(&Observed::RaidWaveSpawned {
        raid: 1,
        wave: 1,
        leader: Some(60),
        raiders: vec![60],
    }));
    let progress = progress_packet(&harness.host).unwrap();
    assert!((progress - 0.4).abs() < 1e-6, "{progress}");
}

#[test]
fn m11e_rs_tick_unspawnable_stops_after_six_attempts() {
    let mut raid = new_raid(1);
    raid.cooldown_ticks = 0;
    let mut harness = Harness::new(raid);
    harness.tick();
    assert!(harness.store.get(1).is_none());
    assert_eq!(harness.host.spawn_searches.len(), 6);
    assert!(harness.observed().contains(&Observed::RaidStopped {
        raid: 1,
        reason: RaidStopReason::Unspawnable
    }));
}

#[test]
fn m11e_rs_tick_post_raid_counts_to_the_limit() {
    let mut raid = new_raid(1);
    raid.group_count = 0;
    raid.started = true;
    raid.post_raid_ticks = super::super::raid::POST_RAID_TICK_LIMIT - 1;
    raid.ticks_active = 19;
    let mut harness = Harness::new(raid);
    harness.tick();
    let raid = harness.store.get(1).unwrap();
    assert_eq!(
        raid.post_raid_ticks,
        super::super::raid::POST_RAID_TICK_LIMIT
    );
    assert_eq!(raid.status, RaidStatus::Ongoing);
    assert!(harness.observed().is_empty());
}

#[test]
fn m11e_rs_tick_victory_rewards_the_heroes() {
    let mut raid = new_raid(1);
    raid.group_count = 5;
    raid.groups_spawned = 6;
    raid.started = true;
    raid.raid_omen_level = 3;
    raid.post_raid_ticks = super::super::raid::POST_RAID_TICK_LIMIT;
    raid.ticks_active = 19;
    raid.add_hero(77);
    let mut harness = Harness::new(raid);
    let hero = PlayerRef {
        entity_id: 7,
        uuid: 77,
    };
    harness.world.hero = Some(hero);
    harness.tick();
    assert_eq!(harness.store.get(1).unwrap().status, RaidStatus::Victory);
    assert_eq!(
        harness.host.rewards,
        [(
            1,
            HeroAward {
                player: hero,
                omen_level: 3
            }
        )]
    );
    assert!(harness.observed().contains(&Observed::RaidFinished {
        raid: 1,
        winners: vec![hero],
    }));
}

#[test]
fn m11e_rs_tick_victory_skips_a_refused_reward() {
    let mut raid = new_raid(1);
    raid.group_count = 0;
    raid.started = true;
    raid.post_raid_ticks = super::super::raid::POST_RAID_TICK_LIMIT;
    raid.ticks_active = 19;
    raid.add_hero(77);
    let mut harness = Harness::new(raid);
    harness.world.hero = Some(PlayerRef {
        entity_id: 7,
        uuid: 77,
    });
    harness.host.can_reward = false;
    harness.tick();
    assert!(harness.host.rewards.is_empty());
    assert!(harness.observed().contains(&Observed::RaidFinished {
        raid: 1,
        winners: Vec::new(),
    }));
}

#[test]
fn m11e_rs_tick_celebrates_then_finishes() {
    let mut raid = new_raid(1);
    raid.status = RaidStatus::Victory;
    let mut harness = Harness::new(raid);
    for _ in 0..(super::super::raid::MAX_CELEBRATION_TICKS - 1) {
        harness.tick();
        assert!(harness.store.get(1).is_some());
    }
    assert!(
        harness
            .host
            .packets
            .iter()
            .any(|(_, packet)| matches!(packet, BossBarPacket::Name(BossBarName::Victory)))
    );
    harness.tick();
    assert!(harness.store.get(1).is_none());
    assert!(harness.observed().contains(&Observed::RaidStopped {
        raid: 1,
        reason: RaidStopReason::Finished
    }));
}

#[test]
fn m11e_rs_tick_loss_celebrates_with_the_defeat_name() {
    let mut raid = new_raid(1);
    raid.status = RaidStatus::Loss;
    let mut harness = Harness::new(raid);
    for _ in 0..20 {
        harness.tick();
    }
    assert!(
        harness
            .host
            .packets
            .iter()
            .any(|(_, packet)| matches!(packet, BossBarPacket::Name(BossBarName::Defeat)))
    );
}

#[test]
fn m11e_rs_tick_players_are_tracked_by_nearest_raid() {
    let mut harness = Harness::new(new_raid(1));
    let first = BlockPos::new(0, 64, 0);
    let second = BlockPos::new(30, 64, 0);
    harness.world.players = vec![raid_player(10, first), raid_player(11, second)];
    harness.world.nearest = vec![(first, 1), (second, 2)];
    harness.tick();
    let bar = harness.runtimes.get(1).unwrap().boss_bar();
    assert!(bar.has_player(10));
    assert!(
        !bar.has_player(11),
        "a player of another raid is not tracked"
    );
    // When the nearest raid changes, the player leaves the bar on the next player update
    // (the source only updates players at cooldown 300 and every 20 ticks).
    harness.world.nearest = vec![(second, 2)];
    harness.store.get_mut(1).unwrap().cooldown_ticks = 280;
    harness.tick();
    let bar = harness.runtimes.get(1).unwrap().boss_bar();
    assert!(!bar.has_player(10));
}

#[test]
fn m11e_rs_tick_raiders_remaining_name() {
    let mut raid = new_raid(1);
    raid.ticks_active = 19;
    let mut harness = Harness::new(raid);
    for uuid in [20, 21] {
        harness.runtimes.reconcile_raider(
            &harness.store,
            &LoadedRaider {
                uuid,
                entity: i32::try_from(uuid).unwrap(),
                raid_id: Some(1),
                wave: 1,
                patrol_leader: false,
            },
        );
    }
    harness.tick();
    assert!(harness.host.packets.iter().any(|(_, packet)| matches!(
        packet,
        BossBarPacket::Name(BossBarName::RaidersRemaining(2))
    )));
}

#[test]
fn m11e_rs_tick_raider_cleanup_updates_membership_and_health() {
    let mut raid = new_raid(1);
    raid.total_health = 10.0;
    raid.ticks_active = 19;
    let mut harness = Harness::new(raid);
    harness.runtimes.reconcile_raider(
        &harness.store,
        &LoadedRaider {
            uuid: 20,
            entity: 40,
            raid_id: Some(1),
            wave: 1,
            patrol_leader: false,
        },
    );
    harness.host.losses = vec![RaiderLoss {
        patrol_leader: false,
        uuid: 20,
        entity: 40,
        health: 10.0,
    }];
    harness.host.health = 0.0;
    harness.tick();
    let raid = harness.store.get(1).unwrap();
    assert!((raid.total_health - 0.0).abs() < f32::EPSILON);
    assert_eq!(harness.host.leaves, [(1, 40)]);
    assert!(harness.runtimes.get(1).unwrap().membership().is_empty());
}

#[test]
fn m11e_rs_tick_dirty_every_two_hundred() {
    let mut harness = Harness::new(new_raid(1));
    let _ = harness.store.remove(1);
    let _ = harness.runtimes.remove(1);
    for i in 1..=200 {
        let dirty = harness.tick();
        assert_eq!(dirty, i % 200 == 0, "{i}");
    }
}

#[test]
fn m11e_rs_tick_keeps_unknown_saved_keys() {
    let mut stored = stored_raid();
    stored.insert("BukkitValues", Compound::new().with("plugin", "kept"));
    let store = RaidsStore::from_nbt(
        &Compound::new().with("raids", Tag::List(vec![Tag::Compound(stored)])),
    );
    let raid = store.get(3).cloned().unwrap();
    let mut harness = Harness::new(raid);
    harness.tick();
    let saved = harness.store.to_nbt();
    let raid = saved.list("raids").unwrap()[0].as_compound().unwrap();
    assert_eq!(
        raid.compound("BukkitValues")
            .and_then(|v| v.string("plugin")),
        Some("kept")
    );
}

/// A player update adds the newcomers before it removes the players who left, and a dead player
/// is not a newcomer.
#[test]
fn player_update_sends_adds_before_removes() {
    let mut harness = Harness::new(new_raid(1));
    let first = BlockPos::new(0, 64, 0);
    let second = BlockPos::new(30, 64, 0);
    harness.world.players = vec![raid_player(10, first), raid_player(11, second)];
    harness.world.nearest = vec![(first, 1), (second, 2)];
    harness.tick();
    harness.host.packets.clear();
    let mut dead = raid_player(12, second);
    dead.alive = false;
    harness.world.players.push(dead);
    harness.world.nearest = vec![(second, 1)];
    harness.store.get_mut(1).unwrap().cooldown_ticks = 280;
    harness.tick();
    let viewers: Vec<(bool, u128)> = harness
        .host
        .packets
        .iter()
        .filter_map(|(_, packet)| match packet {
            BossBarPacket::Add { player, .. } => Some((true, *player)),
            BossBarPacket::Remove { player, .. } => Some((false, *player)),
            _ => None,
        })
        .collect();
    assert_eq!(viewers, [(true, 11), (false, 10)]);
}

/// A player that left is dropped with no packet and is new to the bar when it comes back.
#[test]
fn a_bar_forgets_a_player_that_left() {
    let mut runtimes = RaidRuntimes::new();
    let mut out = Vec::new();
    runtimes.entry(1, || 1).boss_bar.add_player(7, &mut out);
    out.clear();
    runtimes.forget_player(7);
    let runtime = runtimes.get_mut(1).expect("the raid");
    assert!(!runtime.boss_bar.has_player(7));
    runtime.boss_bar.add_player(7, &mut out);
    assert!(
        matches!(out.as_slice(), [BossBarPacket::Add { player: 7, .. }]),
        "{out:?}"
    );
}
