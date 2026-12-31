//! WD's tests (`m11c2_wd`): the warden's attributes and brain, its anger table, its vibration
//! listener, its digging and the M11c2 oracle lines that cover it.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::Vec3;

use super::super::warden_anger::{AngerLevel, AngerManagement};
use super::WardenPose;
use crate::entity::EntityKind;
use crate::entity::ai::brain::activity::Activity;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::Mob;
use crate::entity::mob::species::Species;
use crate::world::BlockWorld;

fn brain_of(h: &mut Harness) -> &mut crate::entity::ai::brain::Brain {
    let id = h.id;
    let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(id).unwrap().kind else {
        unreachable!()
    };
    mob.ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
        .unwrap()
}

#[test]
fn m11c2_wd_attributes_and_brain() {
    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let mob: &Mob = match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    };
    assert!(matches!(mob.species, Species::Warden(_)));
    assert!(mob.species.is_monster());
    assert!(mob.species.is_c2());
    assert!(mob.species.has_runtime_codec());
    let attributes = &mob.living.attributes;
    assert_eq!(attributes.value("minecraft:max_health"), 500.0);
    assert!((attributes.value("minecraft:movement_speed") - 0.3).abs() < 1.0e-7);
    assert_eq!(attributes.value("minecraft:attack_damage"), 30.0);
    assert_eq!(attributes.value("minecraft:attack_knockback"), 1.5);
    assert_eq!(attributes.value("minecraft:knockback_resistance"), 1.0);
    assert_eq!(attributes.value("minecraft:follow_range"), 24.0);
    assert_eq!(mob.living.health, 500.0);

    let brain = brain_of(&mut h);
    let sensors: Vec<&str> = brain.sensors().iter().map(|s| s.kind.name()).collect();
    assert_eq!(sensors, ["nearest_players", "warden_entity_sensor"]);
    assert!(brain.is_active(Activity::Core));
    assert!(brain.is_active(Activity::Idle));
    for memory in [
        crate::entity::ai::brain::memory::MemoryId::VibrationCooldown,
        crate::entity::ai::brain::memory::MemoryId::RecentProjectile,
        crate::entity::ai::brain::memory::MemoryId::TouchCooldown,
        crate::entity::ai::brain::memory::MemoryId::NearestAttackable,
        crate::entity::ai::brain::memory::MemoryId::DigCooldown,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    super::super::warden_ai::update_activity(brain);
    assert!(brain.is_active(Activity::Dig));
}

#[test]
fn m11c2_wd_anger_levels() {
    assert_eq!(AngerLevel::by_anger(0), AngerLevel::Calm);
    assert_eq!(AngerLevel::by_anger(39), AngerLevel::Calm);
    assert_eq!(AngerLevel::by_anger(40), AngerLevel::Agitated);
    assert_eq!(AngerLevel::by_anger(79), AngerLevel::Agitated);
    assert_eq!(AngerLevel::by_anger(80), AngerLevel::Angry);
    assert!(AngerLevel::by_anger(150).is_angry());
    assert_eq!(AngerLevel::Angry.minimum_anger(), 80);
}

#[test]
fn m11c2_wd_anger_increase_clamps_and_decays() {
    use crate::entity::EntityRef;
    let mut anger = AngerManagement::new(Vec::new());
    let target = EntityRef::Stored(7);
    assert_eq!(anger.increase_anger(target, 1, 35), 35);
    assert_eq!(anger.anger_of(target), 35);
    assert_eq!(anger.increase_anger(target, 1, 100), 135);
    assert_eq!(anger.increase_anger(target, 1, 100), 150);
    assert_eq!(anger.highest_anger, 150);
    anger.clear_anger(target);
    assert_eq!(anger.anger_of(target), 0);
    assert_eq!(anger.highest_anger, 0);
}

