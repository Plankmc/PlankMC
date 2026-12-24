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

#[test]
fn teleport_towards_draws_stay_pinned() {
    // The direction is normalised before any draw; the destination draws land in
    // double, int, double order around it.
    let mut world = MemoryWorld::new();
    floor(&mut world, 40);
    let id = world.add_mob("minecraft:enderman", AT);
    let height = with_cx(&mut world, id, |cx| f64::from(cx.base().height));
    let target = LivingFacts {
        entity: EntityRef::Player(PLAYER),
        type_id: crate::entity::types::type_id("minecraft:player").expect("player type"),
        pos: Vec3::new(20.5, 64.0, 0.5),
        eye_pos: Vec3::new(20.5, 65.62, 0.5),
        bounding_box: plank_data::shapes::Aabb::default(),
        alive: true,
        spectator: false,
        creative: false,
        invulnerable: false,
        is_player: true,
        baby: false,
        in_water: false,
        sprinting: false,
        invisible: false,
        silent: false,
        sneaking: false,
        head: plank_items::ItemId::AIR,
        hands: [plank_items::ItemId::AIR; 2],
        in_love: false,
        last_hurt_by: None,
    };
    let mut tested = 0;
    for seed in [42_i64, -7, 2024, 7, 99, 12_345, 555, 31_337] {
        let mut expect = JavaRandom::new(seed).with_float_double();
        let dir = normalize(Vec3::new(
            AT.x - target.pos.x,
            AT.y + height * 0.5 - target.eye_pos.y,
            AT.z - target.pos.z,
        ));
        let x = AT.x + (expect.next_double() - 0.5) * 8.0 - dir.x * 16.0;
        let y = AT.y + f64::from(expect.next_int(16) - 8) - dir.y * 16.0;
        let z = AT.z + (expect.next_double() - 0.5) * 8.0 - dir.z * 16.0;
        // A candidate below the floor top is refused by the downward landing scan.
        if y < 65.0 {
            continue;
        }
        world.context().entities.get_mut(id).unwrap().base.pos = AT;
        world.seed_randoms(seed, 1, 2);
        assert!(
            with_cx(&mut world, id, |cx| teleport_towards(cx, None, &target)),
            "seed {seed}"
        );
        let pos = world.context_ref().entities.get(id).unwrap().base.pos;
        // The x/z carry the draws exactly; the landing scan keeps the candidate's
        // fractional height above the floor.
        assert_eq!((pos.x, pos.z), (x, z), "seed {seed}");
        assert!((64.0..65.0).contains(&pos.y), "seed {seed}: {pos:?}");
        tested += 1;
        if tested == 3 {
            break;
        }
    }
    assert_eq!(tested, 3);
}

#[test]
fn daylight_escape_roll_and_guards_stay_pinned() {
    let setup = || {
        let mut world = MemoryWorld::new();
        floor(&mut world, 40);
        world.light_all();
        let id = world.add_mob("minecraft:enderman", AT);
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .tick_count = 1000;
        world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 10.5)));
        mob_mut(&mut world, id).mob.target = Some(EntityRef::Player(PLAYER));
        (world, id)
    };
    let (mut world, id) = setup();
    let light = with_cx(&mut world, id, |cx| light_value(cx));
    assert!(light > 0.5, "bright enough: {light}");
    let threshold = (light - 0.4) * 2.0;
    let (mut win, mut lose) = (None, None);
    for seed in 0..100_000_i64 {
        let roll = JavaRandom::new(seed).with_float_double().next_float() * 30.0;
        if roll < threshold {
            win.get_or_insert(seed);
        } else {
            lose.get_or_insert(seed);
        }
        if win.is_some() && lose.is_some() {
            break;
        }
    }
    let win = win.expect("a winning roll");
    let lose = lose.expect("a losing roll");
    world.seed_randoms(win, 1, 2);
    with_ai(&mut world, id, custom_server_ai_step);
    assert_eq!(
        mob(&world, id).mob.target,
        None,
        "a winning roll clears the target"
    );
    // A losing roll keeps the target and the place.
    let (mut world, id) = setup();
    world.seed_randoms(lose, 1, 2);
    with_ai(&mut world, id, custom_server_ai_step);
    assert_eq!(mob(&world, id).mob.target, Some(EntityRef::Player(PLAYER)));
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.pos, AT);
    // A recent target change returns behind the guard: no draw is consumed.
    let (mut world, id) = setup();
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 10;
    world.seed_randoms(win, 1, 2);
    with_ai(&mut world, id, custom_server_ai_step);
    assert_eq!(mob(&world, id).mob.target, Some(EntityRef::Player(PLAYER)));
    let drawn = with_cx(&mut world, id, |cx| cx.e().next_float());
    let fresh = JavaRandom::new(win).with_float_double().next_float();
    assert_eq!(drawn, fresh, "no draw behind the guard");
}

