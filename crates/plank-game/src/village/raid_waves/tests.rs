//! The raid wave tests (M11e RA): the raider table, the bonus draws, the spawn search, the
//! group composition, the horn and the `m11e_raid.digest` wave lines RA can replay.
//!
//! The per-wave `W waves g=N ...` digest lines print every spawned raider's entity NBT and
//! health, which spans the entity kinds other packages own; RA replays the header lines (group
//! count and enchantment odds) and the cleared line, and pins the raider composition with its
//! own fake factory instead.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    reason = "test data"
)]

use sha2::{Digest, Sha256};

use super::*;
use crate::loot::random::LegacyRandom;
use crate::village::raid::{RaidWorld, num_groups};

// --- the table ------------------------------------------------------------------------------

#[test]
fn m11e_seam_raid_waves_match_the_source_table() {
    // `Raid.RaiderType`'s arrays, entry by entry, in declaration order.
    let expected: [(&str, [i32; 8]); 5] = [
        ("minecraft:vindicator", [0, 0, 2, 0, 1, 4, 2, 5]),
        ("minecraft:evoker", [0, 0, 0, 0, 0, 1, 1, 2]),
        ("minecraft:pillager", [0, 4, 3, 3, 4, 4, 4, 2]),
        ("minecraft:witch", [0, 0, 0, 0, 3, 0, 0, 1]),
        ("minecraft:ravager", [0, 0, 0, 1, 0, 1, 0, 2]),
    ];
    for (kind, (name, counts)) in RaiderKind::ALL.into_iter().zip(expected) {
        assert_eq!(kind.name(), name);
        assert_eq!(*kind.spawns_per_wave(), counts, "{name}");
    }
}

#[test]
fn m11e_seam_raid_waves_count_at_clamps() {
    assert_eq!(RaiderKind::Pillager.count_at(1), 4);
    assert_eq!(RaiderKind::Pillager.count_at(7), 2);
    // Out of the table: the last entry; a negative index reads the first.
    assert_eq!(RaiderKind::Pillager.count_at(8), 2);
    assert_eq!(RaiderKind::Pillager.count_at(-1), 0);
}

#[test]
fn m11e_seam_raid_waves_base_groups_are_in_kind_order() {
    let groups = base_groups(3);
    assert_eq!(groups.len(), RaiderKind::ALL.len());
    for (group, kind) in groups.iter().zip(RaiderKind::ALL) {
        assert_eq!(group.kind, kind);
        assert_eq!(group.count, kind.count_at(3));
    }
}

#[test]
fn m11e_ra_default_spawns_reads_the_wave_and_the_bonus_entry() {
    for kind in RaiderKind::ALL {
        for wave in 1..=7 {
            assert_eq!(
                default_spawns(kind, wave, false, 7),
                kind.count_at(wave),
                "{} wave {wave}",
                kind.name()
            );
        }
        assert_eq!(
            default_spawns(kind, 8, true, 7),
            kind.count_at(7),
            "{} bonus wave uses the last entry",
            kind.name()
        );
    }
}

// --- the bonus draws ------------------------------------------------------------------------

/// A random that records every bounded draw while replaying a real stream.
struct RecordingRandom {
    inner: LegacyRandom,
    bounds: Vec<i32>,
    floats: usize,
    longs: usize,
}

impl RecordingRandom {
    fn new(seed: i64) -> Self {
        Self {
            inner: LegacyRandom::new(seed),
            bounds: Vec::new(),
            floats: 0,
            longs: 0,
        }
    }
}

impl RandomSource for RecordingRandom {
    fn next_long(&mut self) -> i64 {
        self.longs += 1;
        self.inner.next_long()
    }

    fn next_int(&mut self) -> i32 {
        self.inner.next_int()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.bounds.push(bound);
        self.inner.next_int_bounded(bound)
    }

    fn next_float(&mut self) -> f32 {
        self.floats += 1;
        self.inner.next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.inner.next_double()
    }
}

