//! ES's enderman suite: goals, codec and synched data, staring, target flags, teleport
//! landing and rejection, projectile evasion, water damage and the carried block.

use std::sync::Arc;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::goal::selector::GoalSelector;
use crate::entity::players::NoPlayers;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::util::java_random::JavaRandom;
use crate::world::PlayerFacts;
use crate::world::memory::{MemoryPlayers, MemoryWorld};

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);
const PLAYER: i32 = 7;

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

/// A stone floor under y 64 for x and z in `-r..r`.
fn floor(world: &mut MemoryWorld, r: i32) {
    for x in -r..r {
        for z in -r..r {
            world.put(BlockPos::new(x, 63, z), state("stone"));
        }
    }
}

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

fn enderman(world: &MemoryWorld, id: i32) -> &EndermanData {
    data(mob(world, id)).expect("an enderman")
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

/// `f` with the memory players as the port.
fn with_players<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = std::mem::take(world.memory_players_mut());
    let result = {
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        f(&mut cx)
    };
    *world.memory_players_mut() = players;
    result
}

/// `f` with the goals' context of the mob (its AI out of the record meanwhile).
fn with_ai<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut AiCx<'_, '_>) -> R) -> R {
    let mut ai = mob_mut(world, id).ai.take().expect("the AI");
    let mut players: MemoryPlayers = std::mem::take(world.memory_players_mut());
    let result = {
        let mut mob_cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        let (_, _, _, mut parts) = ai.split();
        let mut cx = parts.cx(&mut mob_cx);
        f(&mut cx)
    };
    *world.memory_players_mut() = players;
    mob_mut(world, id).ai = Some(ai);
    result
}

fn names(selector: &GoalSelector) -> Vec<(i32, &'static str)> {
    selector
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect()
}

#[test]
fn goals_follow_the_insertion_order() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:enderman", AT);
    let ai = mob(&world, id).ai.as_deref().expect("the AI");
    assert_eq!(
        names(&ai.goals),
        vec![
            (0, "FloatGoal"),
            (1, "EndermanFreezeWhenLookedAt"),
            (2, "MeleeAttackGoal"),
            (7, "WaterAvoidingRandomStrollGoal"),
            (8, "LookAtPlayerGoal"),
            (8, "RandomLookAroundGoal"),
            (10, "EndermanLeaveBlockGoal"),
            (11, "EndermanTakeBlockGoal"),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        vec![
            (1, "EndermanLookForPlayerGoal"),
            (2, "HurtByTargetGoal"),
            (3, "NearestAttackableTargetGoal"),
            (4, "ResetUniversalAngerTargetGoal"),
        ]
    );
}

#[test]
fn carried_block_and_anger_round_trip_and_sync() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:enderman", AT);
    let grass = state("grass_block");
    with_cx(&mut world, id, |cx| set_carried(cx, Some(grass)));
    {
        let Species::Enderman(data) = &mut mob_mut(&mut world, id).species else {
            unreachable!()
        };
        data.anger.end_time = 1234;
        data.anger.angry_at = Some(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
    }
    let type_id = world.context_ref().entities.get(id).unwrap().base.type_id;
    let slot = index(type_id, "DATA_CARRY_STATE").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(slot),
        Some(&DataValue::Encoded(super::super::cow::varint(usize::from(
            grass
        ))))
    );
    let mut out = Compound::new();
    enderman(&world, id).save(&mut out);
    assert_eq!(
        out.get("carriedBlockState"),
        Some(&crate::entity::nbt::state_tag(grass))
    );
    assert_eq!(out.long("anger_end_time"), Some(1234));
    assert_eq!(
        out.int_array("angry_at"),
        Some(&[0x0102_0304, 0x0506_0708, 0x090a_0b0c, 0x0d0e_0f10][..])
    );
    let mut loaded = EndermanData::default();
    loaded.load(&out);
    assert_eq!(loaded.carried, Some(grass));
    assert_eq!(loaded.anger.end_time, 1234);
    assert_eq!(loaded.anger.angry_at, enderman(&world, id).anger.angry_at);
    assert!(loaded.anger.initial_pending);
    // An air state reads as nothing carried; no anger keys read as −1 and none.
    let mut air = Compound::new();
    air.insert("carriedBlockState", Tag::String("minecraft:air".into()));
    let mut loaded = EndermanData::default();
    loaded.load(&air);
    assert_eq!(loaded.carried, None);
    assert_eq!(loaded.anger.end_time, -1);
    assert_eq!(loaded.anger.angry_at, None);
    // Carrying a block keeps it from despawning far away.
    assert!(requires_custom_persistence_of(mob(&world, id)));
}