#[test]
fn m11c2_wd_anger_increase_sorts_immediately() {
    use crate::entity::EntityRef;
    let mut anger = AngerManagement::new(Vec::new());
    let low = EntityRef::Stored(7);
    let high = EntityRef::Stored(8);
    anger.increase_anger(low, 1, 35);
    anger.increase_anger(high, 2, 100);
    assert_eq!(anger.suspects, [high, low], "the angriest suspect first");
    anger.increase_anger(low, 1, 150);
    assert_eq!(anger.suspects, [low, high], "150 before 100");
    assert_eq!(anger.highest_anger, 150);
    anger.clear_anger(low);
    assert_eq!(anger.suspects, [high]);
    assert_eq!(anger.highest_anger, 100);
}

#[test]
fn m11c2_wd_pose_dimensions() {
    let base = (0.9_f32, 2.9_f32, 2.465_000_2_f32);
    assert_eq!(super::dimensions(base, WardenPose::Standing), base);
    let digging = super::dimensions(base, WardenPose::Digging);
    assert_eq!(digging, (0.9, 1.0, 0.85));
    let emerging = super::dimensions(base, WardenPose::Emerging);
    assert_eq!(emerging, (0.9, 1.0, 0.85));
}

// =============================================================================================
// The oracle
// =============================================================================================

