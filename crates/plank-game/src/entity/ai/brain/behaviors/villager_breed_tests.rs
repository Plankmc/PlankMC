//! BR's tests for the villager breeding behavior (`m11e_br_*`): the bed claim, the birth,
//! the child's bed, the cancellation, competing pairs, and the `L`/`T` lines of the
//! `m11e_breed_cure` oracle digest.

#![allow(clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::{BIRTH_DELAY_MIN, VillagerMakeLoveState};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue, NearestVisible};
use crate::entity::ai::path::path::Path;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::breeding;
use crate::entity::mob::kinds::villager::{self, VillagerState};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::util::java_random::JavaRandom;
use crate::village::poi::{Occupancy, PoiKind, PoiManager};
use crate::world::BlockWorld;

/// The committed M11e breeding/curing oracle digest (BR reads its `L` and `T` lines).
const BREED_CURE_DIGEST: &str = include_str!("../../testdata/m11e_breed_cure.digest");

/// The oracle's fixture origin (`MobSupport.OX/OY/OZ`): positions in the digest are relative.
const ORIGIN: BlockPos = BlockPos::new(64, 64, 64);

fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(ORIGIN.x + x, ORIGIN.y + y, ORIGIN.z + z)
}

fn rel_name(pos: BlockPos) -> String {
    format!(
        "{},{},{}",
        pos.x - ORIGIN.x,
        pos.y - ORIGIN.y,
        pos.z - ORIGIN.z
    )
}

fn sha16(text: &str) -> String {
    use std::fmt::Write;

    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::new();
    for byte in &digest[..8] {
        write!(out, "{byte:02x}").expect("writing to a string");
    }
    out
}

/// The digest's key -> hash entries.
fn digest_entries() -> Vec<(&'static str, &'static str)> {
    BREED_CURE_DIGEST
        .lines()
        .filter(|line| !line.trim_start().starts_with('#') && !line.trim().is_empty())
        .filter_map(|line| line.rsplit_once(' '))
        .collect()
}

fn check_digest(lines: &[String]) {
    let entries = digest_entries();
    for line in lines {
        let base: Vec<&str> = line.split(' ').take(3).collect();
        let key = format!("{}#1", base.join(" "));
        let expected = entries
            .iter()
            .find(|(candidate, _)| *candidate == key)
            .map_or_else(|| panic!("no digest entry for {key}"), |(_, hash)| *hash);
        assert_eq!(sha16(line), expected, "{line}");
    }
}

fn state_of(world: &dyn BlockWorld, id: i32) -> &VillagerState {
    match &world.context_ref().entities.get(id).expect("mob").kind {
        EntityKind::Mob(mob) => villager::state(mob).expect("a villager"),
        _ => panic!("not a mob"),
    }
}

fn state_of_mut(world: &mut dyn BlockWorld, id: i32) -> &mut VillagerState {
    match &mut world.context().entities.get_mut(id).expect("mob").kind {
        EntityKind::Mob(mob) => villager::state_mut(mob).expect("a villager"),
        _ => panic!("not a mob"),
    }
}

fn food(world: &dyn BlockWorld, id: i32) -> i32 {
    i32::from(state_of(world, id).food_level)
}

fn age(world: &dyn BlockWorld, id: i32) -> i32 {
    match &world.context_ref().entities.get(id).expect("mob").kind {
        EntityKind::Mob(mob) => breeding::age(mob),
        _ => panic!("not a mob"),
    }
}

/// Runs `f` on another mob's brain memories.
fn other_memories<R>(h: &mut Harness, id: i32, f: impl FnOnce(&mut Memories) -> R) -> R {
    h.run(|cx| {
        cx.mob
            .with_other_ai(id, |ai, _| {
                f(&mut ai.brain.as_deref_mut().expect("a brain").memories)
            })
            .expect("an attached AI")
    })
}

/// Installs the neutral villager brain on the mob `id`.
fn install_brain(h: &mut Harness, id: i32) {
    h.run(|cx| {
        cx.mob
            .with_other_ai(id, |ai, _| {
                ai.brain = Some(Box::new(Brain::new(
                    &crate::entity::ai::brain::villager::neutral_spec(false),
                    &mut JavaRandom::new(0),
                )));
            })
            .expect("an attached AI");
    });
}

