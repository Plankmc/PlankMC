//! ES's slime suite: size state, codec, the finalize draws, the spawn rule, hopping, squish,
//! touch damage and the atomic split.

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::RemovalReason;
use crate::entity::ai::goal::selector::GoalSelector;
use crate::entity::mob::spawn::SpawnGroupData;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, Observed};
use crate::util::java_random::JavaRandom;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn ty() -> i32 {
    crate::entity::types::type_id("minecraft:slime").unwrap()
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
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

fn slime(world: &MemoryWorld, id: i32) -> &SlimeData {
    data(&mob(world, id).species).expect("a slime")
}

/// A slime of `size` added at `at`.
fn add_slime(world: &mut MemoryWorld, size: i32, at: Vec3) -> i32 {
    let mut entity = spawn::create(world, ty(), at);
    set_size_entity(&mut entity, size, true);
    crate::entity::add_fresh_entity(world, entity)
}

fn slimes(world: &MemoryWorld) -> Vec<i32> {
    let mut ids: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(&e.kind, EntityKind::Mob(m) if matches!(m.species, Species::Slime(_))))
        .map(|e| e.base.id)
        .collect();
    ids.sort_unstable();
    ids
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
    let id = world.add_mob("minecraft:slime", AT);
    let ai = mob(&world, id).ai.as_deref().expect("the AI");
    assert_eq!(
        names(&ai.goals),
        vec![
            (1, "CubeMobFloatGoal"),
            (4, "CubeMobRandomDirectionGoal"),
            (5, "CubeMobKeepOnJumpingGoal"),
            (2, "CubeMobAttackGoal"),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        vec![
            (1, "NearestAttackableTargetGoal"),
            (3, "NearestAttackableTargetGoal"),
        ]
    );
    assert!(crate::entity::ai::Navigator::can_float(&ai.navigation));
}

#[test]
fn the_size_drives_box_attributes_and_synched_data() {
    let mut world = MemoryWorld::new();
    let id = add_slime(&mut world, 4, AT);
    let entity = world.context_ref().entities.get(id).unwrap();
    assert!((entity.base.width - 2.08).abs() < 1.0e-5);
    assert!((entity.base.height - 2.08).abs() < 1.0e-5);
    let m = mob(&world, id);
    assert_eq!(m.living.attributes.base("minecraft:max_health"), 16.0);
    assert_eq!(m.living.health, 16.0);
    assert_eq!(
        m.living.attributes.base("minecraft:movement_speed"),
        f64::from(0.2_f32 + 0.1_f32 * 4.0)
    );
    assert_eq!(m.living.attributes.base("minecraft:attack_damage"), 4.0);
    assert_eq!(xp_reward(&m.species), Some(4));
    let slot = index(ty(), "ID_SIZE").unwrap();
    assert_eq!(entity.base.data.get(slot), Some(&DataValue::Int(4)));
    // Clamped to 1..=127.
    let mut entity = spawn::create(&mut world, ty(), AT);
    set_size_entity(&mut entity, 500, true);
    let EntityKind::Mob(m) = &entity.kind else {
        unreachable!()
    };
    assert_eq!(data(&m.species).unwrap().size, MAX_SIZE);
}

#[test]
fn the_codec_keeps_size_ground_and_wander() {
    let mut world = MemoryWorld::new();
    let id = add_slime(&mut world, 2, AT);
    if let Some(data) = data_mut(&mut mob_mut(&mut world, id).species) {
        data.was_on_ground = true;
        data.can_wander = false;
    }
    let mut out = Compound::new();
    slime(&world, id).save(&mut out);
    assert_eq!(out.int("Size"), Some(1));
    assert_eq!(out.boolean("wasOnGround"), Some(true));
    assert_eq!(out.boolean("Paper.canWander"), Some(false));
    let mut loaded = SlimeData::default();
    loaded.load(&out);
    assert_eq!(
        (loaded.size, loaded.was_on_ground, loaded.can_wander),
        (2, true, false)
    );
    // `read_size` sets the attributes of the stored size (a summon with only `Size`).
    let mut fresh = spawn::create(&mut world, ty(), AT);
    let EntityKind::Mob(m) = &mut fresh.kind else {
        unreachable!()
    };
    let mut stored = Compound::new();
    stored.insert("Size", 2);
    read_size(m, &stored);
    assert_eq!(data(&m.species).unwrap().size, 3);
    assert_eq!(m.living.attributes.base("minecraft:max_health"), 9.0);
}

#[test]
fn finalize_draws_the_spawn_size_after_the_mob_part() {
    for seed in 0..40 {
        let mut world = MemoryWorld::new();
        world.seed_randoms(1, seed, 2);
        let mut entity = spawn::create(&mut world, ty(), AT);
        let difficulty = DifficultyInstance::at(&world, entity.base.block_pos());
        spawn::finalize_spawn(
            &mut world,
            &mut entity,
            SpawnReason::Natural,
            &mut SpawnGroupData::default(),
        );
        let mut l = LegacyRandom::new(seed);
        let _ = l.triangle(0.0, 0.114_850_000_000_000_01);
        let _ = l.next_float();
        let mut scale = l.next_int_bounded(3);
        if scale < 2 && l.next_float() < 0.5 * difficulty.special_multiplier() {
            scale += 1;
        }
        let EntityKind::Mob(m) = &entity.kind else {
            unreachable!()
        };
        assert_eq!(data(&m.species).unwrap().size, 1 << scale, "seed {seed}");
        assert_eq!(m.living.health, m.living.max_health(), "seed {seed}");
        assert_eq!(
            world.context().random.next_long(),
            l.next_long(),
            "seed {seed}: the draws"
        );
    }
}

#[test]
fn a_second_pack_member_never_rolls_a_baby() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 5, 2);
    let mut group = SpawnGroupData::default();
    for _ in 0..2 {
        let mut entity = spawn::create(&mut world, ty(), AT);
        spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Natural, &mut group);
    }
    let mut l = LegacyRandom::new(5);
    let difficulty = DifficultyInstance::at(&world, BlockPos::new(0, 64, 0));
    for _ in 0..2 {
        let _ = l.triangle(0.0, 0.114_850_000_000_000_01);
        let _ = l.next_float();
        let scale = l.next_int_bounded(3);
        if scale < 2 {
            let _ = l.next_float() < 0.5 * difficulty.special_multiplier();
        }
    }
    assert_eq!(world.context().random.next_long(), l.next_long());
}