fn requires_custom_persistence_of(mob: &Mob) -> bool {
    data(mob).is_some_and(|data| data.carried.is_some())
}

#[test]
fn a_target_sets_creepy_and_the_attacking_speed() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 5.5)));
    let id = world.add_mob("minecraft:enderman", AT);
    with_players(&mut world, id, |cx| {
        assert!(cx.set_target(Some(EntityRef::Player(PLAYER)), TargetReason::ClosestPlayer));
    });
    let m = mob(&world, id);
    assert!(data(m).unwrap().creepy);
    assert!(m.living.attributes.has_modifier(MOVEMENT_SPEED, ATTACKING));
    let type_id = world.context_ref().entities.get(id).unwrap().base.type_id;
    let creepy = index(type_id, "DATA_CREEPY").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(creepy),
        Some(&DataValue::Boolean(true))
    );
    with_players(&mut world, id, |cx| {
        assert!(cx.set_target(None, TargetReason::ForgotTarget));
    });
    let m = mob(&world, id);
    assert!(!data(m).unwrap().creepy);
    assert!(!m.living.attributes.has_modifier(MOVEMENT_SPEED, ATTACKING));
}

/// A player 10 blocks south looking north at the enderman's eyes.
fn staring_player(world: &mut MemoryWorld, yaw: f32) {
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 10.5)));
    let dy = 64.0 + 2.55 - (64.0 + 1.62);
    #[allow(clippy::cast_possible_truncation)]
    let pitch = (-(f64::atan2(dy, 10.0)).to_degrees()) as f32;
    let player = world.memory_players_mut().get_mut(PLAYER).unwrap();
    player.yaw = yaw;
    player.pitch = pitch;
}

#[test]
fn staring_needs_the_eyes_and_no_pumpkin() {
    let mut world = MemoryWorld::new();
    staring_player(&mut world, 180.0);
    let id = world.add_mob("minecraft:enderman", AT);
    assert!(with_players(&mut world, id, |cx| stared_at_by(cx, PLAYER)));
    // Looking away.
    world.memory_players_mut().get_mut(PLAYER).unwrap().yaw = 0.0;
    assert!(!with_players(&mut world, id, |cx| stared_at_by(cx, PLAYER)));
    // A carved pumpkin on the head disguises the stare.
    world.memory_players_mut().get_mut(PLAYER).unwrap().yaw = 180.0;
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 10.5));
    facts.head = ItemId::from_name("minecraft:carved_pumpkin").unwrap();
    let (yaw, pitch) = {
        let p = world.memory_players().get(PLAYER).unwrap();
        (p.yaw, p.pitch)
    };
    world.add_player(facts);
    let p = world.memory_players_mut().get_mut(PLAYER).unwrap();
    p.yaw = yaw;
    p.pitch = pitch;
    assert!(!with_players(&mut world, id, |cx| stared_at_by(cx, PLAYER)));
    // A wall between them blocks it.
    let mut world = MemoryWorld::new();
    staring_player(&mut world, 180.0);
    let id = world.add_mob("minecraft:enderman", AT);
    for y in 64..68 {
        world.put(BlockPos::new(0, y, 5), state("stone"));
    }
    assert!(!with_players(&mut world, id, |cx| stared_at_by(cx, PLAYER)));
}