/// A breeding pair in the oracle's love fixture: two villagers at 8,8 and 10,8 with food 14,
/// each other as breed target and each other visible, `beds` home POIs at 8,0,12 and
/// 10,0,12, the entity random seeded 31.
struct Love {
    h: Harness,
    partner: i32,
    memories: Memories,
    state: VillagerMakeLoveState,
}

fn love(beds: usize, occupied: bool) -> Love {
    let mut h = Harness::new(
        "minecraft:villager",
        Vec3::new(
            f64::from(ORIGIN.x) + 8.5,
            f64::from(ORIGIN.y),
            f64::from(ORIGIN.z) + 8.5,
        ),
    );
    let me = h.id;
    let partner = h.world.add_mob(
        "minecraft:villager",
        Vec3::new(
            f64::from(ORIGIN.x) + 10.5,
            f64::from(ORIGIN.y),
            f64::from(ORIGIN.z) + 8.5,
        ),
    );
    install_brain(&mut h, partner);
    state_of_mut(&mut h.world, me).food_level = 14;
    state_of_mut(&mut h.world, partner).food_level = 14;
    let mut manager = PoiManager::new();
    for i in 0..beds {
        manager.add(at(8 + 2 * i32::try_from(i).unwrap(), 0, 12), PoiKind::Home);
    }
    h.world.set_poi_manager(manager);
    if occupied {
        let taken = h.world.poi_manager().expect("poi").take(
            |kind| kind == PoiKind::Home,
            |_, _| true,
            at(8, 0, 8),
            48,
            me,
        );
        assert!(taken.is_some(), "the occupied bed was taken");
    }
    let mut memories = Memories::default();
    for memory in [
        MemoryId::BreedTarget,
        MemoryId::NearestVisibleLivingEntities,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ] {
        memories.register(memory);
    }
    memories.set(
        MemoryId::BreedTarget,
        MemoryValue::Entity(EntityRef::Stored(partner)),
    );
    memories.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(vec![EntityRef::Stored(partner)])),
    );
    other_memories(&mut h, partner, |memories| {
        memories.register(MemoryId::BreedTarget);
        memories.set(
            MemoryId::BreedTarget,
            MemoryValue::Entity(EntityRef::Stored(me)),
        );
        memories.set(
            MemoryId::NearestVisibleLivingEntities,
            MemoryValue::Visible(NearestVisible::new(vec![EntityRef::Stored(me)])),
        );
    });
    h.world.seed_randoms(31, 0, 0);
    Love {
        h,
        partner,
        memories,
        state: VillagerMakeLoveState::NEW,
    }
}

impl Love {
    fn main(&self) -> i32 {
        self.h.id
    }

    fn poi_dump(&mut self) -> String {
        let center = at(8, 0, 8);
        let manager = self.h.world.poi_manager().expect("poi");
        let rows: Vec<String> = manager
            .get_in_range(|_| true, center, 32, Occupancy::Any)
            .iter()
            .map(|record| {
                format!(
                    "{}:{}/{}",
                    rel_name(record.pos()),
                    record.free_tickets(),
                    record.is_occupied()
                )
            })
            .collect();
        if rows.is_empty() {
            "-".to_owned()
        } else {
            rows.join(";")
        }
    }

    fn child_count(&self) -> usize {
        let (a, b) = (self.main(), self.partner);
        self.h
            .world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                entity.base.id != a
                    && entity.base.id != b
                    && matches!(&entity.kind, EntityKind::Mob(mob)
                        if matches!(mob.species, crate::entity::mob::species::Species::Villager(_))
                            && breeding::age(mob) < 0)
            })
            .count()
    }
}