#[test]
fn slime_chunks_follow_the_seed_formula() {
    // Seed 0: the chunk formula with Java's int overflow (x²·4987142 wraps for x = 1000).
    let expected = |seed: i64, x: i32, z: i32| {
        let mixed = seed
            .wrapping_add(i64::from(x.wrapping_mul(x).wrapping_mul(4_987_142)))
            .wrapping_add(i64::from(x.wrapping_mul(5_947_611)))
            .wrapping_add(i64::from(z * z) * 4_392_871)
            .wrapping_add(i64::from(z.wrapping_mul(389_711)))
            ^ 0x3AD8_025F;
        JavaRandom::new(mixed).next_int(10) == 0
    };
    for (x, z) in [(0, 0), (1, 2), (-3, 7), (1000, -1000), (-5000, 31)] {
        assert_eq!(
            is_slime_chunk(12345, ChunkPos::new(x, z)),
            expected(12345, x, z),
            "{x}, {z}"
        );
    }
    let count = (0..100)
        .flat_map(|x| (0..100).map(move |z| (x, z)))
        .filter(|&(x, z)| is_slime_chunk(0, ChunkPos::new(x, z)))
        .count();
    assert!(
        (800..1200).contains(&count),
        "about one chunk in ten: {count}"
    );
}

/// A level random whose first `nextInt(10)` is 0.
fn zero_first_ten() -> LegacyRandom {
    let seed = (0..10_000)
        .find(|&s| LegacyRandom::new(s).next_int_bounded(10) == 0)
        .unwrap();
    LegacyRandom::new(seed)
}

