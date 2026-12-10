//! BE's bee tests: the record codec, the synched flags, the goal set and the `mobdata_d`
//! lines.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::tests::{a_line, digest, spawn_line};
use crate::hooks::SpawnReason;
use crate::world::BlockWorld;

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

fn harness() -> Harness {
    Harness::new("minecraft:bee", Vec3::new(0.5, 64.0, 0.5))
}

#[test]
fn m11d_be_nbt_round_trips_the_vanilla_keys() {
    let nbt = Compound::new()
        .with("hive_pos", Tag::IntArray(vec![1, 2, 3]))
        .with("flower_pos", Tag::IntArray(vec![-1, 64, 7]))
        .with("HasNectar", true)
        .with("HasStung", true)
        .with("TicksSincePollination", 12)
        .with("CannotEnterHiveTicks", 34)
        .with("CropsGrownSincePollination", 5)
        .with("anger_end_time", Tag::Long(99));
    let mut data = BeeData::default();
    data.load(&nbt);
    assert_eq!(data.hive_pos, Some(BlockPos::new(1, 2, 3)));
    assert_eq!(data.flower_pos, Some(BlockPos::new(-1, 64, 7)));
    assert!(data.has_nectar);
    assert!(data.has_stung);
    assert_eq!(data.ticks_without_nectar_since_exiting_hive, 12);
    assert_eq!(data.stay_out_of_hive_countdown, 34);
    assert_eq!(data.crops_grown_since_pollination, 5);
    assert_eq!(data.anger.end_time, 99);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out, nbt);
}

#[test]
fn m11d_be_nbt_defaults() {
    let mut data = BeeData::default();
    data.load(&Compound::new());
    assert_eq!(data.hive_pos, None);
    assert_eq!(data.flower_pos, None);
    assert!(!data.has_nectar);
    assert!(!data.has_stung);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(
        out.get("hive_pos"),
        None,
        "an unset position is not written"
    );
    assert_eq!(out.boolean("HasNectar"), Some(false));
    assert_eq!(out.boolean("HasStung"), Some(false));
    assert_eq!(out.int("TicksSincePollination"), Some(0));
    assert_eq!(out.int("CannotEnterHiveTicks"), Some(0));
    assert_eq!(out.int("CropsGrownSincePollination"), Some(0));
}

/// `setHasNectar(true)` resets the no-nectar counter, as vanilla's flag setter does.
#[test]
fn m11d_be_nectar_resets_the_counter() {
    let mut data = BeeData::default();
    data.ticks_without_nectar_since_exiting_hive = 50;
    data.set_has_nectar(true);
    assert_eq!(data.ticks_without_nectar_since_exiting_hive, 0);
    data.ticks_without_nectar_since_exiting_hive = 50;
    data.drop_off_nectar();
    assert_eq!(data.ticks_without_nectar_since_exiting_hive, 50);
    assert_eq!(data.crops_grown_since_pollination, 0);
    assert!(!data.has_nectar);
}

#[test]
fn m11d_be_syncs_its_metadata() {
    let h = harness();
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let mut data = BeeData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    for name in ["DATA_FLAGS_ID", "DATA_ANGER_END_TIME"] {
        assert_eq!(synched.get(index(type_id, name).unwrap()), None, "{name}");
    }
    data.rolling = true;
    data.has_stung = true;
    data.has_nectar = true;
    data.anger.end_time = 0x0102_0304_0506_0708;
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(index(type_id, "DATA_FLAGS_ID").unwrap()),
        Some(&DataValue::Byte(2 | 4 | 8))
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_ANGER_END_TIME").unwrap()),
        Some(&DataValue::Encoded(
            0x0102_0304_0506_0708_i64.to_be_bytes().to_vec()
        ))
    );
}

/// The goal set in selector order is the one the trace oracle lists.
#[test]
fn m11d_be_goal_set_matches_the_trace_oracle() {
    let h = harness();
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    let ai = mob.ai.as_deref().unwrap();
    let names = |selector: &crate::entity::ai::goal::selector::GoalSelector| {
        selector
            .goals
            .iter()
            .map(|wrapped| format!("{}:{}", wrapped.priority, wrapped.goal.java_name()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&ai.goals),
        [
            "0:BeeAttackGoal",
            "1:BeeEnterHiveGoal",
            "2:BreedGoal",
            "3:TemptGoal",
            "3:ValidateHiveGoal",
            "3:ValidateFlowerGoal",
            "4:BeePollinateGoal",
            "5:FollowParentGoal",
            "5:BeeLocateHiveGoal",
            "5:BeeGoToHiveGoal",
            "6:BeeGoToKnownFlowerGoal",
            "7:BeeGrowCropGoal",
            "8:BeeWanderGoal",
            "9:FloatGoal",
        ]
    );
    assert_eq!(
        names(&ai.targets),
        [
            "1:BeeHurtByOtherGoal",
            "2:BeeBecomeAngryTargetGoal",
            "3:ResetUniversalAngerTargetGoal",
        ]
    );
}

/// The bee's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_be_mobdata_lines_match_the_oracle() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"bee") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 19, "the A and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