#[test]
fn m11e_br_oracle_love_cases_match_the_digest() {
    let mut checked = 0;
    for (index, label, beds, occupied) in [
        (3, "love", 2, false),
        (4, "love_nobed", 0, false),
        (5, "love_occupied", 1, true),
    ] {
        let mut case = love(beds, occupied);
        let mut lines = vec![format!("H e2_breed {index} {label}")];
        let can_start = case
            .h
            .run(|cx| super::love_check_extra(&mut case.state, cx, &mut case.memories));
        lines.push(format!(
            "L {label} beds={beds} canStart={can_start} poi={}",
            case.poi_dump()
        ));
        if can_start {
            case.h
                .run(|cx| super::love_start(&mut case.state, cx, &mut case.memories, 0));
        }
        let birth = if can_start {
            case.state.birth_timestamp
        } else {
            -1
        };
        lines.push(format!("L {label} birthTimestamp={birth}"));
        let mut step = 0;
        let mut t = 0i64;
        while can_start && t <= birth + 3 && step < 400 {
            let still = case
                .h
                .run(|cx| super::love_can_still_use(&mut case.state, cx, &mut case.memories, t));
            if !still {
                break;
            }
            case.h
                .run(|cx| super::love_tick(&mut case.state, cx, &mut case.memories, t));
            let me = case.main();
            let partner = case.partner;
            let (a_pos, b_pos) = {
                let context = case.h.world.context_ref();
                let pos = |id: i32| context.entities.get(id).expect("mob").base.pos;
                (pos(me), pos(partner))
            };
            let (dx, dy, dz) = (a_pos.x - b_pos.x, a_pos.y - b_pos.y, a_pos.z - b_pos.z);
            let distance = dx * dx + dy * dy + dz * dz;
            lines.push(format!(
                "T {label} t={t} distSq={:x} foodA={} foodB={} ageA={} ageB={} poi={} children=-",
                distance.to_bits(),
                food(&case.h.world, me),
                food(&case.h.world, partner),
                age(&case.h.world, me),
                age(&case.h.world, partner),
                case.poi_dump(),
            ));
            t += 1;
            step += 1;
        }
        if can_start {
            case.h
                .run(|cx| super::love_stop(&mut case.state, cx, &mut case.memories, birth + 4));
        }
        let breed_a = case.memories.has(MemoryId::BreedTarget);
        let breed_b = other_memories(&mut case.h, case.partner, |m| m.has(MemoryId::BreedTarget));
        lines.push(format!(
            "L {label} final poi={} children=- breedA={breed_a} breedB={breed_b}",
            case.poi_dump()
        ));
        assert_eq!(
            case.child_count(),
            0,
            "the oracle's love cases have no child"
        );
        check_digest(&lines);
        checked += lines.len();
    }
    // Every L and T line of the three love cases is replayed, plus the three headings.
    let oracle = digest_entries()
        .iter()
        .filter(|(key, _)| key.starts_with("L love") || key.starts_with("T love"))
        .count();
    assert_eq!(oracle, 933);
    assert_eq!(checked, oracle + 3, "the three H e2_breed headings too");
}

#[test]
fn m11e_br_start_draws_the_birth_delay_from_the_entity_random() {
    let mut case = love(0, false);
    assert!(
        case.h
            .run(|cx| super::love_check_extra(&mut case.state, cx, &mut case.memories)),
        "both partners are willing"
    );
    case.h
        .run(|cx| super::love_start(&mut case.state, cx, &mut case.memories, 100));
    let mut reference = JavaRandom::new(31);
    assert_eq!(
        case.state.birth_timestamp,
        100 + i64::from(BIRTH_DELAY_MIN + reference.next_int(50))
    );
    // Both partners walk and look at each other.
    for memories in [
        &case.memories,
        &other_memories(&mut case.h, case.partner, |m| m.clone()),
    ] {
        assert!(
            matches!(memories.get(MemoryId::WalkTarget), Some(MemoryValue::WalkTarget(target)) if target.speed == 0.5 && target.close_enough == 2)
        );
        assert!(matches!(
            memories.get(MemoryId::LookTarget),
            Some(MemoryValue::Look(_))
        ));
    }
}