#[test]
fn the_spawn_rule_needs_a_slime_chunk_below_40() {
    let mut world = MemoryWorld::new();
    let seed = world.context_ref().loot_sequences.world_seed();
    let chunk = (0..64)
        .flat_map(|x| (0..64).map(move |z| ChunkPos::new(x, z)))
        .find(|&c| is_slime_chunk(seed, c))
        .unwrap();
    let not_slime = (0..64)
        .flat_map(|x| (0..64).map(move |z| ChunkPos::new(x, z)))
        .find(|&c| !is_slime_chunk(seed, c))
        .unwrap();
    for (c, y) in [(chunk, 10), (chunk, 50), (not_slime, 10)] {
        world.put(BlockPos::new(c.x * 16, y - 1, c.z * 16), state("stone"));
    }
    let at = |c: ChunkPos, y: i32| BlockPos::new(c.x * 16, y, c.z * 16);
    let rule = |world: &MemoryWorld, pos: BlockPos, reason: SpawnReason| {
        check_spawn_rules(world, ty(), reason, pos, &mut zero_first_ten())
    };
    assert!(rule(&world, at(chunk, 10), SpawnReason::Natural));
    assert!(!rule(&world, at(chunk, 50), SpawnReason::Natural));
    assert!(!rule(&world, at(not_slime, 10), SpawnReason::Natural));
    // A spawner skips the checks.
    assert!(rule(&world, at(not_slime, 100), SpawnReason::Spawner));
    // Never in peaceful.
    let mut environment = world.context_ref().environment;
    environment.difficulty = 0;
    world.set_environment(environment);
    assert!(!rule(&world, at(chunk, 10), SpawnReason::Natural));
}

#[test]
fn the_surface_chance_follows_the_moon() {
    let mut world = MemoryWorld::new();
    let mut environment = world.context_ref().environment;
    for (day, chance) in [(0, 0.5), (1, 0.375), (4, 0.0), (7, 0.375), (8, 0.5)] {
        environment.day_time = day * 24_000 + 100;
        world.set_environment(environment);
        assert_eq!(surface_spawn_chance(&world), chance, "day {day}");
    }
}

#[test]
fn the_move_control_hops_after_its_delay() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(9, 1, 2);
    let id = add_slime(&mut world, 2, AT);
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    let mut moves = MoveControl::default();
    let mut jump = JumpControl::default();
    let mut e = world.context_ref().entity_random.clone();
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    set_wanted_movement(&mut moves, 1.0);
    move_control_tick(&mut cx, &mut moves, &mut jump);
    assert!(jump.jump, "the first tick jumps (delay 0)");
    let delay = e.next_int(20) + 10;
    assert_eq!(data(&cx.mob().species).unwrap().jump_delay, delay);
    assert_eq!(moves.operation, MoveOperation::Wait);
    let speed = cx.mob().mob.body.speed;
    assert!(speed > 0.0);
    // The next tick waits: no jump, no speed.
    jump.jump = false;
    set_wanted_movement(&mut moves, 1.0);
    move_control_tick(&mut cx, &mut moves, &mut jump);
    assert!(!jump.jump);
    assert_eq!(cx.mob().mob.body.speed, 0.0);
    assert_eq!(data(&cx.mob().species).unwrap().jump_delay, delay - 1);
    // Without a wanted movement it stands still.
    move_control_tick(&mut cx, &mut moves, &mut jump);
    assert_eq!(cx.mob().mob.body.zza, 0.0);
}