#[test]
fn freeze_goal_stores_target_then_guards_range() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 40);
    world.light_all();
    // A staring player 30 blocks out: stored first, then refused by the range guard
    // (the stare test never runs out of range).
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 30.5)));
    let dy = 64.0 + 2.55 - (64.0 + 1.62);
    #[allow(clippy::cast_possible_truncation)]
    let pitch = (-(f64::atan2(dy, 30.0)).to_degrees()) as f32;
    let player = world.memory_players_mut().get_mut(PLAYER).unwrap();
    player.yaw = 180.0;
    player.pitch = pitch;
    let id = world.add_mob("minecraft:enderman", AT);
    mob_mut(&mut world, id).mob.target = Some(EntityRef::Player(PLAYER));
    let mut goal = FreezeWhenLookedAt::default();
    assert!(!with_ai(&mut world, id, |cx| goal.can_use(cx)));
    assert_eq!(
        goal.target,
        Some(EntityRef::Player(PLAYER)),
        "stored before the range guard"
    );
    // In range and stared at: usable.
    staring_player(&mut world, 180.0);
    assert!(with_ai(&mut world, id, |cx| goal.can_use(cx)));
    // A non-player target is refused without the later tests (and still stored).
    let other = world.add_mob("minecraft:enderman", Vec3::new(2.5, 64.0, 0.5));
    mob_mut(&mut world, id).mob.target = Some(EntityRef::Stored(other));
    assert!(!with_ai(&mut world, id, |cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Stored(other)));
}

#[test]
fn look_goal_chases_after_the_wait_and_counts_below_it() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 40);
    world.light_all();
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 30.5)));
    let id = world.add_mob("minecraft:enderman", AT);
    mob_mut(&mut world, id).mob.target = Some(EntityRef::Player(PLAYER));
    let mut goal = LookForPlayer {
        target: Some(EntityRef::Player(PLAYER)),
        ..Default::default()
    };
    // Below the wait the far counter climbs and nothing moves (post-increment read).
    with_ai(&mut world, id, |cx| goal.tick(cx));
    assert_eq!(goal.teleport_time, 1);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.pos, AT);
    // At the wait it steps towards the player and the counter resets.
    goal.teleport_time = crate::entity::ai::goal::reduced_tick_delay(30);
    world.seed_randoms(123, 1, 2);
    with_ai(&mut world, id, |cx| goal.tick(cx));
    assert_eq!(goal.teleport_time, 0);
    let pos = world.context_ref().entities.get(id).unwrap().base.pos;
    assert!(pos.z > AT.z + 8.0, "stepped towards: {pos:?}");
}

#[test]
fn look_goal_continues_on_a_live_target_without_a_pending_player() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 12);
    world.light_all();
    // Facing away: continuation in the target branch does not consult the stare.
    staring_player(&mut world, 0.0);
    let id = world.add_mob("minecraft:enderman", AT);
    let mut goal = LookForPlayer::default();
    assert!(
        !with_ai(&mut world, id, |cx| goal.can_continue(cx)),
        "nothing remembered"
    );
    let mut engaged = LookForPlayer {
        target: Some(EntityRef::Player(PLAYER)),
        ..Default::default()
    };
    assert!(with_ai(&mut world, id, |cx| engaged.can_continue(cx)));
}

