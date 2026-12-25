//! BJ tests: the job behaviors' memory gates, POI claims and releases, competitor and
//! yield transfers, profession events, and the work/stroll clocks and draws.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::NavRequest;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::path::path::{Path, PathNode};
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::entity::mob::kinds::villager::data::VillagerData;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

const E_SEED: i64 = 11;
const L_SEED: i64 = 22;
const G_SEED: i64 = 33;

fn harness() -> Harness {
    let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    h.world.seed_randoms(E_SEED, L_SEED, G_SEED);
    h
}

fn pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn new_memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

fn global(position: BlockPos) -> MemoryValue {
    MemoryValue::GlobalPos {
        dimension: "minecraft:overworld".to_owned(),
        pos: position,
    }
}

fn set_global(memories: &mut Memories, memory: MemoryId, position: BlockPos) {
    memories.set(memory, global(position));
}

fn path_to(target: BlockPos) -> Path {
    Path::new(
        vec![PathNode {
            x: target.x,
            y: target.y,
            z: target.z,
            ..PathNode::default()
        }],
        target,
        true,
    )
}

fn acquire_state(kind: &VillagerBehavior) -> &AcquirePoi {
    match kind {
        VillagerBehavior::AcquirePoi(state) => state,
        _ => panic!("not AcquirePoi"),
    }
}

fn acquire_state_mut(kind: &mut VillagerBehavior) -> &mut AcquirePoi {
    match kind {
        VillagerBehavior::AcquirePoi(state) => state,
        _ => panic!("not AcquirePoi"),
    }
}

fn with_villager<R>(
    h: &mut Harness,
    id: i32,
    f: impl FnOnce(&mut villager::VillagerState) -> R,
) -> R {
    let entity = h.world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    f(villager::state_mut(mob).unwrap())
}

fn profession_of(h: &Harness, id: i32) -> u32 {
    let entity = h.world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    villager::state(mob).unwrap().data.profession
}

fn set_profession_of(h: &mut Harness, id: i32, name: &str) {
    let id_of = data::profession_id(name).unwrap();
    with_villager(h, id, |state| {
        let data = state.data.with_profession(id_of);
        state.set_data(data);
    });
}

fn set_profession(h: &mut Harness, name: &str) {
    let id = h.id;
    set_profession_of(h, id, name);
}

fn set_xp_of(h: &mut Harness, id: i32, xp: i32) {
    with_villager(h, id, |state| state.xp = xp);
}

fn set_xp(h: &mut Harness, xp: i32) {
    let id = h.id;
    set_xp_of(h, id, xp);
}

/// Installs an empty brain on mob `id`, with `ids` registered.
fn install_brain(h: &mut Harness, id: i32, ids: &[MemoryId]) {
    let entity = h.world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    let mut brain = crate::entity::ai::brain::Brain::default();
    for &memory in ids {
        brain.memories.register(memory);
    }
    mob.ai.as_mut().unwrap().brain = Some(Box::new(brain));
}

fn set_other_memory(h: &mut Harness, id: i32, memory: MemoryId, value: MemoryValue) {
    let entity = h.world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    let brain = mob.ai.as_mut().unwrap().brain.as_deref_mut().unwrap();
    brain.memories.set(memory, value);
}

fn other_memory(h: &Harness, id: i32, memory: MemoryId) -> Option<MemoryValue> {
    let entity = h.world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    mob.ai
        .as_ref()
        .unwrap()
        .brain
        .as_ref()
        .unwrap()
        .memories
        .get(memory)
        .cloned()
}

/// A second villager at `at` (with its AI, standing, and no brain yet).
fn other_villager(h: &mut Harness, at: Vec3) -> i32 {
    let id = h.world.add_mob("minecraft:villager", at);
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .on_ground = true;
    h.world.seed_randoms(E_SEED, L_SEED, G_SEED);
    id
}

fn entity_events(h: &Harness) -> Vec<i8> {
    h.world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

fn entity_sounds(h: &Harness) -> Vec<u32> {
    h.world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

fn bed_state(occupied: bool) -> u16 {
    let base = plank_data::blocks::default_state("minecraft:red_bed").unwrap();
    let occupied = if occupied { "true" } else { "false" };
    plank_data::blocks::block_of_state(base)
        .unwrap()
        .state_with(&[("part", "head"), ("occupied", occupied)])
        .unwrap()
}

// =============================================================================================
// AcquirePoi
// =============================================================================

#[test]
fn m11e_bj_acquire_poi_schedules_from_level_random() {
    let mut h = harness();
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    let mut reference = h.world.context_ref().random.clone();
    let first = reference.next_int_bounded(20);
    let second = reference.next_int_bounded(20);
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert_eq!(
        acquire_state(&kind).next_scheduled_start,
        100 + i64::from(first)
    );
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 101)));
    assert_eq!(
        acquire_state(&kind).next_scheduled_start,
        100 + i64::from(first)
    );
    let due = 100 + i64::from(first);
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, due)));
    assert_eq!(
        acquire_state(&kind).next_scheduled_start,
        due + 20 + i64::from(second)
    );
}

#[test]
fn m11e_bj_acquire_poi_state_survives_across_ticks() {
    let mut h = harness();
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    // The node is the brain record's unit: its state must persist between ticks.
    let mut node = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite).node();
    assert!(!h.run(|cx| node.try_start(cx, &mut memories, 100)));
    let scheduled = match &node {
        BehaviorNode::OneShot(OneShotKind::Villager(VillagerBehavior::AcquirePoi(state))) => {
            state.next_scheduled_start
        }
        _ => panic!("not the AcquirePoi one-shot"),
    };
    assert!(scheduled > 0, "the first tick scheduled the next one");
    assert!(h.run(|cx| node.try_start(cx, &mut memories, scheduled)));
    let next = match &node {
        BehaviorNode::OneShot(OneShotKind::Villager(VillagerBehavior::AcquirePoi(state))) => {
            state.next_scheduled_start
        }
        _ => panic!("not the AcquirePoi one-shot"),
    };
    assert!(next > scheduled, "the state advanced in the same node");
}

#[test]
fn m11e_bj_acquire_poi_skips_when_memory_present() {
    let mut h = harness();
    let mut memories = new_memories(&[MemoryId::PotentialJobSite]);
    set_global(&mut memories, MemoryId::PotentialJobSite, pos(0, 64, 1));
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    // No draw at all: the accessor failed first.
    let mut reference = h.world.context_ref().random.clone();
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    let mut actual = h.world.context_ref().random.clone();
    assert_eq!(
        actual.next_int_bounded(1000),
        reference.next_int_bounded(1000)
    );
    assert_eq!(
        memories.get(MemoryId::PotentialJobSite),
        Some(&global(pos(0, 64, 1)))
    );
}

#[test]
fn m11e_bj_acquire_poi_claims_job_site_and_sets_memory() {
    let mut h = harness();
    let job = pos(0, 64, 3);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    h.nav.accept = true;
    h.nav.path = Some(path_to(job));
    let mut memories = new_memories(&[
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    h.run(|cx| kind.trigger(cx, &mut memories, 100));
    acquire_state_mut(&mut kind).next_scheduled_start = 200;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 200)));
    assert_eq!(memories.get(MemoryId::PotentialJobSite), Some(&global(job)));
    assert!(!memories.has(MemoryId::JobSite));
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(0));
    assert!(acquire_state(&kind).cache().is_empty());
    assert!(h.nav.requests.iter().any(|request| matches!(
        request,
        NavRequest::CreatePathToPositions { targets, reach } if targets == &vec![job] && *reach == 1
    )));
}