#[test]
fn the_jump_sets_the_jump_power() {
    let mut world = MemoryWorld::new();
    let id = add_slime(&mut world, 2, AT);
    world.context().entities.get_mut(id).unwrap().base.motion = Vec3::new(0.1, -0.5, 0.2);
    assert!(jump_from_ground(&mut world, id));
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert_eq!(motion.x, 0.1);
    assert_eq!(motion.z, 0.2);
    assert!((motion.y - 0.42).abs() < 1.0e-6, "{motion:?}");
}

#[test]
fn landing_squishes_with_its_particle_draws() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(3, 1, 2);
    let id = add_slime(&mut world, 1, AT);
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    let mut e = world.context_ref().entity_random.clone();
    let mut players = crate::entity::players::NoPlayers;
    after_tick(&mut world, &mut players, id);
    // Width 0.52: 1.04 × 16 = 16.64, so 17 particles of two draws, then the pitch's two.
    for _ in 0..(17 * 2 + 2) {
        let _ = e.next_float();
    }
    assert_eq!(
        world.context().entity_random.next_int(1000),
        e.next_int(1000)
    );
    let data = slime(&world, id);
    assert!(data.was_on_ground);
    assert!((data.target_squish - (-0.5 * 0.6)).abs() < 1.0e-6);
    before_tick(&mut world, id);
    assert!((slime(&world, id).squish - (-0.15)).abs() < 1.0e-6);
}

#[test]
fn a_large_slime_hurts_a_touching_player() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(7, Vec3::new(1.5, 64.0, 0.5)));
    let id = add_slime(&mut world, 2, AT);
    let mut players = std::mem::take(world.memory_players_mut());
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        ai_step(&mut cx);
    }
    *world.memory_players_mut() = players;
    let health = world.living(7).unwrap().health;
    assert!(health < 20.0, "{health}");
    // A tiny slime does not.
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(7, Vec3::new(1.0, 64.0, 0.5)));
    let id = add_slime(&mut world, 1, AT);
    let mut players = std::mem::take(world.memory_players_mut());
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        ai_step(&mut cx);
    }
    *world.memory_players_mut() = players;
    assert_eq!(world.living(7).unwrap().health, 20.0);
}

/// A dying slime of `size` removed as killed (the entity random seeded with `seed` right
/// before, when given); the slimes left.
fn kill(world: &mut MemoryWorld, size: i32, seed: Option<i64>) -> (i32, Vec<i32>) {
    let id = add_slime(world, size, AT);
    mob_mut(world, id).living.health = 0.0;
    if let Some(seed) = seed {
        world.seed_randoms(seed, 1, 2);
    }
    super::super::super::remove_mob(world, id, RemovalReason::Killed);
    (id, slimes(world))
}

