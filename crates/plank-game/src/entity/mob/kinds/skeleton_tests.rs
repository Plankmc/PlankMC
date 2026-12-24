//! ZS's skeleton suite: goal wiring, `reassessWeaponGoal`, the stray tracker and the living
//! flags.

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::goal::selector::GoalSelector;
use crate::entity::mob::spawn;
use crate::entity::players::NoPlayers;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn names(selector: &GoalSelector) -> Vec<(i32, &'static str)> {
    selector
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect()
}

fn with_cx<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    f(&mut cx)
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn weapon_goal(world: &MemoryWorld, id: i32) -> GoalKind {
    mob(world, id)
        .ai
        .as_deref()
        .unwrap()
        .goals
        .goals
        .last()
        .unwrap()
        .goal
        .clone()
}

/// A8.2: the goals in insertion order with the constructor's melee goal last (the oracle's
/// `U` lines: priority 4 with no class name).
#[test]
fn goals_follow_the_insertion_order() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:skeleton", AT);
    let ai = mob(&world, id).ai.as_deref().unwrap();
    assert_eq!(
        names(&ai.goals),
        vec![
            (2, "RestrictSunGoal"),
            (3, "FleeSunGoal"),
            (3, "AvoidEntityGoal"),
            (5, "WaterAvoidingRandomStrollGoal"),
            (6, "LookAtPlayerGoal"),
            (6, "RandomLookAroundGoal"),
            (4, ""),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        vec![
            (1, "HurtByTargetGoal"),
            (2, "NearestAttackableTargetGoal"),
            (3, "NearestAttackableTargetGoal"),
            (3, "NearestAttackableTargetGoal"),
        ]
    );
}

/// `reassessWeaponGoal`: a bow gives the bow goal (40 ticks on normal, 20 on hard, read at
/// that moment), moved to the end; no bow gives the melee goal back.
#[test]
fn reassess_weapon_goal_follows_the_bow() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let id = world.add_mob("minecraft:skeleton", AT);
    mob_mut(&mut world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, item("minecraft:bow"));
    spawn::on_added(&mut world, id);
    assert!(matches!(
        weapon_goal(&world, id),
        GoalKind::RangedBowAttack(goal) if goal.attack_interval_min == 40
    ));
    assert_eq!(
        names(&mob(&world, id).ai.as_deref().unwrap().goals).len(),
        7,
        "one weapon goal"
    );
    world.context().environment.difficulty = 3;
    spawn::on_added(&mut world, id);
    assert!(matches!(
        weapon_goal(&world, id),
        GoalKind::RangedBowAttack(goal) if goal.attack_interval_min == 20
    ));
    // A bow in the off hand counts too.
    let record = mob_mut(&mut world, id);
    record
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, ItemStack::EMPTY);
    record
        .mob
        .equipment
        .set(EquipmentSlot::Offhand, item("minecraft:bow"));
    spawn::on_added(&mut world, id);
    assert!(matches!(
        weapon_goal(&world, id),
        GoalKind::RangedBowAttack(_)
    ));
    mob_mut(&mut world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Offhand, item("minecraft:iron_sword"));
    spawn::on_added(&mut world, id);
    assert!(matches!(
        weapon_goal(&world, id),
        GoalKind::MeleeAttack(goal) if goal.kind == MeleeKind::Skeleton
    ));
}

/// An equip while the AI is out (the mob's own tick) goes through the inbox.
#[test]
fn detached_equip_is_noted() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:skeleton", AT);
    world.context().mob_tick.detached = Some(id);
    with_cx(&mut world, id, |cx| {
        on_equip(None, cx, EquipmentSlot::Mainhand);
    });
    assert_eq!(
        mob(&world, id).mob.ai_inbox,
        vec![AiNote::Equipped(EquipmentSlot::Mainhand)]
    );
}

/// `Skeleton.canFreeze` is false: in powder snow a skeleton never builds frozen ticks (it
/// converts instead), where a zombie does.
#[test]
fn skeleton_never_freezes_in_powder_snow() {
    let mut world = MemoryWorld::new();
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in [0, 4] {
        world.put(BlockPos::new(x, 63, 0), stone);
        world.put(BlockPos::new(x, 64, 0), snow);
    }
    let skeleton = world.add_mob("minecraft:skeleton", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(4.5, 64.0, 0.5));
    assert!(!crate::entity::mob::tick::can_freeze(
        world
            .context_ref()
            .entities
            .get(skeleton)
            .unwrap()
            .base
            .type_id,
        mob(&world, skeleton),
        false
    ));
    world.step(20);
    let frozen = |id: i32| {
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .ticks_frozen
    };
    assert_eq!(frozen(skeleton), 0);
    assert!(frozen(zombie) > 0);
}