#[test]
fn m11e_ra_bonus_draws_follow_the_kind_order_and_difficulty() {
    // Normal, wave 1: a vindicator and a pillager draw `nextInt(2)`; the evoker never draws,
    // the witch only after wave 2, the ravager only on a bonus wave.
    let mut random = RecordingRandom::new(0);
    for kind in RaiderKind::ALL {
        let _ = potential_bonus_spawns(kind, &mut random, 1, 2, false);
    }
    assert_eq!(random.bounds, [2, 2]);

    // Hard, wave 3: vindicator and pillager `nextInt(3)`, witch `nextInt(2)`.
    let mut random = RecordingRandom::new(0);
    for kind in RaiderKind::ALL {
        let _ = potential_bonus_spawns(kind, &mut random, 3, 3, false);
    }
    assert_eq!(random.bounds, [3, 3, 2]);

    // Hard, bonus wave 8: the ravager draws too (`nextInt(2)`), the witch as well (wave 8).
    let mut random = RecordingRandom::new(0);
    for kind in RaiderKind::ALL {
        let _ = potential_bonus_spawns(kind, &mut random, 8, 3, true);
    }
    assert_eq!(random.bounds, [3, 3, 2, 2]);

    // Easy: up to two `nextInt(2)` draws each for vindicator and pillager; the witch and
    // ravager never draw on easy.
    let mut random = RecordingRandom::new(0);
    for kind in RaiderKind::ALL {
        let _ = potential_bonus_spawns(kind, &mut random, 5, 1, true);
    }
    assert!(random.bounds.iter().all(|bound| *bound == 2));
    assert!((2..=4).contains(&random.bounds.len()));

    // Wave 4 never gives the witch a draw.
    let mut random = RecordingRandom::new(0);
    let _ = potential_bonus_spawns(RaiderKind::Witch, &mut random, 4, 2, false);
    assert!(random.bounds.is_empty());
}

#[test]
fn m11e_ra_enchant_odds_follow_the_omen_level() {
    assert_eq!(enchant_odds(0), 0.0);
    assert_eq!(enchant_odds(1), 0.0);
    assert_eq!(enchant_odds(2), 0.1);
    assert_eq!(enchant_odds(3), 0.25);
    assert_eq!(enchant_odds(4), 0.5);
    assert_eq!(enchant_odds(5), 0.75);
    assert_eq!(enchant_odds(6), 0.0);
}

#[test]
fn m11e_ra_ravager_riders_are_the_normal_and_hard_waves() {
    assert_eq!(ravager_rider(1, 0), None);
    assert_eq!(ravager_rider(4, 0), None);
    assert_eq!(ravager_rider(5, 0), Some(RaiderKind::Pillager));
    assert_eq!(ravager_rider(6, 0), None);
    assert_eq!(ravager_rider(7, 0), Some(RaiderKind::Evoker));
    assert_eq!(ravager_rider(7, 1), Some(RaiderKind::Vindicator));
    assert_eq!(ravager_rider(8, 0), Some(RaiderKind::Evoker));
}

#[test]
fn m11e_ra_only_the_illagers_that_are_not_witches_or_ravagers_can_lead() {
    for kind in RaiderKind::ALL {
        assert_eq!(
            kind.can_be_leader(),
            !matches!(kind, RaiderKind::Witch | RaiderKind::Ravager),
            "{}",
            kind.name()
        );
    }
}

// --- the spawn position search --------------------------------------------------------------

/// The level as the search sees it: a village predicate, a ticking flag and a height.
struct FakeRaidWorld {
    village_all: bool,
    ticking: bool,
    surface: i32,
}

impl Default for FakeRaidWorld {
    fn default() -> Self {
        Self {
            village_all: false,
            ticking: true,
            surface: 64,
        }
    }
}

impl RaidWorld for FakeRaidWorld {
    fn is_village(&self, _pos: BlockPos) -> bool {
        self.village_all
    }

    fn is_position_entity_ticking(&self, _pos: BlockPos) -> bool {
        self.ticking
    }

    fn surface_height(&self, _x: i32, _z: i32) -> i32 {
        self.surface
    }
}