/// One vibration posted next to a warden: heard at tick 8 (travel = floor(8)), then the
/// disturbance location, look target, sniff and vibration cooldowns, and 35 anger at the
/// villager that made it.
#[test]
fn m11c2_wd_listener_hears_a_vibration() {
    use crate::entity::ai::brain::memory::MemoryId;
    use crate::world::game_event::{GameEvent, GameEventContext};
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    let stone = crate::entity::nbt::parse_state("minecraft:stone").unwrap();
    for x in -8..16 {
        for z in -8..8 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    let id = world.add_mob("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    crate::entity::mob::spawn::on_added(&mut world, id);
    let dummy = world.add_mob("minecraft:villager", Vec3::new(8.5, 64.0, 0.5));
    world.post_game_event(
        GameEvent::from_name("entity_action").unwrap(),
        Vec3::new(8.5, 64.0, 0.5),
        &GameEventContext::of(crate::entity::EntityRef::Stored(dummy)),
    );
    assert_eq!(world.game_event_deliveries().len(), 1);
    for _ in 0..9 {
        world.step(1);
    }
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    let brain = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .unwrap();
    for memory in [
        MemoryId::DisturbanceLocation,
        MemoryId::LookTarget,
        MemoryId::SniffCooldown,
        MemoryId::VibrationCooldown,
    ] {
        assert!(brain.memories.has(memory), "{memory:?}");
    }
    assert_eq!(
        super::data(mob)
            .unwrap()
            .anger
            .anger_of(crate::entity::EntityRef::Stored(dummy)),
        35
    );
}

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

/// The warden's `N` line (`MobDataGolden.attrs`'s second line). The warden's navigation is an
/// anonymous `GroundPathNavigation` subclass, whose simple class name is empty.
fn n_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::path::types::{EvalKind, PathType};
    use crate::entity::mob::tests::hex_f32;

    let id = type_of(path);
    let profile = crate::entity::ai::path::types::profile(id).unwrap();
    let nav = "";
    let eval = match profile.eval {
        EvalKind::Walk => "WalkNodeEvaluator",
        EvalKind::Swim => "SwimNodeEvaluator",
        EvalKind::Fly => "FlyNodeEvaluator",
        EvalKind::Amphibious => "AmphibiousNodeEvaluator",
    };
    let mut malus = String::new();
    for t in PathType::ALL {
        let value = profile.malus.get(t);
        if value != t.default_malus() {
            let _ = write!(malus, " {}={}", t.java_name(), hex_f32(value));
        }
    }
    format!(
        "N {path} nav={nav} eval={eval} doors={}/{} float={} malus:{malus}",
        profile.can_open_doors, profile.can_pass_doors, profile.can_float
    )
}

/// The warden's `A`, `N` and `S` lines hash to `mobdata_c2`.
#[test]
fn m11c2_wd_mobdata_lines_match_the_oracle() {
    use crate::entity::ai::oracle_c2;
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    use crate::hooks::SpawnReason;

    let expected = oracle_c2::entries(oracle_c2::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"warden") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => n_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    "S",
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and S lines of the warden");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn placement_name(placement: super::super::super::placement::Placement) -> &'static str {
    use super::super::super::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

/// The oracle level of a `c2s_` fixture (as IP's): the fixture built, its biome everywhere,
/// sea level −63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> crate::world::memory::MemoryWorld {
    use plank_types::BlockPos;

    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

/// The warden's `R` lines in every `c2s_` fixture hash to `spawn_c2`.
#[test]
fn m11c2_wd_spawn_gates_match_the_oracle() {
    use crate::entity::ai::oracle_c2;
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement;
    use crate::hooks::SpawnReason;
    use crate::loot::random::{LegacyRandom, RandomSource};
    use crate::util::java_random::JavaRandom;

    let digest = oracle_c2::entries(oracle_c2::SPAWN);
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(oracle_c2::SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c2s_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"].split(',').filter(|n| *n == "warden") {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id = type_of(name);
                    let entity = crate::entity::mob::spawn::create(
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
                    let placement = placement::placement_for(type_id);
                    let position = placement::check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule = placement::check_type_rule(
                        &world,
                        type_id,
                        SpawnReason::Natural,
                        pos,
                        &mut l,
                    );
                    let mob_rule =
                        placement::check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = placement::check_obstruction(&world, &entity);
                    let height = match placement::heightmap_for(type_id, placement) {
                        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
                        _ => "MOTION_BLOCKING_NO_LEAVES",
                    };
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={height} \
                         ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                    checked += 1;
                    if digest.get(&key) != Some(&fixture::sha16(&line)) {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 16, "two placements and two seeds in four fixtures");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The ticks of the warden's brain trace (`c2t_flat` case 1) that match the oracle: every
/// tick before it digs out (the oracle keeps printing the removed mob's frozen state).
const TRACE_MATCHED: usize = 103;

/// The warden's trace against `trace_c2`: sensor delays from `sseed` (18 and 5), one posted
/// `entity_action` vibration heard at tick 8, and the digging out at tick ~104.
#[test]
fn m11c2_wd_trace_matches_the_oracle() {
    use crate::entity::ai::oracle_c2;
    use crate::entity::ai::path::fixture;
    use crate::util::java_random::JavaRandom;

    let script = oracle_c2::script_of("c2t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c2t_flat", 1);
    assert_eq!(lines.len(), 121);
    let expected = oracle_c2::entries(oracle_c2::TRACE);
    let first = lines
        .iter()
        .enumerate()
        .find(|(tick, line)| fixture::sha16(line) != expected[&format!("c2t_flat:1:{tick}")]);
    if let Some((tick, line)) = first {
        assert!(
            tick > TRACE_MATCHED,
            "first divergence at tick {tick}:\n{line}"
        );
    }
    let mut brain = crate::entity::ai::brain::Brain::new(
        &super::super::warden_ai::brain_spec(),
        &mut JavaRandom::new(0),
    );
    brain.delay_sensors(&mut JavaRandom::new(202));
    let delays: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(delays, [18, 5]);
}

// =============================================================================================
// Behaviors
// =============================================================================================

fn memories(
    ids: &[crate::entity::ai::brain::memory::MemoryId],
) -> crate::entity::ai::brain::memory::Memories {
    let mut memories = crate::entity::ai::brain::memory::Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

/// The sonic boom hits its target for 10 and pushes it, once the sound delay is over.
#[test]
fn m11c2_wd_sonic_boom_hits() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 0.5));
    let target = EntityRef::Stored(zombie);
    let mut mems = memories(&[
        MemoryId::AttackTarget,
        MemoryId::AttackCoolingDown,
        MemoryId::SonicBoomCooldown,
        MemoryId::SonicBoomSoundCooldown,
        MemoryId::SonicBoomSoundDelay,
    ]);
    mems.set(MemoryId::AttackTarget, MemoryValue::Entity(target));
    let mut boom = super::super::warden_ai::SonicBoom;
    h.run(|cx| {
        assert!(boom.check_extra_start_conditions(cx, &mut mems));
        boom.start(cx, &mut mems, 0);
        assert!(mems.has(MemoryId::SonicBoomSoundDelay));
        // The sound delay runs out (the brain forgets it after 34 ticks).
        mems.erase(MemoryId::SonicBoomSoundDelay);
        boom.tick(cx, &mut mems, 34);
        boom.stop(cx, &mut mems, 60);
    });
    assert!(mems.has(MemoryId::SonicBoomCooldown));
    let zombie = h
        .world
        .context_ref()
        .entities
        .get(zombie)
        .and_then(|e| match &e.kind {
            EntityKind::Mob(mob) => Some(mob),
            _ => None,
        })
        .unwrap();
    assert_eq!(zombie.living.health, 10.0);
}

/// Digging sets the digging pose, then asks for removal when it stops; emerging sets and
/// clears the emerging pose.
#[test]
fn m11c2_wd_dig_and_emerge() {
    use crate::entity::ai::brain::memory::MemoryId;

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let stone = crate::entity::nbt::parse_state("minecraft:stone").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 63, 0), stone);
    let mut mems = memories(&[MemoryId::AttackTarget, MemoryId::WalkTarget]);
    let mut digging = super::super::warden_ai::Digging;
    h.run(|cx| {
        cx.mob.base_mut().on_ground = true;
        assert!(digging.check_extra_start_conditions(cx, &mut mems));
        digging.start(cx, &mut mems, 0);
        assert_eq!(cx.mob.mob().warden_pose(), WardenPose::Digging);
        digging.stop(cx, &mut mems, 100);
        assert!(super::data(cx.mob.mob()).unwrap().wants_remove);
    });
    let mut mems = memories(&[MemoryId::LookTarget]);
    mems.set(
        MemoryId::LookTarget,
        crate::entity::ai::brain::memory::MemoryValue::Look(
            crate::entity::ai::brain::memory::PositionTracker::Block(plank_types::BlockPos::new(
                1, 64, 1,
            )),
        ),
    );
    let mut emerging = super::super::warden_ai::Emerging;
    h.run(|cx| {
        emerging.start(cx, &mut mems, 0);
        assert_eq!(cx.mob.mob().warden_pose(), WardenPose::Emerging);
        emerging.stop(cx, &mut mems, 134);
        assert_eq!(cx.mob.mob().warden_pose(), WardenPose::Standing);
    });
}

/// The darkness filter: none or a shorter one is refreshed, a longer one is left.
#[test]
fn m11c2_wd_darkness_filter() {
    assert!(super::darkness_applies(0, 100));
    assert!(super::darkness_applies(0, 199));
    assert!(!super::darkness_applies(0, 200));
    assert!(!super::darkness_applies(
        0,
        crate::living::effects::INFINITE_DURATION
    ));
    // A stronger, longer effect is left alone; a soon-ending one is refreshed.
    assert!(super::darkness_applies(1, 100));
    assert!(!super::darkness_applies(1, 250));
}

/// The anger table survives a save and load.
#[test]
fn m11c2_wd_anger_nbt_round_trip() {
    use crate::entity::EntityRef;

    let mut data = super::WardenData::default();
    data.anger.increase_anger(EntityRef::Stored(3), 33, 80);
    data.anger.increase_anger(EntityRef::Player(4), 44, 45);
    let mut nbt = plank_nbt::Compound::new();
    data.save(&mut nbt);
    let mut loaded = super::WardenData::default();
    loaded.load(&nbt);
    // A loaded anger table keeps its suspects as UUIDs until they return to the level.
    assert_eq!(loaded.anger.anger_by_uuid, [(33, 80), (44, 45)]);
    assert!(loaded.anger.suspects.is_empty());
    let mut again = plank_nbt::Compound::new();
    loaded.save(&mut again);
    assert_eq!(again, nbt);
}

/// A shrieker's summon: refused below warning level 4, an emerging warden at 4.
#[test]
fn m11c2_wd_summoner() {
    use crate::world::game_event::ShriekWarden;
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    let stone = crate::entity::nbt::parse_state("minecraft:stone").unwrap();
    for x in -4..5 {
        for z in -4..5 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    let summoner = super::WardenSummoner;
    assert!(!summoner.try_summon(&mut world, plank_types::BlockPos::new(0, 64, 0), 3));
    assert!(summoner.try_summon(&mut world, plank_types::BlockPos::new(0, 64, 0), 4));
    let warden = world
        .context_ref()
        .entities
        .iter()
        .find(|e| matches!(&e.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Warden(_))))
        .unwrap();
    let EntityKind::Mob(mob) = &warden.kind else {
        unreachable!()
    };
    assert_eq!(mob.warden_pose(), WardenPose::Emerging);
    assert!(
        !mob.mob.persistence_required,
        "a summoned warden is not persistent"
    );
}

/// `SpawnUtil.trySpawnMob(WARDEN, TRIGGERED, pos, 20, 5, 6, ON_TOP_OF_COLLIDER, false)`:
/// the column scan starts 6 above the shrieker and takes the first full-collider top
/// (here a floor 6 below puts the warden at y 59, not mid-air), liquid in the box
/// refuses every spot, and the summoned warden is not persistent.
#[test]
fn m11c2_wd_summoner_searches_the_official_area() {
    use crate::world::game_event::ShriekWarden;
    use crate::world::memory::MemoryWorld;

    let stone = crate::entity::nbt::parse_state("minecraft:stone").unwrap();
    let mut world = MemoryWorld::new();
    for x in -6..=6 {
        for z in -6..=6 {
            world.put(plank_types::BlockPos::new(x, 58, z), stone);
        }
    }
    let summoner = super::WardenSummoner;
    assert!(summoner.try_summon(&mut world, plank_types::BlockPos::new(0, 64, 0), 4));
    let warden = world
        .context_ref()
        .entities
        .iter()
        .find(|e| matches!(&e.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Warden(_))))
        .unwrap();
    assert_eq!(warden.base.pos.y, 59.0, "standing on the floor six below");
    let EntityKind::Mob(mob) = &warden.kind else {
        unreachable!()
    };
    assert!(
        !mob.mob.persistence_required,
        "a summoned warden is not persistent"
    );

    // A floor under water: every candidate box holds liquid, so nothing summons.
    let water = crate::entity::nbt::parse_state("minecraft:water").unwrap();
    let mut world = MemoryWorld::new();
    for x in -6..=6 {
        for z in -6..=6 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
            world.put(plank_types::BlockPos::new(x, 64, z), water);
            world.put(plank_types::BlockPos::new(x, 65, z), water);
        }
    }
    assert!(!summoner.try_summon(&mut world, plank_types::BlockPos::new(0, 64, 0), 4));
    assert!(
        world.context_ref().entities.iter().all(|e| !matches!(
            &e.kind,
            EntityKind::Mob(mob) if matches!(mob.species, Species::Warden(_))
        )),
        "no warden under water"
    );
}

