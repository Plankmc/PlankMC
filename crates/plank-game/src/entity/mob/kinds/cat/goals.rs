//! CT's cat goal tests: the wiring order, sitting, the lie-on-block search and the ocelot
//! attack bite.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::AiCx;
use crate::entity::ai::goal::feline::{FelineGoal, MoveToBlock, OcelotAttack, RelaxOnOwner};
use crate::entity::ai::goal::tame::SitWhenOrderedToGoal;
use crate::entity::ai::test_support::Harness;
use crate::entity::players::SleepInfo;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryPlayers;

fn cat_harness() -> Harness {
    Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5))
}

fn cat_mob(h: &mut Harness) -> &mut CatData {
    let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind else {
        unreachable!()
    };
    match &mut mob.species {
        Species::Cat(data) => data,
        _ => unreachable!(),
    }
}

fn ground(h: &mut Harness) {
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .on_ground = true;
}

#[test]
fn m11d_ct_cat_goal_wiring_order() {
    let h = cat_harness();
    let ai = match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob.ai.as_deref().unwrap(),
        _ => unreachable!(),
    };
    let goals: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|goal| (goal.priority, goal.goal.java_name()))
        .collect();
    assert_eq!(
        goals,
        [
            (1, "FloatGoal"),
            (1, "PanicGoal"),
            (2, "SitWhenOrderedToGoal"),
            (3, "CatRelaxOnOwnerGoal"),
            (4, "CatTemptGoal"),
            (5, "CatLieOnBlockGoal"),
            (6, "FollowOwnerGoal"),
            (7, "CatSitOnBlockGoal"),
            (8, "LeapAtTargetGoal"),
            (9, "OcelotAttackGoal"),
            (10, "BreedGoal"),
            (11, "WaterAvoidingRandomStrollGoal"),
            (12, "LookAtPlayerGoal"),
            (4, "CatAvoidEntityGoal"),
        ]
    );
    // `Cat.registerGoals`: the two hunting targets, rabbits then baby turtles.
    let targets: Vec<(i32, &str)> = ai
        .targets
        .goals
        .iter()
        .map(|goal| (goal.priority, goal.goal.java_name()))
        .collect();
    assert_eq!(
        targets,
        [
            (1, "NonTameRandomTargetGoal"),
            (1, "NonTameRandomTargetGoal"),
        ]
    );
}

#[test]
fn m11d_ct_sit_when_ordered_sits_and_stands() {
    let mut h = cat_harness();
    ground(&mut h);
    cat_mob(&mut h).tame.tame = true;
    cat_mob(&mut h).tame.sitting = true;
    let mut goal = SitWhenOrderedToGoal::new();
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert!(cat_mob(&mut h).in_sitting_pose);
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert!(!cat_mob(&mut h).in_sitting_pose);

    // Not ordered and wild: never.
    cat_mob(&mut h).tame.tame = false;
    cat_mob(&mut h).tame.sitting = false;
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn m11d_ct_lie_on_block_finds_a_bed() {
    let mut h = cat_harness();
    ground(&mut h);
    cat_mob(&mut h).tame.tame = true;
    let bed = plank_data::blocks::default_state("minecraft:red_bed").unwrap();
    let bed = crate::blocks::families::state::with(bed, "part", "foot");
    // The vertical search of the lie goal starts at -2: the first layer is three below.
    h.world.put(BlockPos::new(2, 61, 0), bed);
    let mut goal = MoveToBlock::lie();
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.block_pos, BlockPos::new(2, 61, 0));
    // A sitting cat never searches.
    cat_mob(&mut h).tame.sitting = true;
    let mut sitting = MoveToBlock::lie();
    assert!(!h.run(|cx| sitting.can_use(cx)));
}

#[test]
fn m11d_ct_cat_goal_enum_reports_its_names() {
    let names: Vec<&str> = FelineGoal::all()
        .iter()
        .map(FelineGoal::java_name)
        .collect();
    assert_eq!(
        names,
        [
            "CatLieOnBlockGoal",
            "CatSitOnBlockGoal",
            "CatTemptGoal",
            "CatAvoidEntityGoal",
            "OcelotAttackGoal",
            "CatRelaxOnOwnerGoal",
        ]
    );
}

/// Runs `f` with the mob's context and `players` as its player port.
fn run_with_players<R>(
    h: &mut Harness,
    players: &mut MemoryPlayers,
    f: impl FnOnce(&mut AiCx<'_, '_>) -> R,
) -> R {
    let mut mob = crate::entity::mob::MobCtx {
        world: &mut h.world,
        players,
        id: h.id,
    };
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    f(&mut cx)
}