/// The block checks of the search.
#[derive(Debug, Clone, Copy)]
struct FakeChecks {
    chunks: bool,
    ravager: bool,
    snow: bool,
}

impl Default for FakeChecks {
    fn default() -> Self {
        Self {
            chunks: true,
            ravager: true,
            snow: false,
        }
    }
}

impl SpawnChecks for FakeChecks {
    fn has_chunks_at(&self, _min_x: i32, _min_z: i32, _max_x: i32, _max_z: i32) -> bool {
        self.chunks
    }

    fn ravager_spawn_ok(&self, _pos: BlockPos) -> bool {
        self.ravager
    }

    fn is_snow_below_and_air(&self, _pos: BlockPos) -> bool {
        self.snow
    }
}

const CENTER: BlockPos = BlockPos::new(0, 64, 0);

#[test]
fn m11e_ra_spawn_search_draws_the_angle_then_two_offsets_per_attempt() {
    let world = FakeRaidWorld::default();
    let checks = FakeChecks::default();
    let mut random = RecordingRandom::new(7);
    let pos = find_random_spawn_pos(&world, &checks, &mut random, CENTER, 300, 8);
    assert!(pos.is_some(), "the first attempt passes every check");
    assert_eq!(random.floats, 1, "one start angle");
    assert_eq!(random.bounds, [3, 3], "x then z on the first attempt");
}

#[test]
fn m11e_ra_spawn_search_keeps_out_of_a_village_while_seconds_remain() {
    let world = FakeRaidWorld {
        village_all: true,
        ..FakeRaidWorld::default()
    };
    let checks = FakeChecks::default();
    let mut random = RecordingRandom::new(7);
    // 300 ticks is 15 seconds: every attempt is inside the village, so none is accepted.
    assert_eq!(
        find_random_spawn_pos(&world, &checks, &mut random, CENTER, 300, 4),
        None
    );
    assert_eq!(
        random.bounds.len(),
        8,
        "two draws per attempt, no early exit"
    );

    // 140 ticks is 7 seconds: a village position is allowed.
    let mut random = RecordingRandom::new(7);
    assert!(
        find_random_spawn_pos(&world, &checks, &mut random, CENTER, 140, 4).is_some(),
        "the source accepts a village once the cooldown is 7 seconds or less"
    );
}

#[test]
fn m11e_ra_spawn_search_skips_a_height_beyond_96() {
    let world = FakeRaidWorld {
        surface: CENTER.y + 97,
        ..FakeRaidWorld::default()
    };
    let checks = FakeChecks::default();
    let mut random = RecordingRandom::new(7);
    assert_eq!(
        find_random_spawn_pos(&world, &checks, &mut random, CENTER, 300, 4),
        None
    );
}

#[test]
fn m11e_ra_spawn_search_requires_chunks_ticking_and_placement() {
    let world = FakeRaidWorld::default();
    let mut random = RecordingRandom::new(7);
    let no_chunks = FakeChecks {
        chunks: false,
        ..FakeChecks::default()
    };
    assert_eq!(
        find_random_spawn_pos(&world, &no_chunks, &mut random, CENTER, 300, 2),
        None
    );

    let not_ticking = FakeRaidWorld {
        ticking: false,
        ..FakeRaidWorld::default()
    };
    let mut random = RecordingRandom::new(7);
    assert_eq!(
        find_random_spawn_pos(
            &not_ticking,
            &FakeChecks::default(),
            &mut random,
            CENTER,
            300,
            2
        ),
        None
    );

    let no_ravager = FakeChecks {
        ravager: false,
        ..FakeChecks::default()
    };
    let mut random = RecordingRandom::new(7);
    assert_eq!(
        find_random_spawn_pos(&world, &no_ravager, &mut random, CENTER, 300, 2),
        None
    );

    // The snow alternative accepts where the ravager placement does not.
    let snow = FakeChecks {
        ravager: false,
        snow: true,
        ..FakeChecks::default()
    };
    let mut random = RecordingRandom::new(7);
    assert!(find_random_spawn_pos(&world, &snow, &mut random, CENTER, 300, 2).is_some());
}