/// `Villager.canBreed` needs both partners awake: a sleeping partner (or a sleeping body)
/// makes `VillagerMakeLove` refuse, in `checkExtraStartConditions` and `canStillUse` alike.
#[test]
fn a_sleeping_partner_blocks_breeding() {
    fn set_sleeping(h: &mut Harness, id: i32, bed: Option<BlockPos>) {
        let entity = h.world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.mob.sleeping_pos = bed;
    }

    let mut case = love(1, false);
    let bed = at(8, 0, 12);
    let willing = |case: &mut Love| {
        case.h
            .run(|cx| super::love_check_extra(&mut case.state, cx, &mut case.memories))
    };
    assert!(willing(&mut case), "an awake pair breeds");
    set_sleeping(&mut case.h, case.partner, Some(bed));
    assert!(!willing(&mut case), "a sleeping partner blocks breeding");
    set_sleeping(&mut case.h, case.partner, None);
    assert!(willing(&mut case), "awake again");
    let me = case.main();
    set_sleeping(&mut case.h, me, Some(bed));
    assert!(!willing(&mut case), "a sleeping body blocks breeding");
    set_sleeping(&mut case.h, me, None);
    assert!(willing(&mut case), "awake again");
}

#[test]
fn m11e_br_birth_with_a_reachable_bed_breeds_and_gives_the_bed() {
    let mut case = love(1, false);
    let me = case.main();
    let bed = at(8, 0, 12);
    case.h.nav.path = Some(Path::new(Vec::new(), bed, true));
    assert!(
        case.h
            .run(|cx| super::love_check_extra(&mut case.state, cx, &mut case.memories))
    );
    case.h
        .run(|cx| super::love_start(&mut case.state, cx, &mut case.memories, 0));
    let birth = case.state.birth_timestamp;
    for t in 0..=birth {
        assert!(
            case.h
                .run(|cx| super::love_can_still_use(&mut case.state, cx, &mut case.memories, t)),
            "t={t}"
        );
        case.h
            .run(|cx| super::love_tick(&mut case.state, cx, &mut case.memories, t));
    }
    // The pair ate, the bed is taken and one baby villager exists.
    assert_eq!(
        (food(&case.h.world, me), food(&case.h.world, case.partner)),
        (2, 2)
    );
    let (taken, child) = {
        let mut child = None;
        let (a, b) = (me, case.partner);
        for entity in case.h.world.context_ref().entities.iter() {
            if entity.base.id != a
                && entity.base.id != b
                && matches!(&entity.kind, EntityKind::Mob(mob)
                    if matches!(mob.species, crate::entity::mob::species::Species::Villager(_)))
            {
                child = Some(entity.base.id);
            }
        }
        (child.is_some(), child.expect("a child"))
    };
    assert!(taken);
    assert_eq!(case.child_count(), 1);
    let record = case.h.world.poi_manager().expect("poi");
    let bed_record = record.get_type(bed);
    assert_eq!(bed_record, Some(PoiKind::Home));
    assert_eq!(record.free_tickets(bed), Some(0), "the child's bed");
    // Both parents are on the breed cooldown, the child is a baby.
    assert_eq!(age(&case.h.world, me), breeding::PARENT_AGE);
    assert_eq!(age(&case.h.world, case.partner), breeding::PARENT_AGE);
    assert_eq!(age(&case.h.world, child), breeding::BABY_START_AGE);
}

#[test]
fn m11e_br_give_bed_to_child_sets_the_home_memory() {
    let mut case = love(1, false);
    let bed = at(8, 0, 12);
    let child = case
        .h
        .world
        .add_mob("minecraft:villager", Vec3::new(72.5, 64.0, 72.5));
    install_brain(&mut case.h, child);
    case.h.run(|cx| super::give_bed_to_child(cx, child, bed));
    let home = other_memories(&mut case.h, child, |m| m.get(MemoryId::Home).cloned());
    assert_eq!(
        home,
        Some(MemoryValue::GlobalPos {
            dimension: "minecraft:overworld".to_owned(),
            pos: bed
        })
    );
}

