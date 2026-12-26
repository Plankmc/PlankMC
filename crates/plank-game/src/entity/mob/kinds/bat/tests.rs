//! BJ's bat tests: the codec and synched flags, resting and waking, flying, the tick tail,
//! the hurt wake-up, the ambient draw and the spawn rule's draws.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::super::super::species::{BatData, Species};
use super::{after_tick, check_spawn_rules, custom_server_ai_step, is_resting};
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, SpawnReason};
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").unwrap()
}

fn harness() -> Harness {
    let mut h = Harness::new("minecraft:bat", AT);
    h.world.seed_randoms(42, 7, 3);
    h
}

fn ty() -> i32 {
    crate::entity::types::type_id("minecraft:bat").unwrap()
}

fn bat(h: &mut Harness) -> BatData {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Bat(data) => *data,
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

fn set_bat(h: &mut Harness, f: impl FnOnce(&mut BatData)) {
    if let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind
        && let Species::Bat(data) = &mut mob.species
    {
        f(data);
    }
}

fn ceiling(h: &mut Harness) {
    h.world.put(BlockPos::new(0, 65, 0), stone());
}

/// The entity random's next long, to compare streams.
fn next_e(world: &mut MemoryWorld) -> i64 {
    world.context().entity_random.next_long()
}

#[test]
fn fresh_bat_rests_and_its_flags_round_trip() {
    let mut h = harness();
    assert!(is_resting(&bat(&mut h)));
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let slot = index(entity.base.type_id, "DATA_ID_FLAGS").unwrap();
    assert_eq!(slot, 16);
    assert_eq!(entity.base.data.get(slot), Some(&DataValue::Byte(1)));
    let saved = crate::entity::nbt::encode(entity).unwrap();
    assert_eq!(saved.byte("BatFlags"), Some(1));
    let crate::entity::nbt::Decoded::Record(loaded) = crate::entity::nbt::decode(&saved) else {
        panic!("a bat decodes into a record");
    };
    assert!(matches!(&loaded.kind, EntityKind::Mob(m) if super::mob_resting(m)));
    let mut without = saved.clone();
    without.remove("BatFlags");
    let crate::entity::nbt::Decoded::Record(loaded) = crate::entity::nbt::decode(&without) else {
        panic!("a bat decodes into a record");
    };
    let EntityKind::Mob(mob) = &loaded.kind else {
        unreachable!()
    };
    assert_eq!(
        mob.species,
        Species::Bat(BatData {
            flags: 0,
            target: None
        })
    );
    assert_eq!(loaded.base.data.get(slot), Some(&DataValue::Byte(0)));
}

#[test]
fn resting_bat_under_a_ceiling_draws_its_head_roll_and_stays() {
    let mut h = harness();
    ceiling(&mut h);
    h.run(custom_server_ai_step);
    assert!(is_resting(&bat(&mut h)));
    let mut reference = JavaRandom::new(42);
    if reference.next_int(200) == 0 {
        reference.next_int(360);
    }
    assert_eq!(next_e(&mut h.world), reference.next_long());
    assert!(
        !h.world
            .context()
            .events
            .entities
            .take()
            .iter()
            .any(|e| matches!(e, EntityEvent::LevelEvent { .. }))
    );
}

#[test]
fn resting_bat_wakes_for_a_near_player_with_the_liftoff_event() {
    let mut h = harness();
    ceiling(&mut h);
    h.world
        .add_player(PlayerFacts::standing(1000, Vec3::new(2.5, 64.0, 0.5)));
    h.run(custom_server_ai_step);
    assert!(!is_resting(&bat(&mut h)));
    let events = h.world.context().events.entities.take();
    assert!(events.contains(&EntityEvent::LevelEvent {
        event: 1025,
        pos: BlockPos::new(0, 64, 0),
        data: 0,
    }));
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    assert_eq!(entity.base.data.get(16), Some(&DataValue::Byte(0)));
}

#[test]
fn far_player_leaves_the_bat_resting() {
    let mut h = harness();
    ceiling(&mut h);
    h.world
        .add_player(PlayerFacts::standing(1000, Vec3::new(5.0, 64.0, 0.5)));
    h.run(custom_server_ai_step);
    assert!(is_resting(&bat(&mut h)));
}

#[test]
fn resting_bat_without_a_ceiling_wakes_without_draws() {
    let mut h = harness();
    h.run(custom_server_ai_step);
    assert!(!is_resting(&bat(&mut h)));
    assert_eq!(next_e(&mut h.world), JavaRandom::new(42).next_long());
}

#[test]
fn cancelled_toggle_keeps_the_bat_resting_and_silent() {
    let mut h = harness();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::BatToggleSleep, Answer::Cancel);
    h.world.context().hooks = hooks.clone();
    h.run(custom_server_ai_step);
    assert!(is_resting(&bat(&mut h)));
    assert!(
        !h.world
            .context()
            .events
            .entities
            .take()
            .iter()
            .any(|e| matches!(e, EntityEvent::LevelEvent { .. }))
    );
    assert_eq!(hooks.calls().len(), 1);
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "the three axes and the random"
)]
fn flying_bat_picks_a_target_and_steers_toward_it() {
    let mut h = harness();
    set_bat(&mut h, |data| data.flags = 0);
    h.run(custom_server_ai_step);
    let mut r = JavaRandom::new(42);
    let x = AT.x + f64::from(r.next_int(7)) - f64::from(r.next_int(7));
    let y = AT.y + f64::from(r.next_int(6)) - 2.0;
    let z = AT.z + f64::from(r.next_int(7)) - f64::from(r.next_int(7));
    #[allow(clippy::cast_possible_truncation)]
    let target = BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let data = bat(&mut h);
    assert_eq!(data.target, Some(target));
    let sign = |v: f64| {
        if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            v
        }
    };
    let tenth = f64::from(0.1_f32);
    let expected = Vec3::new(
        sign(f64::from(target.x) + 0.5 - AT.x) * 0.5 * tenth,
        sign(f64::from(target.y) + 0.1 - AT.y) * f64::from(0.7_f32) * tenth,
        sign(f64::from(target.z) + 0.5 - AT.z) * 0.5 * tenth,
    );
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert_eq!(base.motion, expected);
    // Then the resting roll (no ceiling: nothing changes).
    r.next_int(100);
    assert_eq!(next_e(&mut h.world), r.next_long());
    assert!(!is_resting(&bat(&mut h)));
}

