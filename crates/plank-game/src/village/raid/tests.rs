//! The raid record and store seam tests (M11e SK-W).
//!
//! These pin the lossless round trip of `Raid.MAP_CODEC` and `Raids.CODEC`: every known key is
//! read and written, unknown keys survive, absent keys take the source's defaults, and the
//! store keeps its raids.

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::super::raid::{RaidData, RaidStatus};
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
    assert_eq!((first, second), (1, 2));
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