#[test]
fn a_dying_slime_splits_into_halves() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    let count = 2 + JavaRandom::new(11).next_int(3);
    let (parent, children) = kill(&mut world, 4, Some(11));
    assert!(!children.contains(&parent));
    assert_eq!(i32::try_from(children.len()).unwrap(), count);
    for &child in &children {
        let data = slime(&world, child);
        assert_eq!(data.size, 2);
        assert_eq!(mob(&world, child).living.health, 4.0);
        let pos = world.context_ref().entities.get(child).unwrap().base.pos;
        assert_eq!(pos.y, AT.y + 0.5);
    }
    let reasons: Vec<_> = world
        .context_ref()
        .events
        .observed
        .iter()
        .filter_map(|o| match o {
            Observed::EntitySpawned { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect();
    assert_eq!(reasons.len(), children.len());
    assert!(reasons.iter().all(|r| *r == SpawnReason::SlimeSplit));
    assert_eq!(hooks.calls_of(HookId::SlimeSplit).len(), 1);
    assert_eq!(hooks.calls_of(HookId::EntityTransform).len(), 1);
    // A tiny slime and a live one do not split.
    let mut world = MemoryWorld::new();
    assert!(kill(&mut world, 1, None).1.is_empty());
    let mut world = MemoryWorld::new();
    let id = add_slime(&mut world, 4, AT);
    super::super::super::remove_mob(&mut world, id, RemovalReason::Despawn);
    assert!(slimes(&world).is_empty());
}

/// `ConversionType.SPLIT_ON_DEATH`: the first rider is detached and the lead drops; no
/// child keeps the rider or the leash.
#[test]
fn split_detaches_the_first_rider_and_drops_the_lead() {
    let mut world = MemoryWorld::new();
    let parent = add_slime(&mut world, 4, AT);
    let rider = world.add_mob("minecraft:chicken", AT);
    assert!(
        crate::entity::mount::mount(&mut world, rider, parent),
        "the rider rides"
    );
    let holder = world.add_mob("minecraft:chicken", Vec3::new(9.5, 64.0, 9.5));
    assert!(
        crate::entity::mob::leash::set_leashed_to(
            &mut world,
            parent,
            crate::entity::EntityRef::Stored(holder)
        ),
        "the parent is leashed"
    );
    mob_mut(&mut world, parent).living.health = 0.0;
    super::super::super::remove_mob(&mut world, parent, RemovalReason::Killed);
    let rider_entity = world
        .context_ref()
        .entities
        .get(rider)
        .expect("the rider stays");
    assert_eq!(rider_entity.base.vehicle, None, "the rider was detached");
    assert!(
        world.context_ref().entities.iter().any(|entity| {
            matches!(&entity.kind, crate::entity::EntityKind::Item(item)
                if item.stack().item().name() == "minecraft:lead")
        }),
        "the lead dropped"
    );
    for child in slimes(&world) {
        let entity = world.context_ref().entities.get(child).unwrap();
        assert!(
            entity.base.passenger_ids.is_empty(),
            "no child carries the rider"
        );
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob")
        };
        assert_eq!(mob.mob.leash, None, "no child keeps the leash");
    }
}

/// `ConversionType.convertCommon` on a split: every child joins the parent's team and
/// the parent's UUID leaves it.
#[test]
fn split_children_keep_the_parents_team() {
    let mut world = MemoryWorld::new();
    let parent = add_slime(&mut world, 4, AT);
    let holder =
        crate::lockstep::java_uuid(world.context_ref().entities.get(parent).unwrap().base.uuid);
    let mut board = crate::scoreboard::Scoreboard::new();
    board.add_team(crate::scoreboard::Team::new("red"));
    board.join_team(&holder, "red");
    world.context().teams = crate::scoreboard::TeamRules::from_scoreboard(&board);
    let team_id = world
        .context_ref()
        .teams
        .member_id(&holder)
        .expect("the parent is on red");
    mob_mut(&mut world, parent).living.health = 0.0;
    super::super::super::remove_mob(&mut world, parent, RemovalReason::Killed);
    assert_eq!(
        world.context_ref().teams.member_id(&holder),
        None,
        "the parent left the team"
    );
    let children = slimes(&world);
    assert!(!children.is_empty(), "the slime split");
    let mut child_holders = Vec::new();
    for child in children {
        let child_holder =
            crate::lockstep::java_uuid(world.context_ref().entities.get(child).unwrap().base.uuid);
        assert_eq!(
            world.context_ref().teams.member_id(&child_holder),
            Some(team_id),
            "child {child} is on red"
        );
        child_holders.push(child_holder);
    }
    let pending = &world.context_ref().pending_team_transfers;
    assert_eq!(
        pending.len(),
        child_holders.len(),
        "one queued move per child"
    );
    let mut queued: Vec<&str> = pending
        .iter()
        .map(|transfer| transfer.to.as_str())
        .collect();
    queued.sort_unstable();
    child_holders.sort();
    assert_eq!(
        queued,
        child_holders.iter().map(String::as_str).collect::<Vec<_>>()
    );
    assert!(
        pending
            .iter()
            .all(|transfer| transfer.from == holder && transfer.team == "red")
    );
}

#[test]
fn split_hooks_cancel_or_change_the_whole_family() {
    for (hook, answer, expected) in [
        (HookId::SlimeSplit, Answer::Cancel, 0),
        (HookId::SlimeSplit, Answer::Int(3), 3),
        (HookId::SlimeSplit, Answer::Int(0), 0),
        (HookId::EntityTransform, Answer::Cancel, 0),
    ] {
        let mut world = MemoryWorld::new();
        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(hook, answer.clone());
        world.context().hooks = hooks;
        let (_, children) = kill(&mut world, 4, None);
        assert_eq!(children.len(), expected, "{hook:?} {answer:?}");
    }
    // `entity.spawn` refuses children one by one.
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntitySpawn, Answer::Cancel);
    world.context().hooks = hooks.clone();
    let count = 2 + JavaRandom::new(11).next_int(3);
    kill(&mut world, 4, Some(11));
    assert!(slimes(&world).is_empty());
    assert_eq!(
        i32::try_from(hooks.calls_of(HookId::EntitySpawn).len()).unwrap(),
        count
    );
}

