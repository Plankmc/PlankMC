//! AQ's squid and glow squid tests: the record, constructor and `finalizeSpawn` against the
//! mobdata oracle, the spawn rules against the spawn oracle and their dark-water and
//! surface-water cases, the two goals, the stroke and land `aiStep`, the travel, the air on
//! land, the ink and the glow squid's darkness.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::f32::consts::{PI, TAU};

use plank_types::{BlockPos, Vec3};

use super::super::super::species::{GlowSquidData, Species, SquidData};
use super::super::super::{Mob, spawn};
use super::super::glow_squid;
use super::{SquidGoal, ai_step, spawn_ink, travel};
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::item::{mth_cos, mth_sin};
use crate::entity::physics::inside::ContactBody;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::SpawnReason;
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::events::{Particle, WorldEvent};
use crate::world::memory::MemoryWorld;

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn squid(world: &mut MemoryWorld, id: i32) -> &mut SquidData {
    super::data_mut(&mut mob(world, id).species).unwrap()
}

fn base(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

/// A squid in an empty level, in water as far as its flags go.
fn harness(name: &str) -> Harness {
    let mut h = Harness::new(name, Vec3::new(0.5, 64.0, 0.5));
    base(&mut h.world, h.id).physics.in_water = true;
    h
}

/// Fills the cells `from..=to` with water.
fn water(world: &mut MemoryWorld, from: BlockPos, to: BlockPos) {
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                world.put(BlockPos::new(x, y, z), state("water"));
            }
        }
    }
}

/// One sent particle: kind, position, spread, speeds, count.
type Sent = (Particle, [f64; 3], [f32; 3], [f32; 3], i32);

fn particles(world: &MemoryWorld) -> Vec<Sent> {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::Particles {
                particle,
                pos,
                dist,
                max_speed,
                count,
                ..
            } => Some((*particle, *pos, *dist, *max_speed, *count)),
            _ => None,
        })
        .collect()
}

fn particle_id(name: &str) -> u32 {
    plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of(name))
        .unwrap()
}

fn sounds_named(world: &MemoryWorld, name: &str) -> Vec<(f32, f32)> {
    let id = crate::entity::mob::sounds::sound_id(name).unwrap();
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|e| match e {
            EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } if *sound == id => Some((*volume, *pitch)),
            _ => None,
        })
        .collect()
}

// =============================================================================================
// Record, constructor, finalizeSpawn, codec
// =============================================================================================

/// The constructor draws the UUID and the yaw, then the tentacle speed, from `E`; the squids
/// are ageable, simulated, typed and not pushed by fluids.
#[test]
fn constructor_draws_the_tentacle_speed_last() {
    for name in ["squid", "glow_squid"] {
        let mut world = MemoryWorld::new();
        world.context().entity_random = JavaRandom::new(42);
        let entity = spawn::create(&mut world, ty(name), Vec3::new(0.5, 64.0, 0.5));
        let mut e = JavaRandom::new(42);
        let _ = (e.next_long(), e.next_long());
        let yaw = e.next_float() * TAU;
        let speed = 1.0 / (e.next_float() + 1.0) * 0.2;
        assert_eq!(entity.base.yaw, yaw, "{name}");
        let EntityKind::Mob(record) = &entity.kind else {
            unreachable!()
        };
        assert_eq!(super::data(&record.species).unwrap().tentacle_speed, speed);
        assert!(record.mob.ageable.is_some(), "{name} is an AgeableMob");
        assert!(record.species.has_runtime_codec());
        assert!(!record.species.is_ageable(), "{name} is not an Animal");
        assert_eq!(
            world.context().entity_random.next_long(),
            e.next_long(),
            "nothing else was drawn"
        );
        assert_eq!(
            super::super::super::sounds::ambient_interval(record),
            120,
            "{name}"
        );
        assert_eq!(
            super::super::super::living::sound_volume(ty(name)),
            0.4,
            "{name}"
        );
        assert_eq!(
            super::super::super::dimensions(ty(name), &record.species, true),
            (0.5, 0.5, 0.37),
            "{name} baby box"
        );
    }
    let squid = Species::for_type(ty("squid"));
    assert_eq!(squid, Species::Squid(SquidData::default()));
    assert!(squid.is_water_creature());
    assert_eq!(
        Species::for_type(ty("glow_squid")),
        Species::GlowSquid(GlowSquidData::default())
    );
}