/// `VillagerProfession.acquirableJobSite`: the unemployed takes any acquirable job site, an
/// employed villager only its own profession's, and a nitwit none.
#[test]
fn potential_job_site_matches_only_the_acquirable_sites_of_the_profession() {
    let none = data::profession_id("none").unwrap();
    let farmer = data::profession_id("farmer").unwrap();
    let librarian = data::profession_id("librarian").unwrap();
    let nitwit = data::profession_id("nitwit").unwrap();
    for kind in [PoiKind::Farmer, PoiKind::Librarian, PoiKind::Armorer] {
        assert!(
            poi_matches(MemoryId::PotentialJobSite, kind, none),
            "unemployed takes any acquirable site: {kind:?}"
        );
        assert!(
            !poi_matches(MemoryId::PotentialJobSite, kind, nitwit),
            "nitwit takes none: {kind:?}"
        );
    }
    assert!(poi_matches(
        MemoryId::PotentialJobSite,
        PoiKind::Farmer,
        farmer
    ));
    assert!(!poi_matches(
        MemoryId::PotentialJobSite,
        PoiKind::Librarian,
        farmer
    ));
    assert!(poi_matches(
        MemoryId::PotentialJobSite,
        PoiKind::Librarian,
        librarian
    ));
    assert!(!poi_matches(
        MemoryId::PotentialJobSite,
        PoiKind::Farmer,
        librarian
    ));
    // The held site and the other memories keep their predicates.
    assert!(poi_matches(MemoryId::JobSite, PoiKind::Farmer, farmer));
    assert!(!poi_matches(MemoryId::JobSite, PoiKind::Librarian, farmer));
    assert!(poi_matches(
        MemoryId::JobSite,
        PoiKind::Librarian,
        librarian
    ));
    assert!(!poi_matches(MemoryId::JobSite, PoiKind::Farmer, none));
    assert!(!poi_matches(MemoryId::JobSite, PoiKind::Farmer, nitwit));
    assert!(!poi_matches(
        MemoryId::PotentialJobSite,
        PoiKind::Home,
        none
    ));
}

/// `Villager.POI_MEMORIES` (the `releasePoi` predicate) differs from the acquire predicate
/// for a potential job site: every acquirable site is releasable, whatever the profession.
#[test]
fn potential_job_site_release_matches_every_acquirable_site() {
    let farmer = data::profession_id("farmer").unwrap();
    let nitwit = data::profession_id("nitwit").unwrap();
    for profession in [farmer, nitwit] {
        assert!(poi_releasable(
            MemoryId::PotentialJobSite,
            PoiKind::Librarian,
            profession
        ));
        assert!(!poi_releasable(
            MemoryId::PotentialJobSite,
            PoiKind::Home,
            profession
        ));
    }
    assert!(poi_releasable(MemoryId::JobSite, PoiKind::Farmer, farmer));
    assert!(!poi_releasable(
        MemoryId::JobSite,
        PoiKind::Librarian,
        farmer
    ));
    assert!(!poi_releasable(
        MemoryId::JobSite,
        PoiKind::Librarian,
        nitwit
    ));
}

/// Runs one due `AcquirePoi(POTENTIAL_JOB_SITE)` for a villager of `profession` beside the
/// single free POI `kind` at `job`, and returns the harness and the memories.
fn acquire_potential_for(profession: &str, kind: PoiKind) -> (Harness, Memories, BlockPos) {
    let mut h = harness();
    let job = pos(0, 64, 3);
    h.world.poi_mut().add(job, kind);
    h.nav.accept = true;
    h.nav.path = Some(path_to(job));
    set_profession(&mut h, profession);
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    let mut acquire = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    acquire_state_mut(&mut acquire).next_scheduled_start = 100;
    assert!(h.run(|cx| acquire.trigger(cx, &mut memories, 100)));
    (h, memories, job)
}

#[test]
fn acquire_poi_nitwit_takes_no_job_site() {
    let (h, memories, job) = acquire_potential_for("nitwit", PoiKind::Librarian);
    assert!(
        !memories.has(MemoryId::PotentialJobSite),
        "a nitwit claims nothing"
    );
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(1));
}

#[test]
fn acquire_poi_employed_villager_takes_only_its_own_site() {
    let (h, memories, job) = acquire_potential_for("farmer", PoiKind::Librarian);
    assert!(
        !memories.has(MemoryId::PotentialJobSite),
        "a farmer does not take a lectern"
    );
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(1));

    let (h, memories, job) = acquire_potential_for("farmer", PoiKind::Farmer);
    assert_eq!(memories.get(MemoryId::PotentialJobSite), Some(&global(job)));
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(0));
}

#[test]
fn acquire_poi_unemployed_villager_takes_any_job_site() {
    let (h, memories, job) = acquire_potential_for("none", PoiKind::Librarian);
    assert_eq!(memories.get(MemoryId::PotentialJobSite), Some(&global(job)));
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(0));
}

/// `ValidateNearbyPoi(POTENTIAL_JOB_SITE)`: a potential site that is not one of the
/// profession's acquirable sites (a farmer's memory of a lectern) is erased.
#[test]
fn validate_potential_job_site_erases_a_site_outside_the_profession() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Librarian);
    set_profession(&mut h, "farmer");
    let mut memories = new_memories(&[MemoryId::PotentialJobSite]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    let mut kind = VillagerBehavior::ValidateNearbyPoi(MemoryId::PotentialJobSite);
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(
        !memories.has(MemoryId::PotentialJobSite),
        "a lectern is not a farmer's potential job site"
    );
}

#[test]
fn m11e_bj_acquire_poi_needs_an_adult() {
    let mut h = harness();
    let job = pos(0, 64, 3);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    h.nav.accept = true;
    h.nav.path = Some(path_to(job));
    let id = h.id;
    let entity = h.world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    mob.mob.ageable.as_mut().unwrap().age = -24000;
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert_eq!(acquire_state(&kind).next_scheduled_start, 0, "no draw");
}

#[test]
fn m11e_bj_acquire_poi_retry_cache_backs_off() {
    let mut h = harness();
    let job = pos(0, 64, 3);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    h.nav.accept = false;
    h.nav.path = None;
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    acquire_state_mut(&mut kind).next_scheduled_start = 100;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert_eq!(acquire_state(&kind).cache().len(), 1);
    let retry_at = acquire_state(&kind).cache.entries[0].next_attempt();
    let path_requests = |h: &Harness| {
        h.nav
            .requests
            .iter()
            .filter(|request| matches!(request, NavRequest::CreatePathToPositions { .. }))
            .count()
    };
    assert_eq!(path_requests(&h), 1);
    // Before the retry delay the cached position is filtered out: no path search.
    acquire_state_mut(&mut kind).next_scheduled_start = 101;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 101)));
    assert_eq!(path_requests(&h), 1);
    // Due again: the marker is attempted (drawing L.nextInt(40)) and the search runs.
    acquire_state_mut(&mut kind).next_scheduled_start = retry_at;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, retry_at)));
    assert_eq!(path_requests(&h), 2);
    assert_eq!(
        acquire_state(&kind).cache().len(),
        1,
        "the marker stays one"
    );
}

#[test]
fn m11e_bj_acquire_poi_stuck_delay() {
    let mut h = harness();
    h.nav.stuck = true;
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    h.run(|cx| kind.trigger(cx, &mut memories, 100));
    // The first run already consumed one draw: the reference's next one is the second.
    let mut reference = h.world.context_ref().random.clone();
    let second = reference.next_int_bounded(20);
    acquire_state_mut(&mut kind).next_scheduled_start = 100;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert_eq!(
        acquire_state(&kind).next_scheduled_start,
        100 + 20 + i64::from(second) + 200
    );
}