/// The target filter: living mobs and players yes, armor stands and wardens no; a digging
/// warden is invulnerable except to bypassing sources.
#[test]
fn m11c2_wd_target_filter_and_digging_invulnerability() {
    use crate::entity::EntityRef;
    use crate::living::damage::DamageSource;

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let stand = h
        .world
        .add_mob("minecraft:armor_stand", Vec3::new(3.5, 64.0, 0.5));
    let other = h
        .world
        .add_mob("minecraft:warden", Vec3::new(4.5, 64.0, 0.5));
    h.world.add_player(crate::world::PlayerFacts::standing(
        900,
        Vec3::new(5.5, 64.0, 0.5),
    ));
    h.mob(|cx| {
        assert!(super::can_target(cx, EntityRef::Stored(zombie)));
        assert!(!super::can_target(cx, EntityRef::Stored(stand)));
        assert!(!super::can_target(cx, EntityRef::Stored(other)));
        assert!(super::can_target(cx, EntityRef::Player(900)));
        let source = DamageSource::of("minecraft:mob_attack");
        assert!(!cx.mob().is_digging_or_emerging());
        assert!(super::before_hurt(cx.world, cx.id, &source, 1.0).is_none());
        if let Some(data) = super::data_mut(cx.mob_mut()) {
            data.pose = WardenPose::Digging;
        }
        assert!(super::before_hurt(cx.world, cx.id, &source, 1.0).is_some());
        let bypass = DamageSource::of("minecraft:generic_kill");
        assert!(super::before_hurt(cx.world, cx.id, &bypass, 1.0).is_none());
    });
}