/// The oracle's `S` lines of both squids (seeds 0 to 5 on easy, normal and hard): the
/// ageable `finalizeSpawn` from `L`, the saved keys (the glow squid's `DarkTicksRemaining`).
#[test]
fn finalize_spawn_matches_the_mobdata_oracle() {
    use super::super::super::tests::{digest, s_line};
    const ORACLE: [(&str, &str, i64, &str); 36] = [
        ("glow_squid", "easy", 0, "5aaa6f0bc7d67001"),
        ("glow_squid", "easy", 1, "4e833ffd44da5f41"),
        ("glow_squid", "easy", 2, "4b9e1a9bac0ea91f"),
        ("glow_squid", "easy", 3, "2d4c5cea31ea64ca"),
        ("glow_squid", "easy", 4, "15dfb386ad849073"),
        ("glow_squid", "easy", 5, "c6d195a1db05ccc6"),
        ("glow_squid", "normal", 0, "c82b5cd46d212ef4"),
        ("glow_squid", "normal", 1, "01d05a6dde9b2c2a"),
        ("glow_squid", "normal", 2, "948daeade84b3caf"),
        ("glow_squid", "normal", 3, "b4f7598f301f2263"),
        ("glow_squid", "normal", 4, "d681cd1949d053b5"),
        ("glow_squid", "normal", 5, "d1ee26b452f22bbb"),
        ("glow_squid", "hard", 0, "288a078a98814b92"),
        ("glow_squid", "hard", 1, "88a4407b84ce6924"),
        ("glow_squid", "hard", 2, "b54a917d58d754c0"),
        ("glow_squid", "hard", 3, "c77a1f343b9d3444"),
        ("glow_squid", "hard", 4, "7ba70c61c2439a79"),
        ("glow_squid", "hard", 5, "80b53897adc7b004"),
        ("squid", "easy", 0, "aa461575e8b23f10"),
        ("squid", "easy", 1, "d9b3778690dd51a2"),
        ("squid", "easy", 2, "ddc68cc278ca791c"),
        ("squid", "easy", 3, "0b9d284fc4ced43e"),
        ("squid", "easy", 4, "94827950ac1c43e8"),
        ("squid", "easy", 5, "93e9078b6ea122e3"),
        ("squid", "normal", 0, "270d1c867f3e29f7"),
        ("squid", "normal", 1, "93f80c219c187062"),
        ("squid", "normal", 2, "2f7c3c437013b44b"),
        ("squid", "normal", 3, "e76367a06292cc77"),
        ("squid", "normal", 4, "164d33c3fe8ccd8b"),
        ("squid", "normal", 5, "ed9cfe501b300d81"),
        ("squid", "hard", 0, "225f4658170fa689"),
        ("squid", "hard", 1, "bfff1641945cd412"),
        ("squid", "hard", 2, "aa05945de1c75426"),
        ("squid", "hard", 3, "3db526b7edb29eee"),
        ("squid", "hard", 4, "b79de81c3f0b171a"),
        ("squid", "hard", 5, "6ca7620162bdebd7"),
    ];
    let mut failures = Vec::new();
    for (name, difficulty, seed, expected) in ORACLE {
        let level = match difficulty {
            "easy" => 1,
            "normal" => 2,
            _ => 3,
        };
        let line = s_line(name, (difficulty, level), seed);
        if digest(&line) != expected {
            failures.push(line);
        }
    }
    assert!(failures.is_empty(), "differ:\n{}", failures.join("\n"));
}

/// `DarkTicksRemaining` round-trips and drives the synched value; the squid saves nothing of
/// its own.
#[test]
fn glow_squid_codec_round_trips_the_dark_ticks() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:glow_squid", Vec3::new(0.5, 64.0, 0.5));
    let slot = index(ty("glow_squid"), "DATA_DARK_TICKS_REMAINING").unwrap();
    assert_eq!(slot, 18);
    assert_eq!(
        base(&mut world, id).data.get(slot),
        None,
        "default at pairing"
    );
    match &mut mob(&mut world, id).species {
        Species::GlowSquid(glow) => glow.dark_ticks = 42,
        _ => unreachable!(),
    }
    let entity = world.context_ref().entities.get(id).unwrap();
    let nbt = crate::entity::nbt::encode(entity).unwrap();
    assert_eq!(nbt.int("DarkTicksRemaining"), Some(42));
    assert_eq!(nbt.int("Age"), Some(0), "the ageable keys");
    let mut e = JavaRandom::new(1);
    let crate::entity::nbt::Decoded::Record(loaded) = crate::entity::nbt::decode_with(&nbt, &mut e)
    else {
        panic!("a glow squid decodes into a record");
    };
    let EntityKind::Mob(record) = &loaded.kind else {
        unreachable!()
    };
    assert!(matches!(&record.species, Species::GlowSquid(g) if g.dark_ticks == 42));
    assert_eq!(loaded.base.data.get(slot), Some(&DataValue::Int(42)));

    let id = world.add_mob("minecraft:squid", Vec3::new(4.5, 64.0, 0.5));
    let entity = world.context_ref().entities.get(id).unwrap();
    let nbt = crate::entity::nbt::encode(entity).unwrap();
    assert_eq!(nbt.int("DarkTicksRemaining"), None);
}