#[test]
fn m11e_bj_acquire_home_validates_bed_and_events() {
    let mut h = harness();
    let bed = pos(0, 64, 3);
    h.world.put(bed, bed_state(false));
    h.world.poi_mut().add(bed, PoiKind::Home);
    h.nav.accept = true;
    h.nav.path = Some(path_to(bed));
    let mut memories = new_memories(&[MemoryId::Home]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::Home);
    acquire_state_mut(&mut kind).next_scheduled_start = 100;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert_eq!(memories.get(MemoryId::Home), Some(&global(bed)));
    assert_eq!(entity_events(&h), vec![14]);

    // An occupied bed is not a valid home: no ticket, no memory.
    let occupied = pos(0, 64, 6);
    h.world.put(occupied, bed_state(true));
    h.world.poi_mut().add(occupied, PoiKind::Home);
    h.nav.path = Some(path_to(occupied));
    let mut memories = new_memories(&[MemoryId::Home]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::Home);
    acquire_state_mut(&mut kind).next_scheduled_start = 100;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert!(!memories.has(MemoryId::Home));
    assert_eq!(h.world.poi().unwrap().free_tickets(occupied), Some(1));
}

#[test]
fn m11e_bj_acquire_meeting_point_is_adult_only_and_events() {
    let mut h = harness();
    let bell = pos(0, 64, 3);
    h.world.poi_mut().add(bell, PoiKind::Meeting);
    h.nav.accept = true;
    h.nav.path = Some(path_to(bell));
    let mut memories = new_memories(&[MemoryId::MeetingPoint]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::MeetingPoint);
    acquire_state_mut(&mut kind).next_scheduled_start = 100;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    assert_eq!(memories.get(MemoryId::MeetingPoint), Some(&global(bell)));
    assert_eq!(entity_events(&h), vec![14]);
    assert_eq!(h.world.poi().unwrap().free_tickets(bell), Some(31));
}

#[test]
fn m11e_bj_acquire_without_poi_manager_only_schedules() {
    let mut h = harness();
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    let mut kind = VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite);
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 100)));
    acquire_state_mut(&mut kind).next_scheduled_start = 200;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 200)));
    assert!(!memories.has(MemoryId::PotentialJobSite));
}

// =============================================================================================
// ValidateNearbyPoi
// =============================================================================================

#[test]
fn m11e_bj_validate_nearby_poi_keeps_and_erases() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    set_profession(&mut h, "farmer");
    let mut memories = new_memories(&[MemoryId::JobSite]);
    set_global(&mut memories, MemoryId::JobSite, job);
    let mut kind = VillagerBehavior::ValidateNearbyPoi(MemoryId::JobSite);
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::JobSite), "a loaded POI keeps it");

    // More than 16 blocks away: the behavior refuses and keeps the memory.
    set_global(&mut memories, MemoryId::JobSite, pos(0, 64, 30));
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::JobSite));

    // Within range but no record: the memory is erased.
    set_global(&mut memories, MemoryId::JobSite, pos(1, 64, 1));
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::JobSite));
}

/// A villager next to the chunk border validates a claimed place in the next chunk, whose
/// records are not loaded: the memory stays (vanilla reads the record from disk at once). Then
/// the records are there with the ticket taken, and later the place is gone.
fn validate_across_unloaded_records(memory: MemoryId, kind: PoiKind, profession: &str) {
    use crate::village::poi::{PoiRecord, PoiSection, PoiSectionData};

    let mut h = Harness::new("minecraft:villager", Vec3::new(12.5, 64.0, 0.5));
    h.world.seed_randoms(E_SEED, L_SEED, G_SEED);
    set_profession(&mut h, profession);
    let place = pos(17, 64, 0);
    if memory == MemoryId::Home {
        h.world.put(place, bed_state(false));
    }
    // The index exists and knows the villager's own chunk only.
    h.world.poi_mut().add(pos(1, 64, 1), PoiKind::Meeting);
    let mut memories = new_memories(&[memory]);
    set_global(&mut memories, memory, place);
    let mut validate = VillagerBehavior::ValidateNearbyPoi(memory);

    h.run(|cx| validate.trigger(cx, &mut memories, 0));
    let while_unloaded = memories.has(memory);

    // The stored records arrive: one ticket is taken.
    let taken = kind.max_tickets() - 1;
    let stored = PoiSectionData {
        valid: true,
        records: vec![PoiRecord::restored(place, kind, taken)],
    };
    h.world
        .poi_mut()
        .insert_section(place.section(), PoiSection::unpack(stored));
    set_global(&mut memories, memory, place);
    h.run(|cx| validate.trigger(cx, &mut memories, 0));
    let while_loaded = memories.has(memory);
    let free = h.world.poi().unwrap().free_tickets(place);

    h.world.poi_mut().remove(place);
    h.run(|cx| validate.trigger(cx, &mut memories, 0));
    assert_eq!(
        (while_unloaded, while_loaded, free, memories.has(memory)),
        (true, true, Some(taken), false),
        "{memory:?}: memory while not loaded, memory and free tickets while loaded, memory \
         after the place is gone"
    );
}

#[test]
fn a_job_site_in_a_chunk_without_loaded_records_is_kept() {
    validate_across_unloaded_records(MemoryId::JobSite, PoiKind::Farmer, "farmer");
}

#[test]
fn a_home_in_a_chunk_without_loaded_records_is_kept() {
    validate_across_unloaded_records(MemoryId::Home, PoiKind::Home, "farmer");
}

#[test]
fn a_meeting_point_in_a_chunk_without_loaded_records_is_kept() {
    validate_across_unloaded_records(MemoryId::MeetingPoint, PoiKind::Meeting, "farmer");
}

#[test]
fn m11e_bj_validate_nearby_poi_other_dimension_refused() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    set_profession(&mut h, "farmer");
    let mut memories = new_memories(&[MemoryId::JobSite]);
    memories.set(
        MemoryId::JobSite,
        MemoryValue::GlobalPos {
            dimension: "minecraft:the_nether".to_owned(),
            pos: job,
        },
    );
    let mut kind = VillagerBehavior::ValidateNearbyPoi(MemoryId::JobSite);
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(
        memories.has(MemoryId::JobSite),
        "another dimension keeps it"
    );
}

#[test]
fn m11e_bj_validate_nearby_poi_releases_occupied_bed() {
    let mut h = harness();
    let bed = pos(0, 64, 2);
    h.world.put(bed, bed_state(true));
    h.world.poi_mut().add(bed, PoiKind::Home);
    assert!(
        h.world
            .poi_mut()
            .take(|kind| kind == PoiKind::Home, |_, _| true, bed, 1, 1)
            .is_some()
    );
    assert_eq!(h.world.poi().unwrap().free_tickets(bed), Some(0));
    let mut memories = new_memories(&[MemoryId::Home]);
    set_global(&mut memories, MemoryId::Home, bed);
    let mut kind = VillagerBehavior::ValidateNearbyPoi(MemoryId::Home);
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::Home));
    assert_eq!(h.world.poi().unwrap().free_tickets(bed), Some(1));
}

#[test]
fn validate_nearby_poi_keeps_the_ticket_of_a_bed_slept_in_by_a_villager() {
    let mut h = harness();
    let bed = pos(0, 64, 2);
    h.world.put(bed, bed_state(true));
    h.world.poi_mut().add(bed, PoiKind::Home);
    assert!(
        h.world
            .poi_mut()
            .take(|kind| kind == PoiKind::Home, |_, _| true, bed, 1, 1)
            .is_some()
    );
    // Another villager lies in the bed: it owns the claim.
    let sleeper = other_villager(&mut h, Vec3::new(0.5, 64.6875, 2.5));
    let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(sleeper).unwrap().kind
    else {
        panic!("not a mob");
    };
    mob.mob.sleeping_pos = Some(bed);
    let mut memories = new_memories(&[MemoryId::Home]);
    set_global(&mut memories, MemoryId::Home, bed);
    let mut kind = VillagerBehavior::ValidateNearbyPoi(MemoryId::Home);
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::Home), "the memory is dropped");
    assert_eq!(
        h.world.poi().unwrap().free_tickets(bed),
        Some(0),
        "the sleeper keeps the ticket, nobody else can claim the bed"
    );
}

// =============================================================================================
// PoiCompetitorScan
// =============================================================================================