#[test]
fn m11e_br_cancelled_child_releases_the_bed_once() {
    let mut case = love(1, false);
    let bed = at(8, 0, 12);
    case.h.nav.path = Some(Path::new(Vec::new(), bed, true));
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntitySpawn, Answer::Cancel);
    case.h.world.context().hooks = hooks.clone();
    assert!(
        case.h
            .run(|cx| super::love_check_extra(&mut case.state, cx, &mut case.memories))
    );
    case.h
        .run(|cx| super::love_start(&mut case.state, cx, &mut case.memories, 0));
    let birth = case.state.birth_timestamp;
    for t in 0..=birth {
        if !case
            .h
            .run(|cx| super::love_can_still_use(&mut case.state, cx, &mut case.memories, t))
        {
            break;
        }
        case.h
            .run(|cx| super::love_tick(&mut case.state, cx, &mut case.memories, t));
    }
    assert_eq!(case.child_count(), 0, "the spawn was cancelled");
    let record = case.h.world.poi_manager().expect("poi");
    assert_eq!(record.free_tickets(bed), Some(1), "the bed is free again");
    assert!(record.get_type(bed).is_some());
    // The ticket was released exactly once: releasing again reports no change.
    let me = case.main();
    let released = case.h.world.poi_manager().expect("poi").release(bed, me);
    assert_eq!(released, Some(false));
    assert_eq!(hooks.calls_of(HookId::EntitySpawn).len(), 1);
}

#[test]
fn m11e_br_two_pairs_compete_for_the_last_bed() {
    use crate::entity::ai::AiCx;
    use crate::entity::mob::MobCtx;
    use crate::entity::players::NoPlayers;

    // One bed, two pairs: the first pair breeds and its child takes the only bed; the second
    // pair finds no bed, eats, and stays without a child.
    let mut first = love(1, false);
    first.h.nav.path = Some(Path::new(Vec::new(), at(8, 0, 12), true));
    run_to_birth(&mut first);
    assert_eq!(first.child_count(), 1);

    // The second pair lives in the same level.
    let second_me = first
        .h
        .world
        .add_mob("minecraft:villager", Vec3::new(80.5, 64.0, 72.5));
    let second_partner = first
        .h
        .world
        .add_mob("minecraft:villager", Vec3::new(82.5, 64.0, 72.5));
    install_brain(&mut first.h, second_partner);
    state_of_mut(&mut first.h.world, second_me).food_level = 14;
    state_of_mut(&mut first.h.world, second_partner).food_level = 14;
    let mut memories = Memories::default();
    for memory in [
        MemoryId::BreedTarget,
        MemoryId::NearestVisibleLivingEntities,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ] {
        memories.register(memory);
    }
    memories.set(
        MemoryId::BreedTarget,
        MemoryValue::Entity(EntityRef::Stored(second_partner)),
    );
    memories.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(vec![EntityRef::Stored(second_partner)])),
    );
    other_memories(&mut first.h, second_partner, |memories| {
        memories.register(MemoryId::BreedTarget);
        memories.set(
            MemoryId::BreedTarget,
            MemoryValue::Entity(EntityRef::Stored(second_me)),
        );
        memories.set(
            MemoryId::NearestVisibleLivingEntities,
            MemoryValue::Visible(NearestVisible::new(vec![EntityRef::Stored(second_me)])),
        );
    });
    first.h.world.seed_randoms(31, 0, 0);
    let mut state = VillagerMakeLoveState::NEW;
    let mut players = NoPlayers;
    {
        let mut mob = MobCtx {
            world: &mut first.h.world,
            players: &mut players,
            id: second_me,
        };
        let mut cx = AiCx {
            mob: &mut mob,
            nav: &mut first.h.nav,
            moves: &mut first.h.moves,
            look: &mut first.h.look,
            jump: &mut first.h.jump,
            sensing: &mut first.h.sensing,
        };
        assert!(super::love_check_extra(&mut state, &mut cx, &mut memories));
        super::love_start(&mut state, &mut cx, &mut memories, 0);
        let birth = state.birth_timestamp;
        for t in 0..=birth {
            if !super::love_can_still_use(&mut state, &mut cx, &mut memories, t) {
                break;
            }
            super::love_tick(&mut state, &mut cx, &mut memories, t);
        }
    }
    assert_eq!(first.child_count(), 1, "only the first pair had a bed");
    let record = first.h.world.poi_manager().expect("poi");
    assert_eq!(record.free_tickets(at(8, 0, 12)), Some(0));
}

/// Drives a pair through check/start/tick to its birth.
fn run_to_birth(case: &mut Love) {
    assert!(
        case.h
            .run(|cx| super::love_check_extra(&mut case.state, cx, &mut case.memories))
    );
    case.h
        .run(|cx| super::love_start(&mut case.state, cx, &mut case.memories, 0));
    let birth = case.state.birth_timestamp;
    for t in 0..=birth {
        if !case
            .h
            .run(|cx| super::love_can_still_use(&mut case.state, cx, &mut case.memories, t))
        {
            break;
        }
        case.h
            .run(|cx| super::love_tick(&mut case.state, cx, &mut case.memories, t));
    }
}