// =============================================================================================
// Spawn rules
// =============================================================================================

/// The spawn oracle's `R` lines of both squids on the ground and in the water fixture (the
/// flat level's sea level is −63): the four gates and the draws they leave.
#[test]
fn placement_gates_match_the_spawn_oracle() {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    const ORACLE: [(&str, &str, i64, &str); 8] = [
        ("spawn_ground", "glow_squid", 0, "b8b44057acdd0f92"),
        ("spawn_ground", "glow_squid", 1, "d1e2507bfe74afcf"),
        ("spawn_ground", "squid", 0, "e1fa1ff9554164f9"),
        ("spawn_ground", "squid", 1, "aabc4d47c17dcd2d"),
        ("spawn_water", "glow_squid", 0, "543c1bccd1f1bbd6"),
        ("spawn_water", "glow_squid", 1, "945b6fc620aa8ab5"),
        ("spawn_water", "squid", 0, "e2b39edbec3964bb"),
        ("spawn_water", "squid", 1, "54abec51827a41eb"),
    ];
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, placement_for,
    };
    for (fixture, name, seed, expected) in ORACLE {
        let mut world = MemoryWorld::new();
        world.set_sea_level(-63);
        for x in 64..96 {
            for z in 64..96 {
                world.put(BlockPos::new(x, 63, z), state("stone"));
            }
        }
        let (fx, fy) = if fixture == "spawn_water" {
            water(
                &mut world,
                BlockPos::new(68, 64, 68),
                BlockPos::new(76, 67, 76),
            );
            (8, 1)
        } else {
            (8, 0)
        };
        let pos = BlockPos::new(64 + fx, 64 + fy, 64 + fx);
        let type_id = ty(name);
        let entity = spawn::create(
            &mut world,
            type_id,
            Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            ),
        );
        world.context().random = LegacyRandom::new(seed);
        world.context().entity_random = JavaRandom::new(seed + 1000);
        let placement = placement_for(type_id);
        let position = check_position(&world, type_id, placement, pos);
        let mut l = std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
        let type_rule = check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
        let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
        world.context().random = l;
        let obstruction = check_obstruction(&world, &entity);
        let line = format!(
            "R {fixture} 0 {name} {seed} pos={fx},{fy},{fx} place=in_water \
             height=MOTION_BLOCKING_NO_LEAVES ok={position}/{type_rule}/{mob_rule}/{obstruction} \
             lr={:x} mr={:x}",
            world.context().random.next_long(),
            world.context().entity_random.next_long()
        );
        let hash = Sha256::digest(line.as_bytes());
        let hex = hash[..8].iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        assert_eq!(hex, expected, "{line}");
    }
}

/// `checkSurfaceAgeableWaterCreatureSpawnRules`: within 13 below the sea level, water fluid
/// below and a plain water block above; the cell itself is the placement's.
#[test]
fn squid_surface_rule_reads_below_and_above() {
    use crate::entity::mob::placement::check_type_rule;
    let mut world = MemoryWorld::new();
    world.set_sea_level(62);
    let pos = BlockPos::new(0, 60, 0);
    let check = |world: &MemoryWorld, pos: BlockPos| {
        check_type_rule(
            world,
            ty("squid"),
            SpawnReason::Natural,
            pos,
            &mut LegacyRandom::new(0),
        )
    };
    water(&mut world, BlockPos::new(0, 59, 0), BlockPos::new(0, 61, 0));
    assert!(check(&world, pos), "water below and above");
    world.put(BlockPos::new(0, 61, 0), state("air"));
    assert!(!check(&world, pos), "no water block above");
    world.put(BlockPos::new(0, 61, 0), state("water"));
    world.put(BlockPos::new(0, 60, 0), state("air"));
    assert!(check(&world, pos), "the cell itself is not read");
    world.put(BlockPos::new(0, 59, 0), state("stone"));
    assert!(!check(&world, pos), "no water below");
    world.put(BlockPos::new(0, 59, 0), state("water"));
    water(&mut world, BlockPos::new(0, 47, 0), BlockPos::new(0, 50, 0));
    assert!(check(&world, BlockPos::new(0, 49, 0)), "13 below the sea");
    assert!(!check(&world, BlockPos::new(0, 48, 0)), "14 below the sea");
}