#[test]
fn m11e_bj_poi_competitor_scan_lower_xp_loses() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Librarian);
    set_profession(&mut h, "librarian");
    set_xp(&mut h, 5);
    let other = other_villager(&mut h, Vec3::new(2.5, 64.0, 0.5));
    set_profession_of(&mut h, other, "librarian");
    set_xp_of(&mut h, other, 10);
    install_brain(
        &mut h,
        other,
        &[
            MemoryId::JobSite,
            MemoryId::PotentialJobSite,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    );
    set_other_memory(&mut h, other, MemoryId::JobSite, global(job));
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::NearestLivingEntities]);
    set_global(&mut memories, MemoryId::JobSite, job);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(other)]),
    );
    let mut kind = VillagerBehavior::PoiCompetitorScan;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::JobSite), "the lower XP loses");
    assert_eq!(
        other_memory(&h, other, MemoryId::JobSite),
        Some(global(job)),
        "the higher XP keeps it"
    );
    // The source does not release the ticket.
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(1));
}

#[test]
fn m11e_bj_poi_competitor_scan_higher_xp_keeps() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Librarian);
    set_profession(&mut h, "librarian");
    set_xp(&mut h, 10);
    let other = other_villager(&mut h, Vec3::new(2.5, 64.0, 0.5));
    set_profession_of(&mut h, other, "librarian");
    set_xp_of(&mut h, other, 5);
    install_brain(
        &mut h,
        other,
        &[
            MemoryId::JobSite,
            MemoryId::PotentialJobSite,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    );
    set_other_memory(&mut h, other, MemoryId::JobSite, global(job));
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::NearestLivingEntities]);
    set_global(&mut memories, MemoryId::JobSite, job);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(other)]),
    );
    let mut kind = VillagerBehavior::PoiCompetitorScan;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::JobSite));
    assert!(other_memory(&h, other, MemoryId::JobSite).is_none());
}

#[test]
fn m11e_bj_poi_competitor_scan_skips_other_professions() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Librarian);
    set_profession(&mut h, "librarian");
    set_xp(&mut h, 5);
    let other = other_villager(&mut h, Vec3::new(2.5, 64.0, 0.5));
    set_profession_of(&mut h, other, "farmer");
    set_xp_of(&mut h, other, 100);
    install_brain(
        &mut h,
        other,
        &[
            MemoryId::JobSite,
            MemoryId::PotentialJobSite,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    );
    set_other_memory(&mut h, other, MemoryId::JobSite, global(job));
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::NearestLivingEntities]);
    set_global(&mut memories, MemoryId::JobSite, job);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(other)]),
    );
    let mut kind = VillagerBehavior::PoiCompetitorScan;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::JobSite), "a farmer does not compete");
}

// =============================================================================================
// YieldJobSite
// =============================================================================================

#[test]
fn m11e_bj_yield_job_site_clears_own_memories() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    let other = other_villager(&mut h, Vec3::new(2.5, 64.0, 0.5));
    install_brain(
        &mut h,
        other,
        &[
            MemoryId::JobSite,
            MemoryId::PotentialJobSite,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    );
    set_other_memory(&mut h, other, MemoryId::JobSite, global(job));
    set_profession_of(&mut h, other, "farmer");
    let mut memories = new_memories(&[
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::NearestLivingEntities,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(other)]),
    );
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(job),
            speed: 0.5,
            close_enough: 1,
        }),
    );
    let mut kind = VillagerBehavior::YieldJobSite;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::PotentialJobSite));
    assert!(!memories.has(MemoryId::WalkTarget));
    assert!(!memories.has(MemoryId::LookTarget));
    // The other already holds the site: it gets no potential job site.
    assert!(other_memory(&h, other, MemoryId::PotentialJobSite).is_none());
}

#[test]
fn m11e_bj_yield_job_site_transfers_to_unemployed() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    let other = other_villager(&mut h, Vec3::new(1.5, 64.0, 0.5));
    install_brain(
        &mut h,
        other,
        &[
            MemoryId::JobSite,
            MemoryId::PotentialJobSite,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    );
    set_profession_of(&mut h, other, "farmer");
    // A floor so the other villager can path to the POI.
    for x in -2..=4 {
        for z in -2..=4 {
            h.world.put(
                pos(x, 63, z),
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
        }
    }
    let mut memories = new_memories(&[
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::NearestLivingEntities,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(other)]),
    );
    let mut kind = VillagerBehavior::YieldJobSite;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::PotentialJobSite));
    assert_eq!(
        other_memory(&h, other, MemoryId::PotentialJobSite),
        Some(global(job))
    );
    assert!(matches!(
        other_memory(&h, other, MemoryId::WalkTarget),
        Some(MemoryValue::WalkTarget(_))
    ));
}

#[test]
fn m11e_bj_yield_job_site_requires_unemployed_adult() {
    let mut h = harness();
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    let other = other_villager(&mut h, Vec3::new(2.5, 64.0, 0.5));
    install_brain(
        &mut h,
        other,
        &[
            MemoryId::JobSite,
            MemoryId::PotentialJobSite,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    );
    set_other_memory(&mut h, other, MemoryId::JobSite, global(job));
    let mut memories = new_memories(&[
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::NearestLivingEntities,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(other)]),
    );
    set_profession(&mut h, "farmer");
    let mut kind = VillagerBehavior::YieldJobSite;
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(
        memories.has(MemoryId::PotentialJobSite),
        "an employed villager keeps it"
    );
}

// =============================================================================================
// AssignProfessionFromJobSite and ResetProfession
// =============================================================================================

fn assign_setup(h: &mut Harness) -> (BlockPos, Memories) {
    let job = pos(1, 64, 0);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    (job, memories)
}

#[test]
fn m11e_bj_assign_profession_from_job_site() {
    let mut h = harness();
    let (job, mut memories) = assign_setup(&mut h);
    let mut kind = VillagerBehavior::AssignProfessionFromJobSite;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(!memories.has(MemoryId::PotentialJobSite));
    assert_eq!(memories.get(MemoryId::JobSite), Some(&global(job)));
    assert_eq!(entity_events(&h), vec![14]);
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("farmer").unwrap()
    );
}

#[test]
fn m11e_bj_assign_profession_needs_two_blocks() {
    let mut h = harness();
    let job = pos(4, 64, 0);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::PotentialJobSite]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    let mut kind = VillagerBehavior::AssignProfessionFromJobSite;
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::PotentialJobSite));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("none").unwrap()
    );
}

#[test]
fn m11e_bj_assign_profession_career_hook() {
    let hooks = Arc::new(RecordingHooks::new());
    let mut h = harness();
    h.world.context().hooks = hooks.clone();
    let (_, mut memories) = assign_setup(&mut h);
    hooks.answer(HookId::VillagerCareerChange, Answer::Cancel);
    let mut kind = VillagerBehavior::AssignProfessionFromJobSite;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("none").unwrap()
    );
    assert_eq!(hooks.calls_of(HookId::VillagerCareerChange).len(), 1);

    // A modified profession replaces the source's pick.
    let (_, mut memories) = assign_setup(&mut h);
    let librarian = i32::try_from(data::profession_id("librarian").unwrap()).unwrap();
    hooks.answer(HookId::VillagerCareerChange, Answer::Int(librarian));
    let mut kind = VillagerBehavior::AssignProfessionFromJobSite;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("librarian").unwrap()
    );
}

#[test]
fn m11e_bj_reset_profession() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    let mut memories = new_memories(&[MemoryId::JobSite]);
    let mut kind = VillagerBehavior::ResetProfession;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("none").unwrap()
    );
}