#[test]
fn the_attack_player_hook_decides_the_stare() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    staring_player(&mut world, 0.0);
    let id = world.add_mob("minecraft:enderman", AT);
    assert!(!with_players(&mut world, id, |cx| is_being_stared_by(
        cx, PLAYER
    )));
    hooks.answer(HookId::EndermanAttackPlayer, Answer::Bool(true));
    assert!(with_players(&mut world, id, |cx| is_being_stared_by(
        cx, PLAYER
    )));
    assert_eq!(hooks.calls_of(HookId::EndermanAttackPlayer).len(), 2);
}

#[test]
fn the_look_for_player_goal_turns_then_targets_a_staring_player() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 12);
    world.light_all();
    staring_player(&mut world, 180.0);
    let id = world.add_mob("minecraft:enderman", AT);
    let mut goal = LookForPlayer::default();
    assert!(with_ai(&mut world, id, |cx| goal.can_use(cx)));
    assert_eq!(goal.pending, Some(EntityRef::Player(PLAYER)));
    with_ai(&mut world, id, |cx| goal.start(cx));
    assert!(enderman(&world, id).stared_at);
    // `adjustedTickDelay(5)` = 3 ticks of turning, then the target.
    for _ in 0..3 {
        assert!(with_ai(&mut world, id, |cx| goal.can_continue(cx)));
        with_ai(&mut world, id, |cx| goal.tick(cx));
    }
    assert_eq!(mob(&world, id).mob.target, Some(EntityRef::Player(PLAYER)));
    assert!(enderman(&world, id).creepy);
}

#[test]
fn teleports_land_on_the_first_floor_below() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 8);
    let id = world.add_mob("minecraft:enderman", AT);
    let landed = with_cx(&mut world, id, |cx| teleport_to(cx, None, 2.5, 70.0, 2.5));
    assert!(landed);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.pos, Vec3::new(2.5, 64.0, 2.5));
    let events = world.context().events.entities.take();
    assert!(events.iter().any(|e| matches!(
        e,
        EntityEvent::EntityEvent { id: who, event: TELEPORT_EVENT } if *who == id
    )));
    let level: Vec<(i32, BlockPos, i32)> = world
        .context()
        .events
        .drain()
        .filter_map(|e| match e {
            WorldEvent::LevelEvent {
                event, pos, data, ..
            } => Some((event, pos, data)),
            _ => None,
        })
        .collect();
    let packed = (0x81 << 16) | (0x7f << 8) | 0x81;
    assert_eq!(
        level,
        vec![(TELEPORT_LEVEL_EVENT, BlockPos::new(0, 64, 0), packed)]
    );
}

#[test]
fn teleports_refuse_water_avoided_blocks_and_cancelled_hooks() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 8);
    // Water on the floor: the box would hold a liquid.
    world.put(BlockPos::new(5, 64, 5), state("water"));
    // Bedrock as the floor.
    world.put(BlockPos::new(-3, 63, -3), state("bedrock"));
    let id = world.add_mob("minecraft:enderman", AT);
    assert!(!with_cx(&mut world, id, |cx| teleport_to(
        cx, None, 5.5, 70.0, 5.5
    )));
    assert!(!with_cx(&mut world, id, |cx| teleport_to(
        cx, None, -2.5, 70.0, -2.5
    )));
    // No floor at all.
    assert!(!with_cx(&mut world, id, |cx| teleport_to(
        cx, None, 40.5, 70.0, 40.5
    )));
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityTeleport, Answer::Cancel);
    world.context().hooks = hooks.clone();
    assert!(!with_cx(&mut world, id, |cx| teleport_to(
        cx, None, 2.5, 70.0, 2.5
    )));
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.pos, AT);
    assert_eq!(hooks.calls_of(HookId::EntityTeleport).len(), 1);
}