/// The anger sort: an angry suspect before a calm one, a player before a mob at equal anger
/// level, a higher anger first; the highest anger is the top one.
#[test]
fn m11c2_wd_anger_sort_order() {
    use crate::entity::EntityRef;
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    let warden = world.add_mob("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let calm = world.add_mob("minecraft:villager", Vec3::new(3.5, 64.0, 0.5));
    world.add_player(crate::world::PlayerFacts::standing(
        900,
        Vec3::new(1.5, 64.0, 0.5),
    ));
    let mut anger = AngerManagement::new(Vec::new());
    anger.increase_anger(EntityRef::Stored(zombie), 1, 100);
    anger.increase_anger(EntityRef::Player(900), 2, 90);
    anger.increase_anger(EntityRef::Stored(calm), 3, 10);
    anger.tick(&mut world, warden);
    // The player first (angry too, and a player), then the zombie, then the calm villager.
    assert_eq!(
        anger.suspects,
        [
            EntityRef::Player(900),
            EntityRef::Stored(zombie),
            EntityRef::Stored(calm)
        ]
    );
    assert_eq!(anger.highest_anger, 99);
    assert_eq!(anger.anger_of(EntityRef::Stored(zombie)), 99);
    assert_eq!(anger.anger_of(EntityRef::Player(900)), 89);
}

// =============================================================================================
// FW2 wiring and the fixed differences
// =============================================================================================

/// A shrieker at warning 4 summons a warden through the installed summoner and queues the
/// darkness pulse; a level below 4 does not.
#[test]
fn m11c2_wd_shrieker_wiring() {
    use crate::blocks::sculk::shrieker;
    use crate::world::memory::MemoryWorld;
    use plank_types::BlockPos;

    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 0, 0);
    // A floor under the shrieker (the official spawn search needs a collider top).
    let stone = crate::entity::nbt::parse_state("minecraft:stone").unwrap();
    for x in -6..=6 {
        for z in -6..=6 {
            world.put(BlockPos::new(x, -1, z), stone);
        }
    }
    let state = crate::blocks::families::state::with_bool(
        crate::blocks::families::state::default_of(shrieker::BLOCK).unwrap(),
        "can_summon",
        true,
    );
    world.put(pos, state);
    world.put_block_entity(
        pos,
        plank_world::BlockEntity::new_at(
            plank_items::registry::id_of("minecraft:block_entity_type", "minecraft:sculk_shrieker")
                .unwrap(),
            pos.x,
            pos.y,
            pos.z,
        )
        .unwrap(),
    );
    // The WorldContext default is the warden summoner.
    assert!(!shrieker::try_summon_warden(&mut world, pos, 3));
    assert!(!world.context_ref().entities.iter().any(|e| {
        matches!(&e.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Warden(_)))
    }));
    // Warning 4: the warden emerges and the darkness pulse waits for the entity phase.
    assert!(shrieker::try_summon_warden(&mut world, pos, 4));
    assert!(world.context_ref().entities.iter().any(|e| {
        matches!(&e.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Warden(_)))
    }));
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(shrieker::WARNING_LEVEL, 4);
    }
    shrieker::try_respond(&mut world, pos);
    assert_eq!(world.context_ref().darkness_pulses.len(), 1);
    let pulse = world.context_ref().darkness_pulses[0];
    assert_eq!(pulse.radius, shrieker::DARKNESS_RADIUS);
}