/// `checkGlowSquidSpawnRules`: 33 or more below the sea level, raw brightness 0 without the
/// level's darkening, and a plain water block.
#[test]
fn glow_squid_rule_needs_dark_plain_water_deep_down() {
    use crate::entity::mob::placement::check_type_rule;
    let mut world = MemoryWorld::new();
    world.set_sea_level(63);
    let deep = BlockPos::new(0, 30, 0);
    let check = |world: &MemoryWorld, pos: BlockPos| {
        check_type_rule(
            world,
            ty("glow_squid"),
            SpawnReason::Natural,
            pos,
            &mut LegacyRandom::new(0),
        )
    };
    world.put(deep, state("water"));
    world.put(BlockPos::new(0, 31, 0), state("water"));
    world.set_sky_light(deep, 0);
    world.set_block_light(deep, 0);
    world.set_sky_light(BlockPos::new(0, 31, 0), 0);
    assert!(check(&world, deep), "dark water 33 below the sea");
    assert!(!check(&world, BlockPos::new(0, 31, 0)), "32 below the sea");

    world.put(deep, state("seagrass"));
    assert!(
        crate::fluids::state::fluid_state(world.state(deep)).is_water(),
        "seagrass holds water"
    );
    assert!(!check(&world, deep), "a waterlogged block is not water");
    world.put(deep, state("water"));

    world.set_block_light(deep, 1);
    assert!(!check(&world, deep), "block light");
    world.set_block_light(deep, 0);
    world.set_sky_light(deep, 4);
    world.context().environment.sky_darken = 11;
    assert!(
        !check(&world, deep),
        "the raw sky light counts without the night's darkening"
    );
}

// =============================================================================================
// Goals
// =============================================================================================

/// The squid's two goals, no flags, in insertion order.
#[test]
fn goals_in_insertion_order() {
    for name in ["minecraft:squid", "minecraft:glow_squid"] {
        let mut h = harness(name);
        let ai = mob(&mut h.world, h.id).ai.as_deref().unwrap();
        let goals: Vec<(i32, &str, u8, bool)> = ai
            .goals
            .goals
            .iter()
            .map(|g| {
                (
                    g.priority,
                    g.goal.java_name(),
                    g.goal.flags(),
                    g.goal.requires_update_every_tick(),
                )
            })
            .collect();
        assert_eq!(
            goals,
            [
                (0, "SquidRandomMovementGoal", 0, false),
                (1, "SquidFleeGoal", 0, true)
            ]
        );
    }
}

/// `SquidRandomMovementGoal.tick`: `nextInt(25)` first; a squid without a vector picks one
/// from an angle and a height; a squid with one keeps it unless the roll is 0; past 100 idle
/// ticks the vector is cleared without a draw.
#[test]
fn random_movement_draws_in_order() {
    let mut h = harness("minecraft:squid");
    h.world.context().entity_random = JavaRandom::new(7);
    let mut goal = SquidGoal::RandomMovement;
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.tick(cx));
    let mut e = JavaRandom::new(7);
    let _roll = e.next_int(25);
    let angle = e.next_float() * TAU;
    let y = -0.1_f32 + e.next_float() * 0.2;
    let expected = Vec3::new(
        f64::from(mth_cos(angle) * 0.2),
        f64::from(y),
        f64::from(mth_sin(angle) * 0.2),
    );
    assert_eq!(squid(&mut h.world, h.id).movement_vector, expected);

    // With a vector, in water: only the roll, unless it is 0.
    for _ in 0..40 {
        let roll = e.next_int(25);
        let before = squid(&mut h.world, h.id).movement_vector;
        h.run(|cx| goal.tick(cx));
        if roll == 0 {
            let angle = e.next_float() * TAU;
            let y = -0.1_f32 + e.next_float() * 0.2;
            assert_eq!(
                squid(&mut h.world, h.id).movement_vector,
                Vec3::new(
                    f64::from(mth_cos(angle) * 0.2),
                    f64::from(y),
                    f64::from(mth_sin(angle) * 0.2)
                )
            );
        } else {
            assert_eq!(squid(&mut h.world, h.id).movement_vector, before);
        }
    }
    // Out of water: a new vector at every tick.
    base(&mut h.world, h.id).physics.in_water = false;
    h.run(|cx| goal.tick(cx));
    let _ = (e.next_int(25), e.next_float(), e.next_float());
    assert_eq!(h.world.context().entity_random.next_long(), e.next_long());

    mob(&mut h.world, h.id).mob.body.no_action_time = 101;
    h.world.context().entity_random = JavaRandom::new(3);
    h.run(|cx| goal.tick(cx));
    assert_eq!(squid(&mut h.world, h.id).movement_vector, Vec3::ZERO);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        JavaRandom::new(3).next_long(),
        "no draw"
    );
}