// --- the group composition -----------------------------------------------------------------

/// One created raider's health by kind (the base max health of the source's entities).
const fn health(kind: RaiderKind) -> f32 {
    match kind {
        RaiderKind::Witch => 26.0,
        RaiderKind::Ravager => 100.0,
        RaiderKind::Vindicator | RaiderKind::Evoker | RaiderKind::Pillager => 24.0,
    }
}

/// A factory that creates every raider, numbering them in creation order.
#[derive(Default)]
struct FakeFactory {
    next: i32,
    created: Vec<RaiderKind>,
    banners: Vec<i32>,
    rides: Vec<(i32, i32)>,
}

impl RaiderFactory for FakeFactory {
    fn create(&mut self, kind: RaiderKind, _pos: BlockPos) -> Option<CreatedRaider> {
        self.next += 1;
        self.created.push(kind);
        Some(CreatedRaider {
            uuid: u128::from(self.next.cast_unsigned()),
            entity: self.next,
            health: health(kind),
            can_be_leader: kind.can_be_leader(),
        })
    }

    fn start_riding(&mut self, rider: i32, mount: i32) {
        self.rides.push((rider, mount));
    }

    fn give_leader_banner(&mut self, raider: i32) {
        self.banners.push(raider);
    }
}

/// The creation index of entity `entity` (the fake numbers them from one).
fn index_of(entity: i32) -> usize {
    usize::try_from(entity).unwrap() - 1
}

/// A host over the neutral world and checks and a fake factory.
fn wave_host<'a>(checks: &'a FakeChecks, factory: FakeFactory) -> RaidWaveHost<'a, FakeFactory> {
    RaidWaveHost::new(checks, factory)
}

#[test]
fn m11e_ra_spawn_group_gives_the_banner_to_the_first_able_raider() {
    let checks = FakeChecks::default();
    let world = FakeRaidWorld::default();
    let mut host = wave_host(&checks, FakeFactory::default());
    let mut random = LegacyRandom::new(0);
    let group = host.spawn_group(&world, 1, 1, CENTER, false, &mut random);
    let leaders: Vec<&SpawnedRaider> = group.raiders.iter().filter(|r| r.leader).collect();
    assert_eq!(leaders.len(), 1, "one leader per group");
    assert_eq!(host.factory().banners, [leaders[0].entity]);
    assert_eq!(
        leaders[0].entity, group.raiders[0].entity,
        "the first raider leads"
    );
    assert!(matches!(
        host.factory().created[0],
        RaiderKind::Vindicator | RaiderKind::Pillager
    ));
    // No ravager on wave 1: no rider.
    assert!(host.factory().rides.is_empty());
}

#[test]
fn m11e_ra_spawn_group_puts_the_normal_and_hard_riders_on_ravagers() {
    let checks = FakeChecks::default();
    let world = FakeRaidWorld::default();
    let mut host = wave_host(&checks, FakeFactory::default());
    let mut random = LegacyRandom::new(0);
    let group = host.spawn_group(&world, 1, 5, CENTER, false, &mut random);
    // Wave 5 (normal): one ravager, ridden by a pillager pushed right after it.
    let ravager = group
        .raiders
        .iter()
        .position(|r| host.factory().created[index_of(r.entity)] == RaiderKind::Ravager)
        .expect("a ravager on wave 5");
    assert_eq!(
        host.factory().created[index_of(group.raiders[ravager + 1].entity)],
        RaiderKind::Pillager
    );
    assert_eq!(
        host.factory().rides,
        [(
            group.raiders[ravager + 1].entity,
            group.raiders[ravager].entity
        )]
    );

    // Wave 7 (hard): two ravagers, an evoker then a vindicator.
    let mut host = wave_host(&checks, FakeFactory::default());
    let mut random = LegacyRandom::new(0);
    let _ = host.spawn_group(&world, 1, 7, CENTER, false, &mut random);
    let riders: Vec<RaiderKind> = host
        .factory()
        .rides
        .iter()
        .map(|&(rider, _)| host.factory().created[index_of(rider)])
        .collect();
    assert_eq!(riders, [RaiderKind::Evoker, RaiderKind::Vindicator]);
}