#[test]
fn split_children_take_the_split_draws() {
    let mut world = MemoryWorld::new();
    let (_, children) = kill(&mut world, 2, Some(21));
    // `nextInt(3)`, then per child the constructor's UUID (two longs) and yaw, then the yaw of
    // `setUpSplitCube`.
    let mut e = JavaRandom::new(21);
    let count = 2 + e.next_int(3);
    assert_eq!(i32::try_from(children.len()).unwrap(), count);
    let mut yaws = Vec::new();
    for _ in 0..count {
        let _ = (e.next_long(), e.next_long(), e.next_float());
        yaws.push(e.next_float() * 360.0);
    }
    let actual: Vec<f32> = children
        .iter()
        .map(|&c| world.context_ref().entities.get(c).unwrap().base.yaw)
        .collect();
    assert_eq!(actual, yaws);
    assert_eq!(
        world.context().entity_random.next_int(1000),
        e.next_int(1000)
    );
}

/// `getSoundVolume` of a cube is `0.4 x size`, also for its hurt and death sounds.
#[test]
fn m11c1_sd_cube_hurt_and_death_volume_follow_the_size() {
    let mut world = MemoryWorld::new();
    let one = add_slime(&mut world, 1, Vec3::new(0.5, 64.0, 0.5));
    let four = add_slime(&mut world, 4, Vec3::new(5.5, 64.0, 0.5));
    let volume = |world: &MemoryWorld, id| {
        crate::entity::mob::living::mob_sound_volume(mob(world, id), ty())
    };
    assert!((volume(&world, one) - 0.4).abs() < 1.0e-6);
    assert!((volume(&world, four) - 1.6).abs() < 1.0e-6);
}

/// Every `Enemy` makes hostile sounds, the ones that are not `Monster`s included.
#[test]
fn m11c1_sd_enemies_that_are_not_monsters_sound_hostile() {
    let mut world = MemoryWorld::new();
    for name in ["ghast", "phantom", "shulker", "hoglin", "magma_cube"] {
        let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let entity = spawn::create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
        let EntityKind::Mob(created) = &entity.kind else {
            panic!("{name} is not a mob");
        };
        assert_eq!(
            created.sound_source(),
            crate::world::events::SoundSource::Hostile,
            "{name}"
        );
    }
}