#[test]
fn flying_bat_keeps_a_target_unless_the_thirty_roll_hits() {
    let mut h = harness();
    let target = BlockPos::new(5, 66, 5);
    set_bat(&mut h, |data| {
        data.flags = 0;
        data.target = Some(target);
    });
    h.run(custom_server_ai_step);
    let mut r = JavaRandom::new(42);
    let repick = r.next_int(30) == 0;
    if repick {
        for bound in [7, 7, 6, 7, 7] {
            r.next_int(bound);
        }
    } else {
        assert_eq!(bat(&mut h).target, Some(target));
    }
    r.next_int(100);
    assert_eq!(next_e(&mut h.world), r.next_long());
}

#[test]
fn tick_tail_hangs_a_resting_bat_and_slows_a_flying_one() {
    let mut h = harness();
    {
        let base = &mut h.world.context().entities.get_mut(h.id).unwrap().base;
        base.pos = Vec3::new(0.5, 64.3, 0.5);
        base.motion = Vec3::new(0.1, 0.2, 0.3);
        base.fall_distance = 3.0;
    }
    after_tick(&mut h.world, h.id);
    let base = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .clone();
    assert_eq!(base.motion, Vec3::default());
    assert_eq!(base.pos.y, 65.0 - f64::from(0.9_f32));
    assert_eq!(base.fall_distance, 0.0);

    set_bat(&mut h, |data| data.flags = 0);
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .motion = Vec3::new(0.1, 0.5, 0.3);
    after_tick(&mut h.world, h.id);
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert_eq!(base.motion, Vec3::new(0.1, 0.5 * 0.6, 0.3));
}