#[test]
fn m11e_bj_reset_profession_keeps_xp_and_cancels() {
    let hooks = Arc::new(RecordingHooks::new());
    let mut h = harness();
    h.world.context().hooks = hooks.clone();
    set_profession(&mut h, "farmer");
    set_xp(&mut h, 10);
    let mut memories = new_memories(&[MemoryId::JobSite]);
    let mut kind = VillagerBehavior::ResetProfession;
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("farmer").unwrap()
    );

    set_xp(&mut h, 0);
    hooks.answer(HookId::VillagerCareerChange, Answer::Cancel);
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("farmer").unwrap()
    );
}

#[test]
fn m11e_bj_a_profession_change_rebuilds_the_brain() {
    use crate::entity::ai::brain::Brain;
    use crate::entity::ai::brain::activity::Activity;
    use crate::entity::ai::brain::villager::{ADULT_SCHEDULE, neutral_spec};

    let mut h = harness();
    let (_job, mut memories) = assign_setup(&mut h);
    let mut kind = VillagerBehavior::AssignProfessionFromJobSite;
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 0)));
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("farmer").unwrap()
    );

    // A brain built for the old profession: the next AI step rebuilds it as the farmer's.
    let mut brain = Brain::new(&neutral_spec(false), &mut JavaRandom::new(0));
    brain.set_schedule(ADULT_SCHEDULE);
    h.run(|cx| {
        if villager::refresh_needed(cx.mob, &brain) {
            brain.stop_all(cx);
            villager::refresh_brain(cx.mob, &mut brain);
        }
    });
    assert!(
        brain.has_behavior(Activity::Work, &VillagerBehavior::WORK_AT_COMPOSTER.node()),
        "the farmer's work package after the profession change"
    );
}

// =============================================================================================
// GoToPotentialJobSite
// =============================================================================================

#[test]
fn m11e_bj_go_to_potential_job_site_walks_and_releases() {
    let mut h = harness();
    let own = h.id;
    let job = pos(0, 64, 2);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    assert!(
        h.world
            .poi_mut()
            .take(PoiKind::is_job_site, |_, _| true, job, 1, own)
            .is_some()
    );
    let mut memories = new_memories(&[
        MemoryId::PotentialJobSite,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    let mut kind = VillagerBehavior::GoToPotentialJobSite;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)));
    assert!(h.run(|cx| kind.can_still_use(cx, &mut memories, 0)));
    h.run(|cx| kind.tick(cx, &mut memories, 0));
    assert_eq!(
        memories.get(MemoryId::WalkTarget),
        Some(&MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(job),
            speed: 0.5,
            close_enough: 1,
        }))
    );
    assert_eq!(
        memories.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Block(job)))
    );
    h.run(|cx| kind.stop(cx, &mut memories, 0));
    assert!(!memories.has(MemoryId::PotentialJobSite));
    assert_eq!(h.world.poi().unwrap().free_tickets(job), Some(1));
}

/// The walk to a potential job site starts in idle, work and play only (or before any
/// activity is active): not while resting, meeting, panicking or in a raid.
#[test]
fn a_villager_walks_to_a_potential_job_site_only_in_idle_work_and_play() {
    use crate::entity::ai::brain::activity::Activity;

    let mut h = harness();
    let mut memories = new_memories(&[MemoryId::PotentialJobSite]);
    set_global(&mut memories, MemoryId::PotentialJobSite, pos(0, 64, 2));
    let mut kind = VillagerBehavior::GoToPotentialJobSite;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)), "none");
    for (activity, starts) in [
        (Activity::Idle, true),
        (Activity::Work, true),
        (Activity::Play, true),
        (Activity::Rest, false),
        (Activity::Meet, false),
        (Activity::Panic, false),
        (Activity::PreRaid, false),
        (Activity::Raid, false),
        (Activity::Hide, false),
    ] {
        memories.set_active_activities(Activity::Core.bit() | activity.bit());
        assert_eq!(
            h.run(|cx| kind.check_extra(cx, &mut memories)),
            starts,
            "{activity:?}"
        );
    }
}

/// The job site's chunk is not loaded when the villager gives up: the application is asked to
/// free the ticket.
#[test]
fn giving_up_a_job_site_that_is_not_loaded_still_releases_it() {
    let mut h = harness();
    let _ = h.world.poi_mut();
    let job = pos(40, 64, 2);
    let mut memories = new_memories(&[MemoryId::PotentialJobSite]);
    set_global(&mut memories, MemoryId::PotentialJobSite, job);
    let mut kind = VillagerBehavior::GoToPotentialJobSite;
    h.run(|cx| kind.stop(cx, &mut memories, 0));
    assert!(!memories.has(MemoryId::PotentialJobSite));
    let asked = h
        .world
        .context()
        .events
        .entities
        .events()
        .iter()
        .any(|event| {
            matches!(event, crate::entity::events::EntityEvent::ReleasePoi { claim, .. }
            if claim.pos == job && claim.memory == MemoryId::PotentialJobSite)
        });
    assert!(asked);
}

// =============================================================================================
// WorkAtPoi
// =============================================================================================

/// A work-at-POI kind whose job site is at `job`, with a farmer profession.
fn work_setup(h: &mut Harness, job: BlockPos) -> (VillagerBehavior, Memories) {
    set_profession(h, "farmer");
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::LookTarget]);
    set_global(&mut memories, MemoryId::JobSite, job);
    (VillagerBehavior::work_at_poi(), memories)
}

#[test]
fn m11e_bj_work_at_poi_cooldown_and_distance() {
    let mut h = harness();
    let (mut kind, mut memories) = work_setup(&mut h, pos(0, 64, 0));
    // Cooldown: no draw, no start.
    let l_before = h.world.context_ref().random.clone();
    assert!(!h.run(|cx| kind.check_extra(cx, &mut memories)));
    let mut reference = h.world.context_ref().random.clone();
    assert_eq!(
        reference.next_int_bounded(1000),
        l_before.clone().next_int_bounded(1000)
    );

    // After the cooldown the one-in-two roll runs; loop until it passes.
    let mut now = 300;
    let mut started = false;
    for _ in 0..64 {
        h.world.set_game_time(now);
        if h.run(|cx| kind.check_extra(cx, &mut memories)) {
            started = true;
            break;
        }
        now += 300;
    }
    assert!(started);
    let VillagerBehavior::WorkAtPoi(work_at_poi) = &kind else {
        panic!()
    };
    assert_eq!(work_at_poi.last_check(), now);

    // Too far from the job site: the roll may pass but the distance fails.
    let far = pos(0, 64, 10);
    set_global(&mut memories, MemoryId::JobSite, far);
    let mut kind = VillagerBehavior::work_at_poi();
    let mut passed = false;
    for _ in 0..64 {
        h.world.set_game_time(now);
        if h.run(|cx| kind.check_extra(cx, &mut memories)) {
            passed = true;
            break;
        }
        now += 300;
    }
    assert!(!passed, "10 blocks away never starts");
}

#[test]
fn m11e_bj_work_at_poi_starts_and_restocks() {
    let mut h = harness();
    let job = pos(0, 64, 0);
    let (mut kind, mut memories) = work_setup(&mut h, job);
    // One offer with a used trade.
    let wheat = plank_items::ItemId::from_name("minecraft:wheat").unwrap();
    let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
    let mut offers = MerchantOffers::new();
    offers.push(crate::village::offers::Offer::new(
        crate::village::offers::ItemCost::simple(wheat, 1),
        None,
        plank_items::ItemStack::new(bread, 1, plank_items::ComponentPatch::EMPTY),
        4,
        1,
        0.0,
    ));
    offers.offers_mut().next().unwrap().uses = 1;
    let own = h.id;
    with_villager(&mut h, own, |state| state.offers = Some(offers));

    let e_before = h.world.context_ref().entity_random.clone();
    let now = 400;
    h.world.set_game_time(now);
    h.run(|cx| kind.start(cx, &mut memories, now));
    // The villager's brain registers no `last_worked_at_poi`, so the set is ignored.
    assert_eq!(memories.long(MemoryId::LastWorkedAtPoi), None);
    assert_eq!(
        memories.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Block(job)))
    );
    // The work sound drew the voice pitch (two nextFloat of E).
    let mut reference = e_before;
    let _ = reference.next_float();
    let _ = reference.next_float();
    let mut actual = h.world.context_ref().entity_random.clone();
    assert_eq!(actual.next_int(1000), reference.next_int(1000));
    let farmer_sound = sounds::sound_id("minecraft:entity.villager.work_farmer").unwrap();
    assert_eq!(entity_sounds(&h), vec![farmer_sound]);
    // The offer was restocked and the restock clock counted it.
    let own = h.id;
    with_villager(&mut h, own, |state| {
        assert_eq!(
            state.offers.as_ref().unwrap().offers().next().unwrap().uses,
            0
        );
        assert_eq!(state.restocks_today, 1);
        assert_eq!(state.last_restock, now);
    });
    assert!(h.run(|cx| kind.can_still_use(cx, &mut memories, now)));
}