/// `SquidFleeGoal`: in water within 10 blocks of the last attacker; a twentieth of the offset
/// scaled by `3 − (d − 5) / 5`, level towards air, kept towards a solid block.
#[test]
fn flee_goal_aims_away_from_the_attacker() {
    let mut h = harness("minecraft:squid");
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(3.5, 62.0, 0.5));
    let mut goal = SquidGoal::Flee { flee_ticks: 7 };
    assert!(!h.run(|cx| goal.can_use(cx)), "no attacker");
    mob(&mut h.world, h.id).mob.last_hurt_by_mob = Some((EntityRef::Stored(zombie), 0));
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(goal, SquidGoal::Flee { flee_ticks: 0 });

    // Away by (−3, 2, 0), length √13: three times that, towards water at (−3, 66, 0).
    h.world.put(BlockPos::new(-3, 66, 0), state("water"));
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal, SquidGoal::Flee { flee_ticks: 1 });
    assert_eq!(
        squid(&mut h.world, h.id).movement_vector,
        Vec3::new(-9.0 / 20.0, 6.0 / 20.0, 0.0)
    );
    // Towards air it stays level.
    h.world.put(BlockPos::new(-3, 66, 0), state("air"));
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        squid(&mut h.world, h.id).movement_vector,
        Vec3::new(-9.0 / 20.0, 0.0, 0.0)
    );
    // Towards stone nothing changes.
    squid(&mut h.world, h.id).movement_vector = Vec3::new(0.01, 0.0, 0.0);
    h.world.put(BlockPos::new(-3, 66, 0), state("stone"));
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        squid(&mut h.world, h.id).movement_vector,
        Vec3::new(0.01, 0.0, 0.0)
    );
    // Beyond 5 blocks the speed drops: 8 away gives 2.4.
    base(&mut h.world, zombie).pos = Vec3::new(8.5, 64.0, 0.5);
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        squid(&mut h.world, h.id).movement_vector,
        Vec3::new(-8.0 * (3.0 - (8.0 - 5.0) / 5.0) / 20.0, 0.0, 0.0)
    );
    // 10 blocks or out of water: no flight.
    base(&mut h.world, zombie).pos = Vec3::new(10.5, 64.0, 0.5);
    assert!(!h.run(|cx| goal.can_continue(cx)));
    base(&mut h.world, zombie).pos = Vec3::new(9.5, 64.0, 0.5);
    assert!(h.run(|cx| goal.can_continue(cx)));
    base(&mut h.world, h.id).physics.in_water = false;
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

// =============================================================================================
// aiStep and travel
// =============================================================================================

/// In water, past three quarters of the first half of a stroke the motion becomes the
/// movement vector; the body yaw, yaw, roll and pitch follow it.
#[test]
fn stroke_sets_the_motion_and_turns_the_body() {
    let mut h = harness("minecraft:squid");
    {
        let s = squid(&mut h.world, h.id);
        s.tentacle_speed = 0.2;
        s.tentacle_movement = 2.2;
        s.movement_vector = Vec3::new(0.1, 0.05, 0.0);
        s.x_body_rot = 3.0;
    }
    mob(&mut h.world, h.id).mob.body.body_yaw = 10.0;
    h.world.context().entity_random = JavaRandom::new(5);
    h.mob(ai_step);

    let tentacle = 2.2_f32 + 0.2;
    let scale = tentacle / PI;
    let s = squid(&mut h.world, h.id).clone();
    assert_eq!(s.tentacle_movement, tentacle);
    assert_eq!(s.old_tentacle_movement, 2.2);
    assert_eq!(s.x_body_rot_o, 3.0);
    assert_eq!(s.tentacle_angle, mth_sin(scale * scale * PI) * PI * 0.25);
    assert_eq!(s.rotate_speed, 1.0);
    assert_eq!(base(&mut h.world, h.id).motion, Vec3::new(0.1, 0.05, 0.0));
    #[allow(clippy::cast_possible_truncation)]
    let yaw_to = -(crate::util::mth::atan2(0.1, 0.0) as f32) * (180.0 / PI);
    let body_yaw = 10.0 + (yaw_to - 10.0) * 0.1;
    assert_eq!(mob(&mut h.world, h.id).mob.body.body_yaw, body_yaw);
    assert_eq!(base(&mut h.world, h.id).yaw, body_yaw);
    assert_eq!(s.z_body_rot, PI * 1.5);
    let horizontal = (0.1_f64 * 0.1 + 0.0 * 0.0).sqrt();
    #[allow(clippy::cast_possible_truncation)]
    let pitch_to = -(crate::util::mth::atan2(horizontal, 0.05) as f32) * (180.0 / PI);
    assert_eq!(s.x_body_rot, 3.0 + (pitch_to - 3.0) * 0.1);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        JavaRandom::new(5).next_long(),
        "no draw"
    );

    // The second half keeps 0.9 of the motion and slows the roll.
    squid(&mut h.world, h.id).tentacle_movement = 4.0;
    h.mob(ai_step);
    let s = squid(&mut h.world, h.id).clone();
    assert_eq!(s.tentacle_angle, 0.0);
    assert_eq!(s.rotate_speed, 0.99);
    assert_eq!(
        base(&mut h.world, h.id).motion,
        Vec3::new(0.1 * 0.9, 0.05 * 0.9, 0.0)
    );
}