#[test]
fn m11e_br_the_breed_state_survives_two_ticks() {
    use crate::entity::ai::brain::behavior::BehaviorKind;

    use super::super::villager::VillagerBehavior;

    // The brain stores the behavior behind a `&mut`; the state is written in place, so the
    // birth time survives the ticks (a by-value copy would lose it and stop at t=1).
    let mut case = love(0, false);
    let mut kind = BehaviorKind::Villager(VillagerBehavior::VillagerMakeLove(
        VillagerMakeLoveState::NEW,
    ));
    assert!(
        case.h
            .run(|cx| kind.check_extra_start_conditions(cx, &mut case.memories))
    );
    case.h.run(|cx| kind.start(cx, &mut case.memories, 0));
    let birth = match &kind {
        BehaviorKind::Villager(VillagerBehavior::VillagerMakeLove(state)) => state.birth_timestamp,
        _ => panic!("the make-love behavior"),
    };
    assert_eq!(birth, 307);
    for t in 0..2 {
        assert!(
            case.h
                .run(|cx| kind.can_still_use(cx, &mut case.memories, t)),
            "t={t}: the birth time was kept"
        );
        case.h.run(|cx| kind.tick(cx, &mut case.memories, t));
    }
    match &kind {
        BehaviorKind::Villager(VillagerBehavior::VillagerMakeLove(state)) => {
            assert_eq!(state.birth_timestamp, birth);
        }
        _ => panic!("the make-love behavior"),
    }
}

#[test]
fn m11e_br_unreachable_beds_are_asked_but_take_no_ticket() {
    // Two beds, no reachable path: both are asked in scan order and neither is taken.
    let mut case = love(2, false);
    let (first, second) = (at(8, 0, 12), at(10, 0, 12));
    assert!(
        case.h.run(super::take_vacant_bed).is_none(),
        "nothing reachable"
    );
    let requests: Vec<_> = case
        .h
        .nav
        .requests
        .iter()
        .filter_map(|request| match request {
            crate::entity::ai::NavRequest::CreatePathToPos { pos, reach } => Some((*pos, *reach)),
            _ => None,
        })
        .collect();
    assert_eq!(
        requests,
        [(first, 1), (second, 1)],
        "the scan order, reach 1"
    );
    let record = case.h.world.poi_manager().expect("poi");
    assert_eq!(record.free_tickets(first), Some(1));
    assert_eq!(record.free_tickets(second), Some(1));
}

#[test]
fn m11e_br_bed_with_space_is_taken_in_scan_order() {
    // The first bed is occupied, the second has space: the scan skips the full one.
    let mut case = love(2, false);
    let (first, second) = (at(8, 0, 12), at(10, 0, 12));
    let me = case.main();
    let occupied = case.h.world.poi_manager().expect("poi").take(
        |kind| kind == PoiKind::Home,
        |_, pos| pos == first,
        at(8, 0, 8),
        48,
        me,
    );
    assert!(occupied.is_some());
    case.h.nav.path = Some(Path::new(Vec::new(), second, true));
    let taken = case.h.run(super::take_vacant_bed);
    assert_eq!(taken, Some(second));
    let record = case.h.world.poi_manager().expect("poi");
    assert_eq!(record.free_tickets(first), Some(0), "the occupied one");
    assert_eq!(record.free_tickets(second), Some(0), "the claimed one");
}

/// Without a free bed the partner is shown angry first, then the breeder.
#[test]
fn a_birth_without_a_bed_angers_the_partner_then_the_breeder() {
    let mut case = love(0, false);
    let (me, partner) = (case.main(), case.partner);
    case.h
        .run(|cx| super::try_to_give_birth(cx, EntityRef::Stored(partner)));
    let angry: Vec<i32> = case
        .h
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { id, event }
                if *event == super::VILLAGER_ANGRY =>
            {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(angry, [partner, me]);
    assert_eq!(case.child_count(), 0);
}