#[test]
fn m11e_ra_spawn_group_spawns_the_table_counts() {
    let checks = FakeChecks::default();
    let world = FakeRaidWorld::default();
    let mut host = wave_host(&checks, FakeFactory::default());
    let mut random = LegacyRandom::new(0);
    let group = host.spawn_group(&world, 1, 1, CENTER, false, &mut random);
    // Wave 1 normal: pillagers (and possibly one vindicator from the bonus draw), all at
    // their 24 health.
    let created = host.factory().created.len();
    assert!((4..=6).contains(&created));
    assert_eq!(group.raiders.len(), created);
    let total: f32 = group.raiders.iter().map(|raider| raider.health).sum();
    assert_eq!(total, 24.0 * f32::from(u16::try_from(created).unwrap()));
}

#[test]
fn m11e_ra_wave_host_keeps_the_horn_seed_draw() {
    let checks = FakeChecks::default();
    let world = FakeRaidWorld::default();
    let mut host = wave_host(&checks, FakeFactory::default());
    let mut random = LegacyRandom::new(3);
    let _ = host.spawn_group(&world, 1, 1, CENTER, false, &mut random);
    assert!(host.horns().is_empty(), "the group alone plays nothing");
    host.play_sound(1, CENTER);
    let horns = host.horns();
    assert_eq!(horns.len(), 1);
    assert_eq!((horns[0].raid, horns[0].pos), (1, CENTER));

    // The seed is the nextLong that follows the group's bonus draws on the same stream.
    let mut replay = LegacyRandom::new(3);
    for kind in RaiderKind::ALL {
        let _ = potential_bonus_spawns(kind, &mut replay, 1, 2, false);
    }
    assert_eq!(horns[0].seed, replay.next_long());
}

// --- the digest ----------------------------------------------------------------------------

/// The M11e raid digest, embedded: header comments then `<key>[#n] <hash>`.
const RAID_DIGEST: &str = include_str!("../../entity/ai/testdata/m11e_raid.digest");

/// The digest entries by key (the `#n` duplicate marker stripped): key to its hashes.
fn digest_entries() -> std::collections::BTreeMap<String, Vec<String>> {
    let mut entries: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for line in RAID_DIGEST.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, hash)) = line.rsplit_once(' ') else {
            continue;
        };
        let key = key.split_once('#').map_or(key, |(key, _)| key);
        entries
            .entry(key.to_owned())
            .or_default()
            .push(hash.to_owned());
    }
    entries
}

/// The first eight bytes of the line's SHA-256, in hex.
fn sha16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::new();
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Asserts that `line` is one of the digest's `key` entries.
fn assert_digest(key: &str, line: &str) {
    let entries = digest_entries();
    let hash = sha16(line);
    let hashes = entries
        .get(key)
        .unwrap_or_else(|| panic!("no digest entry for {key}"));
    assert!(
        hashes.contains(&hash),
        "{line:?} hashed to {hash}, expected one of {hashes:?}"
    );
}

/// `MobSupport.hx(float)`: the raw bits in hex.
fn hex_float(value: f32) -> String {
    format!("{:x}", value.to_bits())
}

#[test]
fn m11e_ra_wave_digest_headers_and_cleared_lines() {
    for (difficulty, name, omen) in [
        (1, "EASY", 1),
        (2, "NORMAL", 1),
        (3, "HARD", 1),
        (3, "HARD", 4),
    ] {
        let line = format!(
            "W waves diff={name} omen={omen} groups={} enchantOdds={}",
            num_groups(difficulty),
            hex_float(enchant_odds(omen))
        );
        assert_digest(&format!("W waves diff={name}"), &line);
    }
    assert_digest("W waves cleared", "W waves cleared alive=0");
}