/// Past 2π the stroke wraps: `nextInt(10)` (a 0 draws a new speed) and entity event 19.
#[test]
fn tentacle_wrap_draws_and_broadcasts() {
    let mut h = harness("minecraft:squid");
    let mut found_new_speed = false;
    for seed in 0..40 {
        squid(&mut h.world, h.id).tentacle_movement = 6.2;
        squid(&mut h.world, h.id).tentacle_speed = 0.2;
        h.world.context().entity_random = JavaRandom::new(seed);
        h.world.context().events.entities.take();
        h.mob(ai_step);
        let mut e = JavaRandom::new(seed);
        let speed = if e.next_int(10) == 0 {
            found_new_speed = true;
            1.0 / (e.next_float() + 1.0) * 0.2
        } else {
            0.2
        };
        let s = squid(&mut h.world, h.id).clone();
        assert_eq!(s.tentacle_movement, 6.2_f32 + 0.2 - TAU);
        assert_eq!(s.tentacle_speed, speed, "seed {seed}");
        assert_eq!(h.world.context().entity_random.next_long(), e.next_long());
        let events = h.world.context().events.entities.take();
        assert!(events.contains(&EntityEvent::EntityEvent {
            id: h.id,
            event: 19
        }));
    }
    assert!(found_new_speed);
}

/// On land the motion turns vertical: `(y − 0.08) × 0.98`; the pitch eases towards −90.
#[test]
fn on_land_the_squid_only_falls() {
    let mut h = harness("minecraft:squid");
    base(&mut h.world, h.id).physics.in_water = false;
    base(&mut h.world, h.id).motion = Vec3::new(0.3, -0.2, 0.1);
    squid(&mut h.world, h.id).tentacle_movement = 1.0;
    squid(&mut h.world, h.id).tentacle_speed = 0.1;
    h.mob(ai_step);
    assert_eq!(
        base(&mut h.world, h.id).motion,
        Vec3::new(
            0.0,
            (-0.2 - 0.08) * f64::from(crate::living::travel::modified_friction(0.98, 1.0)),
            0.0
        )
    );
    let s = squid(&mut h.world, h.id).clone();
    assert_eq!(s.x_body_rot, -90.0 * 0.02);
    assert_eq!(s.tentacle_angle, mth_sin(1.0_f32 + 0.1).abs() * PI * 0.25);
}

/// `Squid.travel` is a bare `move(SELF, motion)`: no drag, gravity or input.
#[test]
fn travel_moves_by_the_motion_alone() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:squid", Vec3::new(0.5, 64.0, 0.5));
    base(&mut world, id).motion = Vec3::new(0.1, 0.0, 0.05);
    assert!(travel(&mut world, id).is_none());
    let b = base(&mut world, id);
    assert_eq!(b.pos, Vec3::new(0.6, 64.0, 0.55));
    assert_eq!(b.motion, Vec3::new(0.1, 0.0, 0.05));
}

