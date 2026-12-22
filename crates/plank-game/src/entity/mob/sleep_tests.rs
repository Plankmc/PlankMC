//! What wakes a sleeping mob (`LivingEntity.stopSleeping` and its callers) and what a wake
//! does.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::brain::memory::MemoryId;
use crate::entity::mob::spawn;
use crate::entity::players::NoPlayers;
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

const BED: BlockPos = BlockPos::new(0, 64, 0);
/// The top of a bed's shape (9/16) plus `setPosToBed`'s 1/8.
const LYING_Y: f64 = 64.6875;
const NOW: i64 = 4242;

fn red_bed() -> u16 {
    plank_data::blocks::block("minecraft:red_bed")
        .unwrap()
        .state_with(&[("facing", "north"), ("part", "head"), ("occupied", "false")])
        .unwrap()
}

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").unwrap()
}

fn level() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone());
        }
    }
    world.put(BED, red_bed());
    world.set_game_time(NOW);
    world
}

fn ctx<'a>(world: &'a mut MemoryWorld, players: &'a mut NoPlayers, id: i32) -> MobCtx<'a> {
    MobCtx { world, players, id }
}

fn spawn_villager(world: &mut MemoryWorld) -> i32 {
    let type_id = crate::entity::types::type_id("minecraft:villager").unwrap();
    let mut villager = spawn::create(world, type_id, Vec3::new(0.5, 64.0, 0.5));
    spawn::sync_data(&mut villager);
    crate::entity::add_fresh_entity(world, villager)
}

/// A villager asleep in [`BED`], past its first tick, its AI off so that only the living
/// rules can wake it.
fn sleeper(world: &mut MemoryWorld) -> i32 {
    let id = spawn_villager(world);
    let mut players = NoPlayers;
    assert!(ctx(world, &mut players, id).start_sleeping(BED));
    let entity = world.context().entities.get_mut(id).unwrap();
    entity.base.tick_count = 20;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        unreachable!();
    };
    mob.mob.no_ai = true;
    id
}

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn pos(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.pos
}

fn last_woken(world: &MemoryWorld, id: i32) -> Option<i64> {
    mob(world, id)
        .ai
        .as_ref()
        .and_then(|ai| ai.brain.as_deref())
        .and_then(|brain| brain.memories.long(MemoryId::LastWoken))
}

fn occupied(world: &MemoryWorld) -> bool {
    crate::blocks::families::state::get_bool(world.state(BED), "occupied")
}

fn hurt(world: &mut MemoryWorld, id: i32, kind: &str) {
    living::hurt_stored(world, id, &DamageSource::of(kind), 1.0);
}

fn tick(world: &mut MemoryWorld, id: i32) {
    super::tick::tick(world, &mut NoPlayers, id);
}

/// `LivingEntity.hurtServer` wakes the body it hurts; `Villager.stopSleeping` stamps the
/// wake.
#[test]
fn a_hurt_wakes_the_sleeper() {
    let mut world = level();
    let id = sleeper(&mut world);
    hurt(&mut world, id, "minecraft:generic");
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
    assert!(!occupied(&world), "the bed is free again");
    assert_eq!(last_woken(&world, id), Some(NOW));
}

/// The wake comes after `isInvulnerableTo`: a refused hit leaves the sleeper asleep.
#[test]
fn a_refused_hurt_wakes_nobody() {
    let mut world = level();
    let id = sleeper(&mut world);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .invulnerable = true;
    hurt(&mut world, id, "minecraft:generic");
    assert_eq!(mob(&world, id).mob.sleeping_pos, Some(BED));
}

/// `LivingEntity.die` wakes the dying body.
#[test]
fn death_wakes_the_sleeper() {
    let mut world = level();
    let id = sleeper(&mut world);
    death::die(&mut world, id, &DamageSource::of("minecraft:generic"));
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
    assert!(!occupied(&world));
}

/// `LivingEntity.tick`: a sleeper whose bed is gone wakes where it lies.
#[test]
fn a_sleeper_whose_bed_is_gone_wakes_where_it_lies() {
    let mut world = level();
    let id = sleeper(&mut world);
    world.put(BED, 0);
    tick(&mut world, id);
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!((base.pos.x, base.pos.z), (0.5, 0.5));
    assert!(
        base.pos.y <= LYING_Y,
        "no stand-up position: {}",
        base.pos.y
    );
    assert_eq!((base.width, base.height), (0.6, 1.95));
    assert_eq!(last_woken(&world, id), Some(NOW), "stamped with the AI out");
}