/// The take posts `block_destroy` with the block as it was; the leave posts `block_place`
/// with the block placed. Both at the block centre, from the enderman.
#[test]
fn moving_a_block_posts_its_game_events() {
    use crate::world::game_event::GameEvent;
    use crate::world::game_event::events::block_center;

    let seed = 42;
    let at = goal_pos(seed, 4.0, 3.0);
    let original = plank_data::blocks::block("minecraft:grass_block")
        .and_then(|block| block.state_with(&[("snowy", "true")]))
        .expect("snowy grass");
    let mut world = MemoryWorld::new();
    world.put(at, original);
    let id = world.add_mob("minecraft:enderman", AT);
    world.seed_randoms(seed, 1, 2);
    world.listen(BlockPos::new(0, 64, 0), 16);
    with_ai(&mut world, id, |cx| EndermanGoal::TakeBlock.tick(cx));
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].event, GameEvent::BLOCK_DESTROY);
    assert_eq!(posts[0].origin, block_center(at));
    assert_eq!(posts[0].context.source, Some(EntityRef::Stored(id)));
    assert_eq!(posts[0].context.affected_state, Some(original));

    let seed = (0..1000)
        .find(|&seed| goal_pos(seed, 2.0, 2.0).y == 64)
        .expect("a seed at the floor");
    let at = goal_pos(seed, 2.0, 2.0);
    let grass = state("grass_block");
    let mut world = MemoryWorld::new();
    floor(&mut world, 4);
    let id = world.add_mob("minecraft:enderman", AT);
    with_cx(&mut world, id, |cx| set_carried(cx, Some(grass)));
    world.seed_randoms(seed, 1, 2);
    world.listen(BlockPos::new(0, 64, 0), 16);
    with_ai(&mut world, id, |cx| EndermanGoal::LeaveBlock.tick(cx));
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].event, GameEvent::BLOCK_PLACE);
    assert_eq!(posts[0].origin, block_center(at));
    assert_eq!(posts[0].context.source, Some(EntityRef::Stored(id)));
    assert_eq!(posts[0].context.affected_state, Some(grass));
}

#[test]
fn structure_gm32_look_goal_wait_skips_the_rest_of_the_tick() {
    let mut world = MemoryWorld::new();
    floor(&mut world, 12);
    world.light_all();
    staring_player(&mut world, 180.0);
    let id = world.add_mob("minecraft:enderman", AT);
    let mut goal = LookForPlayer {
        target: Some(EntityRef::Player(PLAYER)),
        pending: Some(EntityRef::Player(PLAYER)),
        aggro_time: 2,
        teleport_time: 7,
        ..Default::default()
    };
    with_ai(&mut world, id, |cx| goal.tick(cx));
    // The mob has no target yet, so the remembered one is dropped before the countdown.
    assert_eq!(goal.target, None);
    assert_eq!(goal.pending, Some(EntityRef::Player(PLAYER)));
    assert_eq!((goal.aggro_time, goal.teleport_time), (1, 7));
    with_ai(&mut world, id, |cx| goal.tick(cx));
    assert_eq!(goal.target, Some(EntityRef::Player(PLAYER)));
    assert_eq!(goal.pending, None);
    assert_eq!((goal.aggro_time, goal.teleport_time), (0, 7));
    assert_eq!(
        mob_mut(&mut world, id).mob.target,
        Some(EntityRef::Player(PLAYER))
    );
    // Stared at: the far counter restarts and does not count.
    with_ai(&mut world, id, |cx| goal.tick(cx));
    assert_eq!(goal.teleport_time, 0);
}