/// `catchUpDemand` (T1): a new day with one missed restock resets the uses once and runs
/// the demand update once, so an idle villager's raised demand falls by `maxUses` even
/// though no offer needs a restock.
#[test]
fn m11e_bj_new_day_catches_up_demand_for_an_idle_villager() {
    let mut h = harness();
    let job = pos(0, 64, 0);
    let (mut kind, mut memories) = work_setup(&mut h, job);
    let wheat = plank_items::ItemId::from_name("minecraft:wheat").unwrap();
    let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
    let mut offers = MerchantOffers::new();
    offers.push(crate::village::offers::Offer::new(
        crate::village::offers::ItemCost::simple(wheat, 1),
        None,
        plank_items::ItemStack::new(bread, 1, plank_items::ComponentPatch::EMPTY),
        4,
        1,
        0.0,
    ));
    // Yesterday: one restock, then trading raised the demand; idle since (no uses left).
    let offer = offers.offers_mut().next().unwrap();
    offer.uses = 0;
    offer.demand = 4;
    let own = h.id;
    with_villager(&mut h, own, |state| {
        state.offers = Some(offers);
        state.restocks_today = 1;
        state.last_restock = 0;
    });

    let now = 13_000; // past the half day since the last restock: a new day
    h.world.set_game_time(now);
    h.run(|cx| kind.start(cx, &mut memories, now));
    let own = h.id;
    with_villager(&mut h, own, |state| {
        let offer = state.offers.as_ref().unwrap().offers().next().unwrap();
        assert_eq!(offer.demand, 0, "one missed update: demand -= maxUses");
        assert_eq!(offer.uses, 0);
        assert_eq!(state.restocks_today, 0, "the new day reset the count");
    });
}

/// `catchUpDemand` with two missed restocks: the uses reset happens once (before the
/// demand updates), then the demand update runs twice.
#[test]
fn m11e_bj_new_day_catches_up_two_missed_restocks() {
    let mut h = harness();
    let job = pos(0, 64, 0);
    let (mut kind, mut memories) = work_setup(&mut h, job);
    let wheat = plank_items::ItemId::from_name("minecraft:wheat").unwrap();
    let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
    let mut offers = MerchantOffers::new();
    offers.push(crate::village::offers::Offer::new(
        crate::village::offers::ItemCost::simple(wheat, 1),
        None,
        plank_items::ItemStack::new(bread, 1, plank_items::ComponentPatch::EMPTY),
        4,
        1,
        0.0,
    ));
    // No restock yesterday and leftover uses: demand 8, uses 3 of 4.
    let offer = offers.offers_mut().next().unwrap();
    offer.uses = 3;
    offer.demand = 8;
    let own = h.id;
    with_villager(&mut h, own, |state| {
        state.offers = Some(offers);
        state.restocks_today = 0;
        state.last_restock = 0;
    });

    let now = 13_000;
    h.world.set_game_time(now);
    h.run(|cx| kind.start(cx, &mut memories, now));
    let own = h.id;
    with_villager(&mut h, own, |state| {
        let offer = state.offers.as_ref().unwrap().offers().next().unwrap();
        assert_eq!(offer.uses, 0, "the missed restocks reset the uses once");
        assert_eq!(offer.demand, 0, "two missed updates: demand -= 2 * maxUses");
        assert_eq!(
            state.restocks_today, 0,
            "no restock was needed after the catch-up"
        );
    });
}

/// The generated offers of the villager in `h`, as comparable tuples.
fn generated_offer_tuples(h: &Harness) -> Vec<(String, i32, String, i32, i32, i32)> {
    let own = h.id;
    let entity = h.world.context_ref().entities.get(own).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    villager::state(mob)
        .unwrap()
        .offers
        .as_ref()
        .unwrap()
        .offers()
        .map(|offer| {
            (
                offer.base_cost_a.item.name().to_owned(),
                offer.base_cost_a.count,
                offer.result.item().name().to_owned(),
                offer.result.count(),
                offer.max_uses,
                offer.xp,
            )
        })
        .collect()
}

/// T2: offers built by the brain draw from the trade set's random sequence, like the
/// application path — never from the shared entity random. Two villagers with different
/// entity-random seeds but the same sequence seed build the same offers, and the entity
/// random advances only by the work sound's voice pitch.
#[test]
fn m11e_bj_work_at_poi_offers_draw_from_the_trade_sequence() {
    let run = |entity_seed| {
        let mut h = harness();
        h.world.seed_randoms(entity_seed, L_SEED, G_SEED);
        h.world.context().loot_sequences = crate::loot::random::RandomSequences::new(4242);
        let job = pos(0, 64, 0);
        let (mut kind, mut memories) = work_setup(&mut h, job);
        let e_before = h.world.context_ref().entity_random.clone();
        h.world.set_game_time(400);
        h.run(|cx| kind.start(cx, &mut memories, 400));
        // Only the work sound's two pitch floats came from the entity random.
        let mut expected_e = e_before;
        let _ = expected_e.next_float();
        let _ = expected_e.next_float();
        let mut actual_e = h.world.context_ref().entity_random.clone();
        assert_eq!(
            actual_e.next_int(1000),
            expected_e.next_int(1000),
            "offer generation must not draw from the entity random"
        );
        generated_offer_tuples(&h)
    };
    let first = run(11);
    let second = run(777);
    assert!(!first.is_empty(), "the farmer trade set generated offers");
    assert_eq!(
        first, second,
        "same sequence seed, same offers, any entity seed"
    );
}

/// T2 (lazy part): `getOffers` inside `needsToRestock` only runs when restocking is
/// allowed — a villager at two restocks inside the cooldown keeps no offer list at work.
#[test]
fn m11e_bj_work_at_poi_does_not_generate_offers_when_restock_not_allowed() {
    let mut h = harness();
    let job = pos(0, 64, 0);
    let (mut kind, mut memories) = work_setup(&mut h, job);
    let own = h.id;
    with_villager(&mut h, own, |state| {
        state.offers = None;
        state.restocks_today = 2;
        state.last_restock = 5000;
    });
    h.world.set_game_time(5000);
    h.run(|cx| kind.start(cx, &mut memories, 5000));
    let own = h.id;
    with_villager(&mut h, own, |state| {
        assert!(
            state.offers.is_none(),
            "no generation while allowedToRestock is false"
        );
    });
}