#[test]
fn m11d_ct_relax_on_owner_lies_and_gives_the_morning_gift() {
    let mut h = cat_harness();
    cat_mob(&mut h).tame.tame = true;
    cat_mob(&mut h).tame.owner = Some(900);
    let bed = plank_data::blocks::default_state("minecraft:red_bed").unwrap();
    let bed = crate::blocks::families::state::with(bed, "part", "foot");
    h.world.put(BlockPos::new(2, 64, 0), bed);
    let owner = PlayerFacts::standing(900, Vec3::new(2.5, 64.0, 0.5));
    h.world.set_players(vec![owner]);
    let mut players = MemoryPlayers::new();
    players.add(owner);
    players.set_sleeping(
        900,
        Some(SleepInfo {
            pos: BlockPos::new(2, 64, 0),
            timer: 120,
        }),
    );
    let mut goal = RelaxOnOwner::default();
    assert!(run_with_players(&mut h, &mut players, |cx| goal.can_use(cx)));
    assert!(goal.goal_pos.is_some());
    // An awake player is no target.
    players.wake_up(900);
    let mut awake = RelaxOnOwner::default();
    assert!(!run_with_players(&mut h, &mut players, |cx| awake.can_use(cx)));
    players.set_sleeping(
        900,
        Some(SleepInfo {
            pos: BlockPos::new(2, 64, 0),
            timer: 120,
        }),
    );
    // The cat next to the owner relaxes, then lies.
    h.world.context().entities.get_mut(h.id).unwrap().base.pos = Vec3::new(1.5, 64.0, 0.5);
    for _ in 0..10 {
        run_with_players(&mut h, &mut players, |cx| goal.tick(cx));
    }
    assert!(cat_mob(&mut h).lying);
    assert!(!cat_mob(&mut h).relax_state_one);
    // Waking: the notification keeps the timer, the chance rolls and the gift drops.
    players.wake_up(900);
    let seed = (0..1_000_000)
        .find(|seed| LegacyRandom::new(*seed).next_float() < 0.7)
        .unwrap();
    h.world.context().random = LegacyRandom::new(seed);
    run_with_players(&mut h, &mut players, |cx| goal.stop(cx));
    assert!(!cat_mob(&mut h).lying);
    let items: Vec<Vec3> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| matches!(entity.kind, EntityKind::Item(_)))
        .map(|entity| entity.base.pos)
        .collect();
    assert!(!items.is_empty(), "the morning gift dropped an item");
    // In front of the body (yaw 0): block (1, 64, 0) minus sin(0) on x, plus cos(0) on z.
    assert_eq!(items[0], Vec3::new(1.0, 64.0, 1.0));
}

#[test]
fn structure_ai14_cat_relax_tick_far_from_owner_only_stands_and_walks() {
    let mut h = cat_harness();
    cat_mob(&mut h).tame.tame = true;
    cat_mob(&mut h).tame.owner = Some(900);
    cat_mob(&mut h).in_sitting_pose = true;
    cat_mob(&mut h).lying = true;
    let owner = PlayerFacts::standing(900, Vec3::new(2.5, 64.0, 0.5));
    h.world.set_players(vec![owner]);
    let mut players = MemoryPlayers::new();
    players.add(owner);
    let mut goal = RelaxOnOwner {
        owner: Some(900),
        goal_pos: Some(BlockPos::new(2, 64, 0)),
        on_bed_ticks: 3,
        ..RelaxOnOwner::default()
    };
    // The cat stands far from the owner: it leaves the sitting pose, walks to the
    // spot and drops the lying pose, but the bed counter and relax flag stay put.
    run_with_players(&mut h, &mut players, |cx| goal.tick(cx));
    assert!(!cat_mob(&mut h).in_sitting_pose);
    assert!(!cat_mob(&mut h).lying);
    assert!(!cat_mob(&mut h).relax_state_one);
    assert_eq!(goal.on_bed_ticks, 3);
}

#[test]
fn m11d_ct_ocelot_attack_bites_in_reach() {
    let mut h = Harness::new("minecraft:ocelot", Vec3::new(0.5, 64.0, 0.5));
    let prey = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(1.5, 64.0, 0.5));
    let mut goal = OcelotAttack::default();
    h.run(|cx| {
        cx.mob.set_target(
            Some(crate::entity::EntityRef::Stored(prey)),
            crate::hooks::TargetReason::ClosestEntity,
        );
    });
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.attack_time, 20, "a bite in reach starts the cooldown");
}
