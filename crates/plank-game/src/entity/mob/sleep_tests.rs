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
use crate::world::{BlockWorld, PlayerFacts};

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
    // The official divisor is the float pi: east of the bed it looks at 89.999992.
    #[allow(clippy::excessive_precision, reason = "the official value as printed")]
    let official = 89.999_992_f32;
    assert_eq!((base.yaw, base.pitch), (official, 0.0));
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

/// Paper believes a saved sleeping position whose squared distance to the loaded position
/// is below `Mth.square(16)`.
#[test]
fn a_sleeping_position_is_loaded_within_16_blocks() {
    let mut world = level();
    let near = load(&mut world, &stored_sleeper([15.9, 64.0, 0.0]));
    assert_eq!(mob(&world, near).mob.sleeping_pos, Some(BED));
    let far = load(&mut world, &stored_sleeper([16.0, 64.0, 0.0]));
    assert_eq!(mob(&world, far).mob.sleeping_pos, None);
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

/// `doPush` is `other.push(mob)`, which does nothing on a sleeping player; the sleeper's own
/// `pushEntities` then moves the mob. One share a tick, not two.
#[test]
fn a_mob_against_a_sleeping_player_moves_once_a_tick() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:cow", Vec3::new(0.9, 64.0, 0.5));
    let feet = Vec3::new(0.5, 64.0, 0.5);
    world.add_player(PlayerFacts::standing(5, feet));
    let mut players = world.memory_players().clone();
    players.set_sleeping(
        5,
        Some(crate::entity::players::SleepInfo { pos: BED, timer: 0 }),
    );
    super::push::push_entities(&mut MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    });
    let motion = |world: &MemoryWorld| world.context_ref().entities.get(id).unwrap().base.motion;
    assert_eq!(motion(&world), Vec3::ZERO, "the mob's side moves nobody");
    let sleeper_box = PlayerFacts::standing(5, feet).bounding_box;
    super::push::pushed_by_player(&mut world, feet, &sleeper_box, None, None);
    assert_eq!(
        motion(&world),
        crate::living::tick::push_share(feet, Vec3::new(0.9, 64.0, 0.5)).unwrap()
    );
}

/// Paper wakes a dying sleeper only when the death was not cancelled.
#[test]
fn a_cancelled_death_leaves_the_sleeper_asleep() {
    let mut world = level();
    let id = sleeper(&mut world);
    let hooks = std::sync::Arc::new(crate::hooks::recording::RecordingHooks::new());
    hooks.answer(
        crate::hooks::HookId::EntityDeath,
        crate::hooks::recording::Answer::Cancel,
    );
    world.context().hooks = hooks;
    death::die(&mut world, id, &DamageSource::of("minecraft:generic"));
    assert_eq!(mob(&world, id).mob.sleeping_pos, Some(BED));
    assert!(occupied(&world));
}

/// `ConversionType.SINGLE` copies the sleeping position.
#[test]
fn a_conversion_keeps_the_sleeping_position() {
    let mut world = level();
    let id = sleeper(&mut world);
    let witch = crate::entity::types::type_id("minecraft:witch").unwrap();
    let mut players = NoPlayers;
    let new = convert::convert_to(
        &mut ctx(&mut world, &mut players, id),
        witch,
        crate::hooks::TransformReason::Lightning,
    )
    .expect("converted");
    assert_eq!(mob(&world, new).mob.sleeping_pos, Some(BED));
}

/// `StrawBedBlock.getSleepHeight`: the head takes the foot's shape top (4/16), and has no
/// height without its foot.
#[test]
fn a_mob_lies_on_a_straw_bed_head_at_the_foot_s_height() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let straw = |part: &str| {
            plank_data::blocks::block("minecraft:straw_bed")
                .unwrap()
                .state_with(&[("facing", "north"), ("part", part), ("occupied", "false")])
                .unwrap()
        };
        let mut world = level();
        world.put(BED, straw("head"));
        let id = spawn_villager(&mut world);
        let mut players = NoPlayers;
        assert!(
            !ctx(&mut world, &mut players, id).start_sleeping(BED),
            "no foot"
        );
        world.put(BlockPos::new(0, 64, 1), straw("foot"));
        assert!(ctx(&mut world, &mut players, id).start_sleeping(BED));
        assert_eq!(pos(&world, id).y, 64.0 + 0.25 + 0.125);
    });
}