/// T3: the TRADE reputation event runs `onReputationEventFrom`'s tail — for the trading
/// player it refreshes the special prices (here: reputation 100 + the trade's 2 trading
/// gossip at multiplier 0.2 discounts 20).
#[test]
fn trade_reputation_event_updates_special_prices() {
    let mut h = harness();
    // The port player's UUID is its entity id (900), as `MemoryPlayers::add` assigns.
    let facts = crate::world::PlayerFacts::standing(900, Vec3::new(1.0, 64.0, 0.5));
    h.world.add_player(facts);
    let mut players = crate::world::memory::MemoryPlayers::new();
    players.add(facts);
    let wheat = plank_items::ItemId::from_name("minecraft:wheat").unwrap();
    let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
    let mut offers = MerchantOffers::new();
    offers.push(crate::village::offers::Offer::new(
        crate::village::offers::ItemCost::simple(wheat, 1),
        None,
        plank_items::ItemStack::new(bread, 1, plank_items::ComponentPatch::EMPTY),
        4,
        1,
        0.2,
    ));
    let own = h.id;
    with_villager(&mut h, own, |state| {
        state.offers = Some(offers);
        state.trading_player = Some(900);
        state.last_traded_player = Some(900);
        state
            .gossips
            .add(900, crate::village::gossip::GossipType::MajorPositive, 20);
    });
    let mut mob = crate::entity::mob::MobCtx {
        world: &mut h.world,
        players: &mut players,
        id: own,
    };
    let mut cx = crate::entity::ai::AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    crate::entity::mob::kinds::villager::custom_server_ai_step(&mut cx, None);
    let own = h.id;
    with_villager(&mut h, own, |state| {
        let offer = state.offers.as_ref().unwrap().offers().next().unwrap();
        assert_eq!(
            offer.special_price_diff, -20,
            "floor(102 * 0.2) after the TRADE gossip"
        );
    });
}

/// T4b: the restock new day reads the overworld day clock (day time), not game time —
/// sleeping (or `/time set`) advances the period without the half day of game ticks.
#[test]
fn m11e_bj_new_day_follows_the_overworld_clock_not_game_time() {
    let mut h = harness();
    let job = pos(0, 64, 0);
    let (mut kind, mut memories) = work_setup(&mut h, job);
    let wheat = plank_items::ItemId::from_name("minecraft:wheat").unwrap();
    let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
    let mut offers = MerchantOffers::new();
    offers.push(crate::village::offers::Offer::new(
        crate::village::offers::ItemCost::simple(wheat, 1),
        None,
        plank_items::ItemStack::new(bread, 1, plank_items::ComponentPatch::EMPTY),
        4,
        1,
        0.0,
    ));
    let offer = offers.offers_mut().next().unwrap();
    offer.uses = 0;
    offer.demand = 4;
    let own = h.id;
    with_villager(&mut h, own, |state| {
        state.offers = Some(offers);
        state.restocks_today = 1;
        state.last_restock = 900; // a restock moments ago in game time
        state.last_restock_check_day = 5;
    });
    // Game time barely moved, but the overworld clock crossed into day 6 (the players slept).
    h.world.set_game_time(1000);
    h.world.context().environment.day_time = 6 * 24_000 + 1000;
    h.run(|cx| kind.start(cx, &mut memories, 1000));
    let own = h.id;
    with_villager(&mut h, own, |state| {
        let offer = state.offers.as_ref().unwrap().offers().next().unwrap();
        assert_eq!(
            offer.demand, 0,
            "the new overworld day caught the demand up"
        );
        assert_eq!(state.restocks_today, 0);
        assert_eq!(state.last_restock_check_day, 6);
    });
}

#[test]
fn m11e_bj_work_at_poi_no_sound_for_nitwit() {
    let mut h = harness();
    set_profession(&mut h, "nitwit");
    let mut memories = new_memories(&[MemoryId::JobSite, MemoryId::LookTarget]);
    set_global(&mut memories, MemoryId::JobSite, pos(0, 64, 0));
    let mut kind = VillagerBehavior::work_at_poi();
    let e_before = h.world.context_ref().entity_random.clone();
    h.run(|cx| kind.start(cx, &mut memories, 10));
    let mut reference = e_before;
    let mut actual = h.world.context_ref().entity_random.clone();
    assert_eq!(actual.next_int(1000), reference.next_int(1000));
    assert!(entity_sounds(&h).is_empty());
}

// =============================================================================================
// StrollToPoiList
// =============================================================================================

#[test]
fn m11e_bj_stroll_to_poi_list_picks_and_pauses() {
    let mut h = harness();
    let job = pos(0, 64, 0);
    let secondaries = vec![
        ("minecraft:overworld".to_owned(), pos(1, 64, 0)),
        ("minecraft:overworld".to_owned(), pos(-1, 64, 0)),
    ];
    let mut memories = new_memories(&[
        MemoryId::WalkTarget,
        MemoryId::SecondaryJobSite,
        MemoryId::JobSite,
    ]);
    memories.set(
        MemoryId::SecondaryJobSite,
        MemoryValue::GlobalPosList(secondaries.clone()),
    );
    set_global(&mut memories, MemoryId::JobSite, job);
    let mut reference = h.world.context_ref().random.clone();
    let pick = reference.next_int_bounded(2);
    let mut kind = VillagerBehavior::stroll_to_poi_list();
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 10)));
    let expected = secondaries[usize::try_from(pick).unwrap()].1;
    assert_eq!(
        memories.get(MemoryId::WalkTarget),
        Some(&MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(expected),
            speed: 0.5,
            close_enough: 1,
        }))
    );
    assert_eq!(
        match &kind {
            VillagerBehavior::StrollToPoiList(state) => state.next_ok_start(),
            _ => panic!(),
        },
        110
    );
    // Within the pause: runs but does not replace the walk target.
    let before = memories.get(MemoryId::WalkTarget).cloned();
    assert!(h.run(|cx| kind.trigger(cx, &mut memories, 50)));
    assert_eq!(memories.get(MemoryId::WalkTarget), before.as_ref());
}

#[test]
fn m11e_bj_stroll_to_poi_list_rejects_far_job_site() {
    let mut h = harness();
    let mut memories = new_memories(&[
        MemoryId::WalkTarget,
        MemoryId::SecondaryJobSite,
        MemoryId::JobSite,
    ]);
    memories.set(
        MemoryId::SecondaryJobSite,
        MemoryValue::GlobalPosList(vec![("minecraft:overworld".to_owned(), pos(1, 64, 0))]),
    );
    set_global(&mut memories, MemoryId::JobSite, pos(0, 64, 20));
    let mut kind = VillagerBehavior::stroll_to_poi_list();
    // The pick draw still happens, then the distance refuses.
    let mut reference = h.world.context_ref().random.clone();
    let _ = reference.next_int_bounded(1);
    assert!(!h.run(|cx| kind.trigger(cx, &mut memories, 10)));
    assert!(!memories.has(MemoryId::WalkTarget));
}

// =============================================================================================
// The retry cache
// =============================================================================================

/// The source's `Long2ObjectMap<JitteredLinearRetry>` has no capacity limit: every failed
/// batch position keeps its marker until the 400-tick validity drops it. No eviction.
#[test]
fn m11e_bj_retry_cache_is_unbounded() {
    let mut l = LegacyRandom::new(L_SEED);
    let mut cache = PoiRetryCache::EMPTY;
    for i in 0..25 {
        cache.insert(pos(i, 64, 0), 100, &mut l);
    }
    assert_eq!(cache.len(), 25, "no marker is evicted or refused");
    assert!(cache.contains(pos(0, 64, 0)));
    assert!(cache.contains(pos(24, 64, 0)));
    cache.insert(pos(100, 64, 0), 100, &mut l);
    assert_eq!(cache.len(), 26);
    assert!(cache.contains(pos(100, 64, 0)));
    // The 400-tick validity drops every marker.
    cache.remove_invalid(100 + RETRY_VALIDITY);
    assert!(cache.is_empty());
}

// =============================================================================================
// Shared helpers
// =============================================================================================

#[test]
fn m11e_bj_villager_data_levels_and_professions() {
    // The profession metadata and the POI predicates line up with the data registry.
    let farmer = data::profession_id("farmer").unwrap();
    assert!(is_held_job_site(farmer, PoiKind::Farmer));
    assert!(!is_held_job_site(farmer, PoiKind::Librarian));
    assert_eq!(profession_for_poi(PoiKind::Librarian), Some(9));
    assert_eq!(
        profession_name(data::profession_id("none").unwrap()),
        "minecraft:none"
    );
    let villager_data = VillagerData::default().with_profession(farmer);
    assert_eq!(villager_data.profession, farmer);
}