/// The queued darkness pulse reaches the players when the application drains it.
#[test]
fn m11c2_wd_darkness_pulse_applies() {
    use crate::entity::players::PlayerPort;
    use crate::world::DarknessPulse;
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(
        5,
        Vec3::new(0.5, 64.0, 0.5),
    ));
    world.context().darkness_pulses.push(DarknessPulse {
        position: Vec3::new(0.5, 64.0, 0.5),
        radius: 20,
        source: None,
    });
    let mut players = world.memory_players().clone();
    super::drain_darkness_pulses(&mut world, &mut players);
    let living = players.living(5).unwrap();
    let darkness = u32::from(plank_data::effects::mob_effect_id("minecraft:darkness").unwrap());
    assert!(
        living
            .effect_levels
            .iter()
            .any(|&(effect, amplifier, duration)| {
                effect == darkness && amplifier == 0 && duration == super::DARKNESS_DURATION
            })
    );
    assert!(world.context_ref().darkness_pulses.is_empty());
}

/// A digging or emerging warden is ignored by explosions; a standing one is not.
#[test]
fn m11c2_wd_explosion_ignore() {
    use crate::entity::EntityRef;

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    h.mob(|cx| {
        let me = EntityRef::Stored(cx.id);
        assert!(!super::ignores_explosion(cx.world.as_dyn(), me));
        if let Some(data) = super::data_mut(cx.mob_mut()) {
            data.pose = WardenPose::Emerging;
        }
        assert!(super::ignores_explosion(cx.world.as_dyn(), me));
    });
}