#[test]
fn projectiles_make_it_teleport_without_damage() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 40);
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    let id = world.add_mob("minecraft:enderman", AT);
    let health = mob(&world, id).living.health;
    let outcome = super::super::super::living::hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:arrow"),
        5.0,
    );
    assert!(!outcome.hurt);
    assert_eq!(mob(&world, id).living.health, health);
    assert_ne!(world.context_ref().entities.get(id).unwrap().base.pos, AT);
    let calls = hooks.calls_of(HookId::EndermanEscape);
    assert_eq!(calls.len(), 1);
    // A cancelled escape keeps it in place, still unhurt.
    hooks.answer(HookId::EndermanEscape, Answer::Cancel);
    let before = world.context_ref().entities.get(id).unwrap().base.pos;
    let outcome = super::super::super::living::hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:arrow"),
        5.0,
    );
    assert!(!outcome.hurt);
    assert_eq!(
        world.context_ref().entities.get(id).unwrap().base.pos,
        before
    );
}

#[test]
fn water_hurts_it() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EndermanEscape, Answer::Cancel);
    world.context().hooks = hooks;
    let id = world.add_mob("minecraft:enderman", AT);
    let health = mob(&world, id).living.health;
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    with_cx(&mut world, id, hurt_by_water);
    assert_eq!(mob(&world, id).living.health, health - 1.0);
}

/// The `E` draws of a block goal's position: `(x, y, z)` with the spreads given.
fn goal_pos(seed: i64, spread: f64, up: f64) -> BlockPos {
    let mut e = JavaRandom::new(seed);
    let x = (AT.x - spread / 2.0 + e.next_double() * spread).floor();
    let y = (AT.y + e.next_double() * up).floor();
    let z = (AT.z - spread / 2.0 + e.next_double() * spread).floor();
    #[allow(clippy::cast_possible_truncation)]
    BlockPos::new(x as i32, y as i32, z as i32)
}

#[test]
fn the_take_goal_picks_up_a_holdable_block() {
    let seed = 42;
    let at = goal_pos(seed, 4.0, 3.0);
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    world.put(at, state("grass_block"));
    let id = world.add_mob("minecraft:enderman", AT);
    world.seed_randoms(seed, 1, 2);
    with_ai(&mut world, id, |cx| EndermanGoal::TakeBlock.tick(cx));
    assert_eq!(enderman(&world, id).carried, Some(state("grass_block")));
    assert_eq!(world.state(at), 0);
    assert_eq!(hooks.calls_of(HookId::EntityChangeBlock).len(), 1);
    // A cancelled change keeps the block.
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
    world.context().hooks = hooks;
    world.put(at, state("grass_block"));
    let id = world.add_mob("minecraft:enderman", AT);
    world.seed_randoms(seed, 1, 2);
    with_ai(&mut world, id, |cx| EndermanGoal::TakeBlock.tick(cx));
    assert_eq!(enderman(&world, id).carried, None);
    assert_eq!(world.state(at), state("grass_block"));
}

#[test]
fn the_leave_goal_places_the_block_on_a_full_floor() {
    let seed = (0..1000)
        .find(|&seed| goal_pos(seed, 2.0, 2.0).y == 64)
        .expect("a seed at the floor");
    let at = goal_pos(seed, 2.0, 2.0);
    let mut world = MemoryWorld::new();
    floor(&mut world, 4);
    let id = world.add_mob("minecraft:enderman", AT);
    let grass = state("grass_block");
    with_cx(&mut world, id, |cx| set_carried(cx, Some(grass)));
    world.seed_randoms(seed, 1, 2);
    with_ai(&mut world, id, |cx| EndermanGoal::LeaveBlock.tick(cx));
    assert_eq!(world.state(at), grass);
    assert_eq!(enderman(&world, id).carried, None);
}

#[test]
fn a_carried_block_drops_as_if_silk_touched() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:enderman", AT);
    with_cx(&mut world, id, |cx| {
        set_carried(cx, Some(state("grass_block")));
    });
    let mut items = Vec::new();
    capture_carried_drops(&mut world, id, &mut items);
    let names: Vec<&str> = items.iter().map(|stack| stack.item().name()).collect();
    assert_eq!(names, vec!["minecraft:grass_block"]);
}