#[test]
fn m11e_bj_closer_to_center_uses_block_centres() {
    let position = Vec3::new(0.5, 64.0, 0.5);
    assert!(closer_to_center_than(pos(0, 64, 0), position, 1.0));
    assert!(!closer_to_center_than(pos(1, 64, 0), position, 1.0));
    assert!(closer_to_center_than(pos(1, 64, 0), position, 2.0));
}

/// `AcquirePoi.findPathToPois`: nothing to reach asks for no path; otherwise one search over
/// every place in the order given, within the widest valid range among them.
#[test]
fn path_to_pois_keeps_their_order_and_widest_range() {
    let mut h = harness();
    assert!(h.run(|cx| AcquirePoi::find_path_to_pois(cx, &[])).is_none());
    assert!(h.nav.requests.is_empty());
    let places = [
        (PoiKind::Home, pos(4, 64, 0)),
        (PoiKind::Meeting, pos(1, 64, 0)),
        (PoiKind::Farmer, pos(2, 64, 0)),
    ];
    let widest = places
        .iter()
        .map(|(kind, _)| kind.valid_range())
        .max()
        .unwrap();
    assert!(
        widest > PoiKind::Home.valid_range(),
        "the kinds differ in range"
    );
    h.run(|cx| AcquirePoi::find_path_to_pois(cx, &places));
    let [NavRequest::CreatePathToPositions { targets, reach }] = h.nav.requests.as_slice() else {
        panic!("one search, got {:?}", h.nav.requests);
    };
    assert_eq!(targets, &[pos(4, 64, 0), pos(1, 64, 0), pos(2, 64, 0)]);
    assert_eq!(*reach, widest);
}

// =============================================================================================
// A farmer at its composter, through the villager's own brain
// =============================================================================================

const SOLD_OUT: &str = "Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:2},\
    sell:{id:\"minecraft:bread\",count:3},uses:4,maxUses:4,xp:2,priceMultiplier:0.25f}]}";

/// A villager beside a composter whose job-site ticket it holds, loaded from `keys`.
fn villager_at_composter(keys: &str) -> (Harness, crate::entity::ai::brain::Brain, BlockPos) {
    let mut h = harness();
    let own = h.id;
    let job = pos(1, 64, 0);
    let composter = plank_data::blocks::default_state("minecraft:composter").unwrap();
    h.world.put(job, composter);
    h.world.poi_mut().add(job, PoiKind::Farmer);
    assert!(
        h.world
            .poi_mut()
            .take(PoiKind::is_job_site, |_, _| true, job, 1, own)
            .is_some()
    );
    let mut environment = h.world.context_ref().environment.clone();
    environment.day_time = 4000;
    h.world.set_environment(environment);
    h.world.set_game_time(100_000);
    let plank_nbt::Tag::Compound(nbt) = plank_nbt::snbt::parse(&format!("{{{keys}}}")).unwrap()
    else {
        panic!("not a compound");
    };
    let entity = h.world.context().entities.get_mut(own).unwrap();
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    crate::entity::mob::nbt::load_live(
        &mut entity.base,
        mob,
        &nbt,
        type_id,
        &mut JavaRandom::new(5),
    );
    let brain = mob.ai.as_deref_mut().unwrap().brain.take().unwrap();
    (h, *brain, job)
}

/// Which work behaviour the brain carries.
fn work_behaviour(brain: &crate::entity::ai::brain::Brain) -> &'static str {
    let text = format!("{brain:?}");
    match (
        text.contains("WorkAtComposter("),
        text.contains("WorkAtPoi("),
    ) {
        (true, false) => "WorkAtComposter",
        (false, true) => "WorkAtPoi",
        (true, true) => "both",
        (false, false) => "none",
    }
}

fn brain_ticks(h: &mut Harness, brain: &mut crate::entity::ai::brain::Brain, ticks: i64) {
    for _ in 0..ticks {
        let now = h.world.game_time();
        h.world.set_game_time(now + 1);
        h.run(|cx| villager::custom_server_ai_step(cx, Some(&mut *brain)));
    }
}

fn uses(h: &mut Harness) -> Option<i32> {
    let id = h.id;
    with_villager(h, id, |state| {
        state
            .offers
            .as_ref()
            .and_then(|offers| offers.offers().next().map(|offer| offer.uses))
    })
}

/// Works the farmer for a part of the work day: the work sound and the restock must come. The
/// last restock is recent, so no new day resets the offer before the work does.
fn assert_works_and_restocks(
    label: &str,
    h: &mut Harness,
    brain: &mut crate::entity::ai::brain::Brain,
) {
    assert_eq!(work_behaviour(brain), "WorkAtComposter", "{label}");
    assert_eq!(uses(h), Some(4), "{label}: the offer starts sold out");
    let sound = work_sound(data::profession_id("farmer").unwrap()).unwrap();
    for _ in 0..600 {
        brain_ticks(h, brain, 10);
        if uses(h) == Some(0) && entity_sounds(h).contains(&sound) {
            break;
        }
    }
    assert!(entity_sounds(h).contains(&sound), "{label}: no work sound");
    let id = h.id;
    let (demand, restocks) = with_villager(h, id, |state| {
        let demand = state
            .offers
            .as_ref()
            .and_then(|offers| offers.offers().next().map(|offer| offer.demand));
        (demand, state.restocks_today)
    });
    assert_eq!(
        (uses(h), demand, restocks),
        (Some(0), Some(4), 1),
        "{label}: uses, demand, restocks today"
    );
}

const FARMER_DATA: &str = "VillagerData:{type:\"minecraft:plains\",\
    profession:\"minecraft:farmer\",level:1},VillagerDataFinalized:1b,LastRestock:99000L";

#[test]
fn a_farmer_with_the_profession_in_its_data_restocks_at_its_composter() {
    let (mut h, mut brain, job) = villager_at_composter(&format!("{FARMER_DATA},Xp:1,{SOLD_OUT}"));
    set_global(&mut brain.memories, MemoryId::JobSite, job);
    brain_ticks(&mut h, &mut brain, 5);
    assert_works_and_restocks("summoned", &mut h, &mut brain);
}

#[test]
fn a_villager_that_takes_a_composter_restocks_at_it() {
    let (mut h, mut brain, job) = villager_at_composter(
        "VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:none\",level:1},\
         VillagerDataFinalized:1b",
    );
    set_global(&mut brain.memories, MemoryId::PotentialJobSite, job);
    brain_ticks(&mut h, &mut brain, 5);
    assert_eq!(
        profession_of(&h, h.id),
        data::profession_id("farmer").unwrap(),
        "employed by the composter"
    );
    let plank_nbt::Tag::Compound(offers) =
        plank_nbt::snbt::parse(&format!("{{{SOLD_OUT}}}")).unwrap()
    else {
        panic!("not a compound");
    };
    let id = h.id;
    with_villager(&mut h, id, |state| {
        state.offers = crate::village::offers::MerchantOffers::from_nbt(&offers);
        state.xp = 1;
        state.last_restock = 99_000;
    });
    assert_works_and_restocks("employed", &mut h, &mut brain);
}

#[test]
fn a_farmer_loaded_from_disk_restocks_at_its_composter() {
    let (mut h, mut brain, _job) = villager_at_composter(&format!(
        "{FARMER_DATA},Xp:1,{SOLD_OUT},Brain:{{memories:{{\"minecraft:job_site\":\
         {{value:{{dimension:\"minecraft:overworld\",pos:[I;1,64,0]}}}}}}}}"
    ));
    brain_ticks(&mut h, &mut brain, 5);
    assert_works_and_restocks("loaded", &mut h, &mut brain);
}