/// The warden's hit disables a shield for 5 seconds; another mob's keeps the weapon's time.
#[test]
fn m11c2_wd_shield_disable() {
    use crate::entity::EntityRef;
    use crate::living::damage::DamageSource;
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    let warden = world.add_mob("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let weapon = plank_items::ItemStack::default();
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(EntityRef::Stored(warden));
    assert_eq!(
        crate::combat::shield::disable_seconds(&world, &source, &weapon),
        super::SHIELD_DISABLE_SECONDS
    );
    source.direct = Some(EntityRef::Stored(zombie));
    assert_eq!(
        crate::combat::shield::disable_seconds(&world, &source, &weapon),
        0.0
    );
}

/// The warden's sound volume is 4.
#[test]
fn m11c2_wd_sound_volume() {
    assert_eq!(
        crate::entity::mob::living::sound_volume(type_of("warden")),
        super::SOUND_VOLUME
    );
}

/// 26.3 has no warden-specific effect immunity: only the entity-tag rules apply (the
/// warden is in none of them).
#[test]
fn m11c2_wd_no_extra_effect_immunity() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for effect in ["minecraft:poison", "minecraft:darkness", "minecraft:wither"] {
        let effect = u32::from(plank_data::effects::mob_effect_id(effect).unwrap());
        assert!(
            crate::living::effects::can_be_affected("minecraft:warden", effect),
            "{effect}"
        );
    }
}