/// One cube contact hit on the chest cow: the cow's chestplate damage and the cube's
/// health afterwards.
fn cube_hit(seed: i64, thorns: bool) -> (i32, f32) {
    let mut world = MemoryWorld::new();
    world.seed_randoms(0, seed, 0);
    let slime_id = add_slime(&mut world, 2, AT);
    let cow = world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    let chest = if thorns {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[("thorns", 3)])
    } else {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[])
    };
    mob_mut(&mut world, cow).mob.equipment.set(
        plank_items::components::equippable::EquipmentSlot::Chest,
        chest,
    );
    let mut players = crate::entity::players::NoPlayers;
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: slime_id,
        };
        deal_damage(&mut cx, EntityRef::Stored(cow));
    }
    let wear = mob(&world, cow)
        .mob
        .equipment
        .get(plank_items::components::equippable::EquipmentSlot::Chest)
        .damage();
    let health = mob(&world, slime_id).living.health;
    (wear, health)
}

/// `AbstractCubeMob.dealDamage` runs the victim's post-attack effects: Thorns wears
/// the cow's chestplate by 2 more and damages the cube when it triggers.
#[test]
fn cube_contact_triggers_thorns() {
    let mut triggered = false;
    for i in 0..200 {
        let seed = i * 7_919 + 3;
        let (thorns_wear, thorns_cube) = cube_hit(seed, true);
        let (plain_wear, plain_cube) = cube_hit(seed, false);
        if thorns_wear > plain_wear {
            assert_eq!(thorns_wear - plain_wear, 2, "seed {seed}");
            assert!(thorns_cube < plain_cube, "Thorns damages the cube");
            triggered = true;
            break;
        }
    }
    assert!(triggered, "Thorns triggers within 200 seeds");
}

/// `AbstractCubeMob.onSyncedDataUpdated`: a cube whose size changes while in water splashes
/// one time in 20, whether it grows up or `/data` resizes it.
#[test]
fn a_size_change_in_water_splashes_one_time_in_twenty() {
    use crate::world::game_event::GameEvent;
    use plank_nbt::{Compound, Tag};

    let mut lucky = 0;
    while JavaRandom::new(lucky).next_int(20) != 0 {
        lucky += 1;
    }
    let splashes = |world: &mut MemoryWorld| {
        world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::SPLASH)
            .count()
    };
    let wet = |world: &mut MemoryWorld, id: i32, in_water: bool| {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.physics.in_water = in_water;
        world.listen(BlockPos::new(0, 68, 0), 16);
        world.context().entity_random = JavaRandom::new(lucky);
        world.take_game_events();
    };
    for in_water in [true, false] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:sulfur_cube", AT);
        let entity = world.context().entities.get_mut(id).unwrap();
        set_size_entity(entity, 1, true);
        wet(&mut world, id, in_water);
        crate::entity::mob::breeding::set_age(&mut world, id, 0);
        assert_eq!(splashes(&mut world), usize::from(in_water), "grown up");

        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:slime", AT);
        let mut data = Compound::new();
        data.insert("Size", 3);
        data.insert(
            "Pos",
            Tag::List(vec![
                Tag::Double(AT.x),
                Tag::Double(AT.y),
                Tag::Double(AT.z),
            ]),
        );
        for (round, resized) in [(1, true), (2, false)] {
            wet(&mut world, id, in_water);
            crate::entity::nbt::load_into(&mut world, id, &data);
            assert_eq!(
                splashes(&mut world),
                usize::from(in_water && resized),
                "round {round}"
            );
        }
    }
}

#[test]
fn the_children_of_a_named_slime_show_the_name_at_once() {
    let mut world = MemoryWorld::new();
    let parent = add_slime(&mut world, 4, AT);
    let entity = world.context().entities.get_mut(parent).unwrap();
    entity.base.custom_name = Some(plank_nbt::Tag::String("Bob".into()));
    mob_mut(&mut world, parent).living.health = 0.0;
    super::super::super::remove_mob(&mut world, parent, RemovalReason::Killed);
    let slot = crate::entity::data::index(ty(), "DATA_CUSTOM_NAME").unwrap();
    let children = slimes(&world);
    assert!(!children.is_empty());
    for child in children {
        let entity = world.context_ref().entities.get(child).unwrap();
        assert!(entity.base.data.get(slot).is_some(), "{child}");
    }
}