/// `ConversionType.convertCommon`: a converted mob keeps its scoreboard team (the new
/// UUID joins the captured team, the old UUID leaves it).
#[test]
fn a_converted_skeleton_keeps_its_team_as_a_stray() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:skeleton", AT);
    let holder =
        crate::lockstep::java_uuid(world.context_ref().entities.get(id).unwrap().base.uuid);
    let mut board = crate::scoreboard::Scoreboard::new();
    board.add_team(crate::scoreboard::Team::new("red"));
    board.join_team(&holder, "red");
    world.context().teams = crate::scoreboard::TeamRules::from_scoreboard(&board);
    let team_id = world
        .context_ref()
        .teams
        .member_id(&holder)
        .expect("the skeleton is on red");
    let stray_type = crate::entity::types::type_id("minecraft:stray").unwrap();
    let stray = with_cx(&mut world, id, |cx| {
        crate::entity::mob::convert::convert_to_with(
            cx,
            stray_type,
            crate::hooks::TransformReason::Frozen,
            crate::entity::mob::convert::ConversionParams::single(true, true),
            |_, _| {},
        )
    })
    .expect("the stray");
    let stray_holder =
        crate::lockstep::java_uuid(world.context_ref().entities.get(stray).unwrap().base.uuid);
    assert_eq!(
        world.context_ref().teams.member_id(&stray_holder),
        Some(team_id),
        "the stray is on red"
    );
    assert_eq!(
        world.context_ref().teams.member_id(&holder),
        None,
        "the skeleton left the team"
    );
    assert_eq!(
        world.context_ref().pending_team_transfers,
        vec![crate::scoreboard::TeamTransfer {
            from: holder,
            to: stray_holder,
            team: "red".to_owned(),
        }],
        "the move is queued for the board"
    );
}

/// The bow's draw pose: the living flags follow the use state into the synched data.
#[test]
fn living_flags_follow_the_bow_draw() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:skeleton", AT);
    let type_id = world.context_ref().entities.get(id).unwrap().base.type_id;
    let slot = index(type_id, "DATA_LIVING_ENTITY_FLAGS").unwrap();
    mob_mut(&mut world, id).living.use_state.start(
        crate::interaction::place_context::Hand::Off,
        item("minecraft:bow"),
        72_000,
    );
    with_cx(&mut world, id, ai_step);
    let data = &world.context_ref().entities.get(id).unwrap().base.data;
    assert_eq!(data.get(slot), Some(&DataValue::Byte(3)));
    mob_mut(&mut world, id).living.use_state.stop();
    with_cx(&mut world, id, ai_step);
    let data = &world.context_ref().entities.get(id).unwrap().base.data;
    assert_eq!(data.get(slot), Some(&DataValue::Byte(2)));
}

/// `Skeleton.tick` runs the freezing tracker before `super.tick`, so it reads the powder snow
/// flag of the tick before: the stray appears on tick 443 (1 tick unflagged, 141 freezing,
/// 301 converting).
#[test]
fn a_skeleton_freezes_into_a_stray_on_tick_443() {
    let mut world = MemoryWorld::new();
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 62, z), stone);
            world.put(BlockPos::new(x, 63, z), snow);
            world.put(BlockPos::new(x, 64, z), snow);
        }
    }
    world.add_mob("minecraft:skeleton", AT);
    // A player keeps the skeleton in its activation range, out of its sight range.
    world.add_player(crate::world::PlayerFacts::standing(
        9,
        Vec3::new(24.5, 65.0, 0.5),
    ));
    let stray = crate::entity::types::type_id("minecraft:stray").unwrap();
    let converted = (1..=600).find(|_| {
        world.step(1);
        world
            .context_ref()
            .entities
            .iter()
            .any(|e| e.base.type_id == stray)
    });
    assert_eq!(converted, Some(443));
}