/// A sleeper on its bed sleeps on.
#[test]
fn a_sleeper_on_its_bed_sleeps_on() {
    let mut world = level();
    let id = sleeper(&mut world);
    tick(&mut world, id);
    assert_eq!(mob(&world, id).mob.sleeping_pos, Some(BED));
    assert!((pos(&world, id).y - LYING_Y).abs() < 1.0e-9);
}

/// `LivingEntity.stopSleeping`: the body stands up beside the bed
/// (`findStandUpPosition`), looks at it and keeps its motion.
#[test]
fn a_wake_stands_up_beside_the_bed_looking_at_it() {
    let mut world = level();
    let id = sleeper(&mut world);
    let motion = Vec3::new(0.0, 0.1, 0.0);
    let base = &mut world.context().entities.get_mut(id).unwrap().base;
    base.motion = motion;
    base.yaw = 0.0;
    base.pitch = 30.0;
    let mut players = NoPlayers;
    ctx(&mut world, &mut players, id).stop_sleeping();
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.pos, Vec3::new(1.5, 64.0, 0.5));
    assert_eq!((base.yaw, base.pitch), (90.0, 0.0));
    assert_eq!(base.motion, motion);
}

/// With no free spot around the bed the body stands above it.
#[test]
fn a_wake_with_no_free_spot_stands_above_the_bed() {
    let mut world = level();
    let id = sleeper(&mut world);
    for x in -2..=2 {
        for z in -2..=3 {
            for y in 64..=66 {
                let at = BlockPos::new(x, y, z);
                if at != BED {
                    world.put(at, stone());
                }
            }
        }
    }
    let mut players = NoPlayers;
    ctx(&mut world, &mut players, id).stop_sleeping();
    assert_eq!(pos(&world, id), Vec3::new(0.5, 65.1, 0.5));
}

/// `LivingEntity.isInWall` is false for a sleeping body.
#[test]
fn a_sleeper_does_not_suffocate() {
    let mut world = level();
    let id = sleeper(&mut world);
    world.put(BED, stone());
    let health = mob(&world, id).living.health;
    tick(&mut world, id);
    assert_eq!(mob(&world, id).living.health, health);
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
}

fn stored_sleeper(pos: [f64; 3]) -> Compound {
    Compound::new()
        .with("Pos", Tag::List(pos.map(Tag::Double).to_vec()))
        .with("Health", 20.0_f32)
        .with("NoAI", Tag::Byte(1))
        .with("sleeping_pos", Tag::IntArray(vec![BED.x, BED.y, BED.z]))
}

fn load(world: &mut MemoryWorld, stored: &Compound) -> i32 {
    let type_id = crate::entity::types::type_id("minecraft:villager").unwrap();
    let mut e = JavaRandom::new(7);
    let villager = super::nbt::decode(stored, "villager", type_id, &mut e).unwrap();
    crate::entity::add_fresh_entity(world, *villager)
}

fn first_tick(world: &mut MemoryWorld, id: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 1;
    tick(world, id);
}

/// `LivingEntity.baseTick`'s first tick puts a sleeper back onto its bed.
#[test]
fn the_first_tick_puts_a_loaded_sleeper_onto_its_bed() {
    let mut world = level();
    let id = load(&mut world, &stored_sleeper([0.9, 64.7, 0.2]));
    first_tick(&mut world, id);
    assert_eq!(mob(&world, id).mob.sleeping_pos, Some(BED));
    assert_eq!(pos(&world, id), Vec3::new(0.5, LYING_Y, 0.5));
}

/// The same check wakes a sleeper loaded without its bed.
#[test]
fn the_first_tick_wakes_a_loaded_sleeper_without_a_bed() {
    let mut world = level();
    world.put(BED, 0);
    let id = load(&mut world, &stored_sleeper([0.5, LYING_Y, 0.5]));
    first_tick(&mut world, id);
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
}

/// Paper reads a sleeping position only within 4 blocks of the loaded position.
#[test]
fn a_far_sleeping_position_is_not_loaded() {
    let mut world = level();
    let id = load(&mut world, &stored_sleeper([0.0, 68.0, 0.0]));
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
}

/// A later load (`/data`) runs the bed check at once.
#[test]
fn a_sleeping_position_given_to_a_live_mob_is_checked_at_once() {
    let mut world = level();
    let id = spawn_villager(&mut world);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 20;
    crate::entity::nbt::load_into(&mut world, id, &stored_sleeper([0.9, 64.0, 0.2]));
    assert_eq!(pos(&world, id), Vec3::new(0.5, LYING_Y, 0.5));
    world.put(BED, 0);
    crate::entity::nbt::load_into(&mut world, id, &stored_sleeper([0.9, 64.0, 0.2]));
    assert_eq!(mob(&world, id).mob.sleeping_pos, None);
}