/// One whole tick in still water: the travel moves by the motion the last stroke left (no
/// fluid push, drag or gravity), and the fluids do not push the squids.
#[test]
fn a_tick_in_water_moves_by_the_motion() {
    let mut world = MemoryWorld::new();
    water(
        &mut world,
        BlockPos::new(-4, 60, -4),
        BlockPos::new(4, 68, 4),
    );
    let id = world.add_mob("minecraft:squid", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 2.5));
    assert!(!ContactBody::of_stored(&world, id).unwrap().pushed_by_fluid);
    assert!(
        ContactBody::of_stored(&world, zombie)
            .unwrap()
            .pushed_by_fluid
    );
    crate::entity::mob::remove_mob(&mut world, zombie, crate::entity::RemovalReason::Discarded);
    squid(&mut world, id).tentacle_movement = 4.0;
    base(&mut world, id).motion = Vec3::new(0.05, 0.02, 0.0);
    crate::entity::mob::tick::tick(&mut world, &mut crate::entity::players::NoPlayers, id);
    let b = base(&mut world, id);
    assert_eq!(b.pos, Vec3::new(0.5 + 0.05, 64.0 + 0.02, 0.5));
    assert_eq!(b.motion, Vec3::new(0.05 * 0.9, 0.02 * 0.9, 0.0));
}

/// `AgeableWaterCreature.handleAirSupply`: on land the air before the tick less 1, at −20
/// back to 0 with 2 `drown` damage; in water 300.
#[test]
fn air_runs_out_on_land() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 63, 0), state("stone"));
    let id = world.add_mob("minecraft:squid", Vec3::new(0.5, 64.0, 0.5));
    crate::entity::mob::tick::base_tick(&mut world, id);
    assert_eq!(base(&mut world, id).air, 299);
    let slot = index(ty("squid"), "DATA_AIR_SUPPLY_ID").unwrap();
    assert_eq!(
        base(&mut world, id).data.get(slot),
        Some(&DataValue::Int(299))
    );
    base(&mut world, id).air = -19;
    crate::entity::mob::tick::base_tick(&mut world, id);
    assert_eq!(base(&mut world, id).air, 0);
    assert_eq!(mob(&mut world, id).living.health, 8.0);

    let mut world = MemoryWorld::new();
    water(
        &mut world,
        BlockPos::new(-1, 63, -1),
        BlockPos::new(1, 66, 1),
    );
    let id = world.add_mob("minecraft:squid", Vec3::new(0.5, 64.0, 0.5));
    base(&mut world, id).air = 250;
    crate::entity::mob::tick::base_tick(&mut world, id);
    assert_eq!(base(&mut world, id).air, 300);
}

// =============================================================================================
// Ink and darkness
// =============================================================================================

/// `spawnInk`: the squirt sound (two pitch draws), then 30 particles of three draws each,
/// from below the body along its old pitch and yaw, count 0, speed 0.1.
#[test]
fn ink_draws_in_order() {
    let mut h = harness("minecraft:squid");
    mob(&mut h.world, h.id).mob.body.old_body_yaw = 0.0;
    h.world.context().entity_random = JavaRandom::new(11);
    h.mob(spawn_ink);
    let mut e = JavaRandom::new(11);
    let pitch = (e.next_float() - e.next_float()) * 0.2 + 1.0;
    assert_eq!(
        sounds_named(&h.world, "minecraft:entity.squid.squirt"),
        [(0.4, pitch)]
    );
    let ink = particles(&h.world);
    assert_eq!(ink.len(), 30);
    for (particle, pos, dist, speed, count) in ink {
        // No rotation: the offsets are the drawn ones.
        let x = f64::from(e.next_float()) * 0.6 - 0.3;
        let z = f64::from(e.next_float()) * 0.6 - 0.3;
        let scale = f64::from(0.3_f32 + e.next_float() * 2.0);
        assert_eq!(
            particle,
            Particle::Simple(particle_id("minecraft:squid_ink"))
        );
        assert_eq!(pos, [0.5, 64.0 - 1.0 + 0.5, 0.5]);
        #[allow(clippy::cast_possible_truncation)]
        let expected = [(x * scale) as f32, (-scale) as f32, (z * scale) as f32];
        assert_eq!(dist, expected);
        assert_eq!(speed, [0.1; 3]);
        assert_eq!(count, 0);
    }
    assert_eq!(h.world.context().entity_random.next_long(), e.next_long());
}