#[test]
fn hurt_wakes_a_resting_bat() {
    let mut h = harness();
    crate::entity::mob::living::hurt_stored(
        &mut h.world,
        h.id,
        &DamageSource::of("minecraft:generic"),
        1.0,
    );
    assert!(!is_resting(&bat(&mut h)));
}

#[test]
fn invulnerable_bat_stays_resting_when_hurt() {
    let mut h = harness();
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .invulnerable = true;
    crate::entity::mob::living::hurt_stored(
        &mut h.world,
        h.id,
        &DamageSource::of("minecraft:generic"),
        1.0,
    );
    assert!(is_resting(&bat(&mut h)));
}

#[test]
fn resting_bat_draws_before_its_ambient_sound() {
    let mut h = harness();
    crate::entity::mob::spawn::play_ambient_sound(&mut h.world, h.id);
    let mut r = JavaRandom::new(42);
    let plays = r.next_int(4) == 0;
    let sounds: Vec<(f32, f32)> = h
        .world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|e| match e {
            EntityEvent::Sound { volume, pitch, .. } => Some((volume, pitch)),
            _ => None,
        })
        .collect();
    if plays {
        let pitch = ((r.next_float() - r.next_float()) * 0.2 + 1.0) * 0.95;
        assert_eq!(sounds, vec![(0.1, pitch)]);
    } else {
        assert!(sounds.is_empty());
    }
    assert_eq!(next_e(&mut h.world), r.next_long());
}

#[test]
fn bat_is_never_pushed() {
    let mut world = MemoryWorld::new();
    let bat = world.add_mob("minecraft:bat", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.6, 64.0, 0.5));
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id: zombie,
    };
    crate::entity::mob::push::push_entities(&mut cx);
    let entities = &world.context_ref().entities;
    assert_eq!(entities.get(bat).unwrap().base.motion, Vec3::default());
    assert_eq!(entities.get(zombie).unwrap().base.motion, Vec3::default());
}

/// A dark room: a stone floor at y = −1 and a stone ceiling at y = 4 over chunk (0, 0).
fn cave() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, -1, z), stone());
            world.put(BlockPos::new(x, 4, z), stone());
        }
    }
    world.light_all();
    world
}

#[test]
fn spawn_rule_draws_a_boolean_then_the_light_test_under_the_surface() {
    let world = cave();
    let at = BlockPos::new(8, 0, 8);
    for seed in 0..16 {
        let mut l = LegacyRandom::new(seed);
        let mut reference = LegacyRandom::new(seed);
        let ok = check_spawn_rules(&world, ty(), SpawnReason::Natural, at, &mut l);
        let expected = reference.next_int_bounded(2) == 0 && reference.next_int_bounded(4) >= 0;
        assert_eq!(ok, expected, "seed {seed}");
        assert_eq!(l.next_long(), reference.next_long(), "seed {seed}");
    }
}

#[test]
fn spawn_rule_refuses_at_or_above_the_surface_without_draws() {
    let world = cave();
    let at = BlockPos::new(8, 5, 8);
    let mut l = LegacyRandom::new(3);
    assert!(!check_spawn_rules(
        &world,
        ty(),
        SpawnReason::Natural,
        at,
        &mut l
    ));
    assert_eq!(l.next_long(), LegacyRandom::new(3).next_long());
}

#[test]
fn spawn_rule_needs_a_bat_floor() {
    let mut world = cave();
    let at = BlockPos::new(8, 0, 8);
    world.put(
        BlockPos::new(8, -1, 8),
        plank_data::blocks::default_state("minecraft:oak_planks").unwrap(),
    );
    let mut l = LegacyRandom::new(0);
    assert!(!check_spawn_rules(
        &world,
        ty(),
        SpawnReason::Natural,
        at,
        &mut l
    ));
    let _ = world.min_y();
}