/// `Warden.setPose` writes the synched `DATA_POSE`: every change reaches the clients, the
/// return to standing included.
#[test]
fn a_wardens_pose_changes_are_synched() {
    use crate::entity::data::DataValue;

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    let type_id = h.world.context_ref().entities.get(id).unwrap().base.type_id;
    let slot = crate::entity::data::index(type_id, "DATA_POSE").unwrap();
    let mut change = |pose: WardenPose| {
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut h.world,
            players: &mut players,
            id,
        };
        super::set_pose(&mut cx, pose);
        let entity = h.world.context().entities.get_mut(id).unwrap();
        entity.base.data.pack_dirty_typed(type_id)
    };
    for (pose, value) in [
        (WardenPose::Emerging, 13),
        (WardenPose::Standing, 0),
        (WardenPose::Roaring, 11),
        (WardenPose::Sniffing, 12),
        (WardenPose::Digging, 14),
    ] {
        let sent = change(pose);
        assert!(
            sent.contains(&(slot, DataValue::Int(value))),
            "{pose:?}: {sent:?}"
        );
    }
}

/// `WardenAi.updateActivity`: roar, investigate and sniff each run only while the memory that
/// they erase at their end is there (`ActivityData.create`), so a warden without any is idle.
#[test]
fn a_warden_is_idle_until_something_happens() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let brain = brain_of(&mut h);
    brain
        .memories
        .set(MemoryId::DigCooldown, MemoryValue::Bool(true));
    super::super::warden_ai::update_activity(brain);
    assert_eq!(brain.active_non_core(), Some(Activity::Idle));
    for (memory, value, activity) in [
        (
            MemoryId::IsSniffing,
            MemoryValue::Bool(true),
            Activity::Sniff,
        ),
        (
            MemoryId::DisturbanceLocation,
            MemoryValue::Pos(plank_types::BlockPos::new(4, 64, 0)),
            Activity::Investigate,
        ),
        (
            MemoryId::RoarTarget,
            MemoryValue::Entity(EntityRef::Stored(7)),
            Activity::Roar,
        ),
    ] {
        brain.memories.set(memory, value);
        super::super::warden_ai::update_activity(brain);
        assert_eq!(brain.active_non_core(), Some(activity));
        brain.memories.erase(memory);
        super::super::warden_ai::update_activity(brain);
        assert_eq!(brain.active_non_core(), Some(Activity::Idle), "{memory:?}");
    }
}

/// The boom draws a particle a block, from the chest through the target and 6 blocks on.
#[test]
fn the_sonic_boom_is_drawn_with_particles() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
    use crate::world::events::{Particle, WorldEvent};

    let mut h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 0.5));
    let mut mems = memories(&[
        MemoryId::AttackTarget,
        MemoryId::AttackCoolingDown,
        MemoryId::SonicBoomCooldown,
        MemoryId::SonicBoomSoundCooldown,
        MemoryId::SonicBoomSoundDelay,
    ]);
    mems.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(zombie)),
    );
    let mut boom = super::super::warden_ai::SonicBoom;
    h.run(|cx| boom.tick(cx, &mut mems, 34));
    let id = plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of("minecraft:sonic_boom"))
        .unwrap();
    let drawn: Vec<[f64; 3]> = h
        .world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::Particles {
                particle: Particle::Simple(sent),
                pos,
                count: 1,
                ..
            } if *sent == id => Some(*pos),
            _ => None,
        })
        .collect();
    // 8.0 blocks from the chest to the eyes: blocks 1 to 14 of the line.
    assert_eq!(drawn.len(), 14, "{drawn:?}");
    assert!((drawn[0][0] - 1.5).abs() < 0.01, "{drawn:?}");
    assert!((drawn[13][0] - 14.5).abs() < 0.01, "{drawn:?}");
}

#[test]
fn a_warden_has_its_own_hurt_and_death_sounds() {
    use crate::entity::mob::living::species_sound;
    use crate::entity::mob::spawn::SoundKind;

    let h = Harness::new("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    for (kind, name) in [
        (SoundKind::Hurt, "minecraft:entity.warden.hurt"),
        (SoundKind::Death, "minecraft:entity.warden.death"),
    ] {
        assert_eq!(
            species_sound(mob, entity.base.type_id, kind),
            crate::entity::mob::sounds::sound_id(name),
            "{name}"
        );
    }
}