/// A hurt with an attacker inks; one without does not.
#[test]
fn ink_only_when_hurt_by_a_mob() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:squid", Vec3::new(0.5, 64.0, 0.5));
    let outcome = super::super::super::living::hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:generic"),
        1.0,
    );
    assert!(outcome.hurt);
    assert!(particles(&world).is_empty());
    assert!(sounds_named(&world, "minecraft:entity.squid.squirt").is_empty());

    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    mob(&mut world, id).living.damage_cooldown = 0;
    let source = DamageSource {
        kind: "minecraft:mob_attack".to_owned(),
        direct: Some(EntityRef::Stored(zombie)),
        causing: Some(EntityRef::Stored(zombie)),
        position: None,
    };
    let outcome = super::super::super::living::hurt_stored(&mut world, id, &source, 1.0);
    assert!(outcome.hurt);
    assert_eq!(particles(&world).len(), 30);
    assert_eq!(
        sounds_named(&world, "minecraft:entity.squid.squirt").len(),
        1
    );
}

/// The glow squid's dark timer counts down in `aiStep` (synched), after which the glow
/// particle's three doubles are drawn; a hurt inks with its own particle and sound, then sets
/// the timer to 100.
#[test]
fn glow_squid_darkness() {
    let mut h = harness("minecraft:glow_squid");
    let slot = index(ty("glow_squid"), "DATA_DARK_TICKS_REMAINING").unwrap();
    h.mob(|cx| glow_squid::set_dark_ticks(cx, 2));
    squid(&mut h.world, h.id).tentacle_speed = 0.1;
    h.world.context().entity_random = JavaRandom::new(9);
    h.mob(glow_squid::ai_step);
    assert_eq!(
        base(&mut h.world, h.id).data.get(slot),
        Some(&DataValue::Int(1))
    );
    h.mob(glow_squid::ai_step);
    h.mob(glow_squid::ai_step);
    assert_eq!(
        base(&mut h.world, h.id).data.get(slot),
        Some(&DataValue::Int(0)),
        "the change to 0 is sent"
    );
    assert!(matches!(&mob(&mut h.world, h.id).species, Species::GlowSquid(g) if g.dark_ticks == 0));
    let mut e = JavaRandom::new(9);
    for _ in 0..9 {
        e.next_double();
    }
    assert_eq!(h.world.context().entity_random.next_long(), e.next_long());

    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let source = DamageSource {
        kind: "minecraft:mob_attack".to_owned(),
        direct: Some(EntityRef::Stored(zombie)),
        causing: Some(EntityRef::Stored(zombie)),
        position: None,
    };
    let outcome = super::super::super::living::hurt_stored(&mut h.world, h.id, &source, 1.0);
    assert!(outcome.hurt);
    assert!(
        matches!(&mob(&mut h.world, h.id).species, Species::GlowSquid(g) if g.dark_ticks == 100)
    );
    assert_eq!(
        base(&mut h.world, h.id).data.get(slot),
        Some(&DataValue::Int(100))
    );
    let ink = particles(&h.world);
    assert_eq!(ink.len(), 30);
    assert_eq!(
        ink[0].0,
        Particle::Simple(particle_id("minecraft:glow_squid_ink"))
    );
    assert_eq!(
        sounds_named(&h.world, "minecraft:entity.glow_squid.squirt").len(),
        1
    );
}

/// The experience of a killed adult squid: 1 to 3 from the entity random.
#[test]
fn experience_is_one_to_three() {
    let mut h = harness("minecraft:squid");
    h.world.context().entity_random = JavaRandom::new(4);
    let xp = h.mob(super::experience_reward);
    assert_eq!(xp, 1 + JavaRandom::new(4).next_int(3));
}

/// A real player's attack: the squid remembers the player, inks, and flees from the
/// player's feet while in water.
#[test]
fn flees_and_inks_when_a_player_attacks() {
    const PLAYER: i32 = 900;
    let mut h = harness("minecraft:squid");
    h.world
        .set_players(vec![crate::world::PlayerFacts::standing(
            PLAYER,
            Vec3::new(-1.5, 64.0, 0.5),
        )]);
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(PLAYER)),
        causing: Some(EntityRef::Player(PLAYER)),
        position: None,
    };
    let outcome = super::super::super::living::hurt_stored(&mut h.world, h.id, &source, 1.0);
    assert!(outcome.hurt);
    assert!(matches!(
        mob(&mut h.world, h.id).mob.last_hurt_by_mob,
        Some((EntityRef::Player(PLAYER), _))
    ));
    assert_eq!(particles(&h.world).len(), 30);
    base(&mut h.world, h.id).physics.in_water = true;
    let mut goal = SquidGoal::Flee { flee_ticks: 0 };
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.tick(cx));
    // Away by (2, 0, 0) towards air at (2, 64, 0): three times that, level.
    assert_eq!(
        squid(&mut h.world, h.id).movement_vector,
        Vec3::new(6.0 / 20.0, 0.0, 0.0)
    );
}
