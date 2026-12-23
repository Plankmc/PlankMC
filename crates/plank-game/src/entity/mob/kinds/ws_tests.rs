//! WS's suite (M11c2): the wither, its skull and the summon pattern, against the M11c2
//! oracle digests (`mobdata_c2`, `spawn_c2`, `trace_c2`) and unit cases.

use std::fmt::Write as _;

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::oracle_c2;
use crate::entity::ai::path::fixture;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::species::Species;
use crate::entity::players::NoPlayers;
use crate::entity::projectile::wither_skull::{self, WitherSkullState};
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn sha16(line: &str) -> String {
    Sha256::digest(line.as_bytes())[..8]
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn mob(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn base(world: &MemoryWorld, id: i32) -> &crate::entity::EntityBase {
    &world
        .context_ref()
        .entities
        .get(id)
        .expect("the entity")
        .base
}

fn base_mut(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::EntityBase {
    &mut world
        .context()
        .entities
        .get_mut(id)
        .expect("the entity")
        .base
}

fn with_cx<R>(
    world: &mut MemoryWorld,
    id: i32,
    f: impl FnOnce(&mut crate::entity::mob::MobCtx<'_>) -> R,
) -> R {
    let mut players = NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world,
        players: &mut players,
        id,
    };
    f(&mut cx)
}

// =============================================================================================
// The oracle digests
// =============================================================================================

/// The `N` line of `path` (`MobDataGolden.main`'s navigation line).
fn n_line(path: &str) -> String {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::navigation::{NavKind, base_follow_range};
    use crate::entity::ai::path::evaluator::{Evaluator, NodeEvaluator};
    let type_id = ty(path);
    let mut ai = MobAi::default();
    ai.navigation = crate::entity::ai::navigation::PathNavigation::for_type(
        type_id,
        base_follow_range(type_id),
    );
    register_goals(&mut ai, type_id);
    let nav = &ai.navigation;
    let nav_name = match nav.kind {
        NavKind::Ground { .. } => "GroundPathNavigation",
        NavKind::WallClimber { .. } => "WallClimberNavigation",
        NavKind::Fly => "FlyingPathNavigation",
        NavKind::Water => "WaterPathNavigation",
        NavKind::Amphibious => "AmphibiousPathNavigation",
    };
    let eval_name = match nav.evaluator() {
        Evaluator::Walk(_) => "WalkNodeEvaluator",
        Evaluator::Swim(_) => "SwimNodeEvaluator",
        Evaluator::Fly(_) => "FlyNodeEvaluator",
        Evaluator::Amphibious(_) => "AmphibiousNodeEvaluator",
    };
    let flags = nav.evaluator().flags();
    let defaults = crate::entity::ai::path::types::Malus::defaults();
    let mut malus = String::new();
    for t in crate::entity::ai::path::types::PathType::ALL {
        let value = nav.maluses().get(t);
        if value.to_bits() != defaults.get(t).to_bits() {
            let _ = write!(malus, "  {}={:x}", t.java_name(), value.to_bits());
        }
    }
    format!(
        "N {path} nav={nav_name} eval={eval_name} doors={}/{} float={} malus:{malus}",
        flags.can_open_doors,
        flags.can_pass_doors,
        nav.can_float()
    )
}

/// The `S` line of `path` at `difficulty` and `seed` as `MobDataGolden.spawn` makes it.
fn oracle_s_line(tag: &str, path: &str, difficulty: (&str, i32), seed: i64) -> String {
    use crate::entity::mob::spawn::{self, SpawnGroupData};
    use crate::entity::mob::tests::{
        canon_compound, hex_f32, oracle_mob, oracle_world, vanilla_save,
    };
    use crate::world::difficulty::DifficultyInstance;
    let mut world = oracle_world(difficulty.1);
    world.context().rules.spawn_monsters = false;
    let mut entity = oracle_mob(&mut world, path);
    world.context().random = LegacyRandom::new(seed);
    world.context().entity_random = JavaRandom::new(seed + 1000);
    let local = DifficultyInstance::at(&world, BlockPos::new(64, 64, 64));
    spawn::finalize_with(
        &mut world,
        &mut entity,
        crate::hooks::SpawnReason::Natural,
        &mut SpawnGroupData::default(),
        local,
    );
    let lr = world.context().random.next_long();
    let mr = world.context().entity_random.next_long();
    format!(
        "{tag} {path} {} {seed} eff={} lr={lr:x} mr={mr:x} nbt={}",
        difficulty.0,
        hex_f32(local.effective_difficulty()),
        canon_compound(&vanilla_save(&entity))
    )
}

/// The `A`, `N` and `S` lines of the wither against the committed digest.
#[test]
fn mobdata_c2_matches_the_oracle_for_the_wither() {
    let digest = oracle_c2::entries(oracle_c2::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, expected) in &digest {
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"wither") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
            ["N", path] => n_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                oracle_s_line(tag, path, (difficulty, level), seed.parse().unwrap())
            }
            _ => continue,
        };
        checked += 1;
        if &crate::entity::mob::tests::digest(&line) != expected {
            failures.push(format!("{key}: {line}"));
        }
    }
    assert_eq!(checked, 20, "one A, one N and eighteen S lines");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn placement_name(placement: crate::entity::mob::placement::Placement) -> &'static str {
    use crate::entity::mob::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

/// The oracle level of a `c2s_` fixture (as NF's `spawn_world`).
fn spawn_world(f: &fixture::Fixture) -> MemoryWorld {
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

/// The `R` line of `name` at fixture cell `cell` with `seed`.
fn r_line(
    world: &mut MemoryWorld,
    (fx, idx): (&str, usize),
    name: &str,
    seed: i64,
    cell: (i32, i32, i32),
) -> String {
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::entity::mob::spawn;
    use crate::hooks::SpawnReason;
    let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
    let type_id = ty(name);
    let entity = spawn::create(
        world,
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
    let position = check_position(world, type_id, placement, pos);
    let mut l = std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
    let type_rule = check_type_rule(world, type_id, SpawnReason::Natural, pos, &mut l);
    let mob_rule = check_mob_rule(world, &entity, SpawnReason::Natural, &mut l);
    world.context().random = l;
    let obstruction = check_obstruction(world, &entity);
    format!(
        "R {fx} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
        cell.0,
        cell.1,
        cell.2,
        placement_name(placement),
        heightmap_name(heightmap_for(type_id, placement)),
        world.context().random.next_long(),
        world.context().entity_random.next_long()
    )
}

/// The wither's `R` lines against the committed digest.
#[test]
fn spawn_c2_placement_lines_match_the_oracle_for_the_wither() {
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
            for name in options["types"].split(',').filter(|n| *n == "wither") {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let line = r_line(&mut world, (&f.name, idx), name, seed, cell);
                    let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                    checked += 1;
                    if digest.get(&key) != Some(&sha16(&line)) {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 16, "four fixtures times two cells times two seeds");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The ticks of the wither's trace that match the oracle before the first difference.
const WITHER_TRACE_MATCHED: usize = 241;

/// The first tick of the wither's trace case whose line differs from the oracle's.
#[test]
fn m11c2_ws_wither_trace_matches_the_oracle() {
    let script = oracle_c2::script_of("c2t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c2t_flat", 2);
    assert_eq!(lines.len(), 241);
    let expected = oracle_c2::entries(oracle_c2::TRACE);
    let matched = lines
        .iter()
        .enumerate()
        .take_while(|(tick, line)| sha16(line) == expected[&format!("c2t_flat:2:{tick}")])
        .count();
    let first = lines.get(matched).map(|line| (matched, line.as_str()));
    assert!(
        matched >= WITHER_TRACE_MATCHED,
        "matched {matched} of 241 ticks; first divergence at {first:?}"
    );
}

// =============================================================================================
// The record
// =============================================================================================

#[test]
fn wither_invulnerable_ticks_round_trip() {
    let mut data = WitherData::default();
    assert_eq!(data.invulnerable_ticks, 0);
    data.load(&Compound::new().with("Invul", 220_i32));
    assert_eq!(data.invulnerable_ticks, 220);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("Invul"), Some(220));
    assert_eq!(KEYS, ["Invul"]);
    assert!(Species::for_type(ty("wither")).has_runtime_codec());
}

#[test]
fn wither_has_its_oracle_attributes_and_dimensions() {
    let h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let record = mob(&h.world, h.id);
    assert!(matches!(record.species, Species::Wither(_)));
    assert!((record.living.max_health() - 300.0).abs() < 1e-6);
    assert!((record.living.attributes.value("minecraft:armor") - 4.0).abs() < 1e-9);
    assert!(
        (record.living.attributes.value("minecraft:flying_speed") - 0.6).abs() < 1e-7,
        "the widened 0.6f"
    );
    assert!((record.living.attributes.value("minecraft:follow_range") - 40.0).abs() < 1e-9);
    let base = base(&h.world, h.id);
    assert!((base.width - 0.9).abs() < f32::EPSILON);
    assert!((base.height - 3.5).abs() < f32::EPSILON);
    assert!(record.species.is_monster());
}

#[test]
fn wither_make_invulnerable_sets_a_third_health_and_the_charge() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    make_invulnerable(&mut h.world, h.id);
    assert_eq!(
        data(mob(&h.world, h.id)).unwrap().invulnerable_ticks,
        INVULNERABLE_TICKS
    );
    assert!((mob(&h.world, h.id).living.health - 100.0).abs() < 1e-6);
    assert_eq!(data(mob(&h.world, h.id)).unwrap().boss.progress(), 0.0);
    let slot = crate::entity::data::index(ty("wither"), "DATA_ID_INV").unwrap();
    assert_eq!(
        base(&h.world, h.id).data.get(slot),
        Some(&crate::entity::data::DataValue::Int(INVULNERABLE_TICKS))
    );
}

#[test]
fn wither_charge_heals_every_ten_ticks_and_explodes_at_the_end() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.world.put(BlockPos::new(0, 63, 0), state("stone"));
    make_invulnerable(&mut h.world, h.id);
    base_mut(&mut h.world, h.id).tick_count = 10;
    h.run(|cx| custom_server_ai_step(cx, None));
    assert!((mob(&h.world, h.id).living.health - 110.0).abs() < 1e-6);
    assert_eq!(
        data(mob(&h.world, h.id)).unwrap().invulnerable_ticks,
        INVULNERABLE_TICKS - 1
    );
    // The last tick explodes and ends the charge.
    data_mut(mob_mut(&mut h.world, h.id))
        .unwrap()
        .invulnerable_ticks = 1;
    base_mut(&mut h.world, h.id).tick_count = 220;
    h.run(|cx| custom_server_ai_step(cx, None));
    assert_eq!(data(mob(&h.world, h.id)).unwrap().invulnerable_ticks, 0);
    let exploded = h
        .world
        .context()
        .events
        .entities
        .events()
        .iter()
        .any(|event| matches!(event, crate::entity::events::EntityEvent::Explode(_)));
    assert!(exploded, "the charge-up's explosion");
}

// =============================================================================================
// Hurt gates
// =============================================================================================

fn hurt(h: &mut Harness, source: &DamageSource, amount: f32) -> bool {
    crate::entity::mob::living::hurt_stored(&mut h.world, h.id, source, amount).hurt
}

#[test]
fn wither_refuses_hurts_while_charging_without_the_bypass() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    make_invulnerable(&mut h.world, h.id);
    let before = mob(&h.world, h.id).living.health;
    assert!(!hurt(&mut h, &DamageSource::of("minecraft:magic"), 10.0));
    assert!((mob(&h.world, h.id).living.health - before).abs() < 1e-6);
    assert!(hurt(&mut h, &DamageSource::generic_kill(), 10.0));
    assert!(mob(&h.world, h.id).living.health < before);
}

#[test]
fn wither_refuses_wither_immune_damage() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let tag = plank_data::tags::registry_tag("minecraft:damage_type", "minecraft:wither_immune_to")
        .expect("the tag");
    let name = plank_data::registry::registry_data("minecraft:damage_type")
        .unwrap_or_default()
        .iter()
        .map(|(name, _)| *name)
        .find(|name| {
            plank_items::registry::id_of("minecraft:damage_type", name)
                .is_some_and(|id| tag.contains(id))
        })
        .expect("a tagged damage type");
    let source = DamageSource::of(name);
    assert!(source.is_tagged("minecraft:wither_immune_to"));
    assert!(!hurt(&mut h, &source, 10.0));
}

#[test]
fn wither_refuses_arrows_at_half_health_and_takes_them_above() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let arrow = crate::interaction::shoot::fresh_projectile(
        &mut h.world,
        "minecraft:arrow",
        Vec3::new(4.5, 64.0, 0.5),
        0,
    )
    .unwrap();
    let arrow = crate::entity::add_fresh_entity(&mut h.world, arrow);
    let source = DamageSource {
        kind: "minecraft:arrow".to_owned(),
        direct: Some(crate::entity::EntityRef::Stored(arrow)),
        causing: None,
        position: None,
    };
    assert!(
        hurt(&mut h, &source, 4.0),
        "above half health an arrow hurts"
    );
    assert!(!is_powered(mob(&h.world, h.id)));
    mob_mut(&mut h.world, h.id).living.health = 150.0;
    assert!(is_powered(mob(&h.world, h.id)));
    assert!(!hurt(&mut h, &source, 4.0), "powered: no arrow");
    assert!(hurt(&mut h, &DamageSource::of("minecraft:magic"), 10.0));
}

#[test]
fn wither_refuses_a_wither_or_wither_friend_cause() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let other = h
        .world
        .add_mob("minecraft:wither", Vec3::new(8.5, 64.0, 0.5));
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(-8.5, 64.0, 0.5));
    let from = |id: i32| DamageSource {
        kind: "minecraft:mob_attack".to_owned(),
        direct: Some(crate::entity::EntityRef::Stored(id)),
        causing: Some(crate::entity::EntityRef::Stored(id)),
        position: None,
    };
    assert!(
        !hurt(&mut h, &from(other), 4.0),
        "a wither never hurts a wither"
    );
    assert!(hurt(&mut h, &from(cow), 4.0));
}

#[test]
fn wither_hurt_arms_the_block_breaking_and_the_idle_heads() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    hurt(&mut h, &DamageSource::of("minecraft:magic"), 4.0);
    let first = data(mob(&h.world, h.id)).unwrap();
    assert_eq!(first.destroy_blocks_tick, DESTROY_BLOCKS_DELAY);
    assert_eq!(first.idle_head_updates, [3, 3]);
    // Another hurt does not restart the timer but raises the idle heads again.
    hurt(&mut h, &DamageSource::of("minecraft:magic"), 4.0);
    let second = data(mob(&h.world, h.id)).unwrap();
    assert_eq!(second.destroy_blocks_tick, DESTROY_BLOCKS_DELAY);
    assert_eq!(second.idle_head_updates, [6, 6]);
}

#[test]
fn wither_breaks_blocks_twenty_ticks_after_a_hurt() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    for x in -2..3 {
        for y in 63..68 {
            for z in -2..3 {
                h.world.put(BlockPos::new(x, y, z), state("stone"));
            }
        }
    }
    let bedrock = state("bedrock");
    h.world.put(BlockPos::new(0, 64, 0), bedrock);
    hurt(&mut h, &DamageSource::of("minecraft:magic"), 4.0);
    base_mut(&mut h.world, h.id).tick_count = 0;
    for _ in 0..DESTROY_BLOCKS_DELAY {
        h.run(|cx| custom_server_ai_step(cx, None));
    }
    assert!(plank_data::blocks::is_air(
        h.world.state(BlockPos::new(1, 64, 1))
    ));
    assert_eq!(
        h.world.state(BlockPos::new(0, 64, 0)),
        bedrock,
        "wither immune"
    );
}

// =============================================================================================
// Heads and the boss bar
// =============================================================================================

#[test]
fn wither_head_positions_follow_the_body_yaw() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let (x, y, z) = h.mob(|cx| head_position(cx, 0));
    assert!((x - 0.5).abs() < 1e-12 && (y - 67.0).abs() < 1e-12 && (z - 0.5).abs() < 1e-12);
}

#[test]
fn wither_boss_bar_follows_health_and_the_players_in_range() {
    use crate::entity::boss_bar::BossBarOperation;
    use crate::world::PlayerFacts;
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.world
        .add_player(PlayerFacts::standing(7, Vec3::new(10.0, 64.0, 0.5)));
    h.world
        .add_player(PlayerFacts::standing(8, Vec3::new(300.0, 64.0, 0.5)));
    mob_mut(&mut h.world, h.id).living.health = 150.0;
    base_mut(&mut h.world, h.id).tick_count = 1;
    h.run(|cx| custom_server_ai_step(cx, None));
    let bar = data(mob(&h.world, h.id)).unwrap();
    assert_eq!(bar.boss.players(), [7]);
    assert!((bar.boss.progress() - 0.5).abs() < 1e-6);
    let events = h.world.context().events.entities.events().to_vec();
    let added: Vec<i32> = events
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::BossBar(update) => match &update.operation {
                BossBarOperation::Add { .. } => Some(update.player),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(added, [7]);
    // The far player never hears of it; a player leaving the range gets a remove.
    h.world
        .set_players(vec![PlayerFacts::standing(8, Vec3::new(300.0, 64.0, 0.5))]);
    h.run(|cx| custom_server_ai_step(cx, None));
    assert!(data(mob(&h.world, h.id)).unwrap().boss.players().is_empty());
    let events = h.world.context().events.entities.events().to_vec();
    assert!(events.iter().any(|event| matches!(event,
        crate::entity::events::EntityEvent::BossBar(update)
            if update.player == 7
                && matches!(update.operation, BossBarOperation::Remove))));
}

/// The bar follows entity tracking: the monster range capped by the player's view distance,
/// not a fixed sphere.
#[test]
fn wither_boss_bar_follows_the_view_distance() {
    use crate::world::PlayerFacts;
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    // 50 blocks away with a two-chunk view (32 blocks): the view distance excludes it.
    let mut near_sighted = PlayerFacts::standing(7, Vec3::new(50.0, 64.0, 0.5));
    near_sighted.view_distance = 2;
    h.world.add_player(near_sighted);
    h.run(|cx| custom_server_ai_step(cx, None));
    assert!(data(mob(&h.world, h.id)).unwrap().boss.players().is_empty());
    // The default view (10 chunks) sees it.
    h.world
        .set_players(vec![PlayerFacts::standing(8, Vec3::new(50.0, 64.0, 0.5))]);
    h.run(|cx| custom_server_ai_step(cx, None));
    assert_eq!(data(mob(&h.world, h.id)).unwrap().boss.players(), [8]);
    // The monster tracking range caps even a wide view at 96 blocks: 100 is outside, so 9
    // is not added and 8 (no longer in the world) is removed.
    h.world
        .set_players(vec![PlayerFacts::standing(9, Vec3::new(100.0, 64.0, 0.5))]);
    h.run(|cx| custom_server_ai_step(cx, None));
    assert!(data(mob(&h.world, h.id)).unwrap().boss.players().is_empty());
}

#[test]
fn wither_death_removes_its_bar() {
    use crate::entity::boss_bar::BossBarOperation;
    use crate::world::PlayerFacts;
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.world
        .add_player(PlayerFacts::standing(7, Vec3::new(10.0, 64.0, 0.5)));
    h.run(|cx| custom_server_ai_step(cx, None));
    h.world.context().events.entities.take();
    before_remove(&mut h.world, h.id);
    let events = h.world.context().events.entities.events().to_vec();
    assert!(events.iter().any(|event| matches!(event,
        crate::entity::events::EntityEvent::BossBar(update)
            if update.player == 7
                && matches!(update.operation, BossBarOperation::Remove))));
}

#[test]
fn wither_experience_is_fifty_plus_the_worn_items() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.world.seed_randoms(1, 1, 1);
    let reward = h.mob(experience_reward);
    assert_eq!(reward, 50);
    assert!(!overrides_travel(mob(&h.world, h.id)));
    assert_eq!(
        remove_when_far_away(&Species::for_type(ty("wither")), false),
        Some(false)
    );
}

#[test]
fn wither_takes_no_effect() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let speed = crate::living::effects::MobEffectInstance::new(
        u32::from(plank_data::effects::mob_effect_id("minecraft:speed").unwrap()),
        200,
        0,
    );
    let added = crate::entity::mob::living::with_living(&mut h.world, h.id, |state, ctx| {
        crate::living::effects::add_effect(state, ctx, speed)
    });
    assert_eq!(added, Some(false));
    assert!(mob(&h.world, h.id).living.effects.is_empty());
}

#[test]
fn wither_charge_progress_is_one_minus_the_ticks_over_220() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    make_invulnerable(&mut h.world, h.id);
    data_mut(mob_mut(&mut h.world, h.id))
        .unwrap()
        .invulnerable_ticks = 110;
    base_mut(&mut h.world, h.id).tick_count = 1;
    h.run(|cx| custom_server_ai_step(cx, None));
    let progress = data(mob(&h.world, h.id)).unwrap().boss.progress();
    assert!((progress - (1.0 - 109.0 / 220.0)).abs() < 1e-6);
}

#[test]
fn a_dangerous_skull_has_more_inertia() {
    for (dangerous, inertia) in [
        (false, wither_skull::INERTIA),
        (true, wither_skull::DANGEROUS_INERTIA),
    ] {
        let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
        let id = wither_skull::launch(
            &mut h.world,
            h.id,
            Vec3::new(0.5, 67.0, 0.5),
            Vec3::new(0.0, 0.0, 1.0),
            dangerous,
        )
        .expect("the skull");
        let mut players = NoPlayers;
        wither_skull::tick(&mut h.world, &mut players, id);
        let motion = base(&h.world, id).motion.z;
        assert!(
            (motion - 0.2_f64 * f64::from(inertia)).abs() < 1e-12,
            "{dangerous}: {motion}"
        );
    }
}

// =============================================================================================
// Move control
// =============================================================================================

#[test]
fn wither_move_control_pushes_by_the_flying_speed_and_switches_gravity() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.moves.set_wanted_position(10.5, 64.0, 0.5, 1.0);
    let Harness {
        world,
        id,
        moves,
        jump,
        ..
    } = &mut h;
    with_cx(world, *id, |cx| move_control_tick(cx, moves, jump, false));
    let facts = base(&h.world, h.id);
    assert!(facts.no_gravity);
    // The control sets the forward speed (the travel moves it), not the motion.
    assert!(facts.motion.x.abs() < 1e-12);
    let speed = mob(&h.world, h.id).mob.body.speed;
    assert!((speed - 0.6).abs() < 1e-7, "the widened 0.6f");
    assert_eq!(h.moves.operation, MoveOperation::Wait);
    // Waiting again returns gravity.
    let Harness {
        world,
        id,
        moves,
        jump,
        ..
    } = &mut h;
    with_cx(world, *id, |cx| move_control_tick(cx, moves, jump, false));
    assert!(!base(&h.world, h.id).no_gravity);
}

/// On the ground the pace comes from the walking attribute; this control writes the pace
/// only (the forward input keeps its previous value) and a target below takes the
/// negative vertical input. A target at the wither's own position consumes the
/// operation, switches gravity on before the tiny-distance exit, clears both inputs and
/// leaves pace and yaw alone.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "expected pace narrows the same way"
)]
fn wither_move_control_ground_pace_keeps_forward_input_and_tiny_target() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let walk = h.mob(|cx| cx.attribute("minecraft:movement_speed"));
    base_mut(&mut h.world, h.id).on_ground = true;
    {
        let body = &mut mob_mut(&mut h.world, h.id).mob.body;
        body.speed = 0.11;
        body.zza = 0.44;
        body.yya = 0.33;
    }
    h.moves.set_wanted_position(0.5, 60.0, 0.5, 2.0);
    let Harness {
        world,
        id,
        moves,
        jump,
        ..
    } = &mut h;
    with_cx(world, *id, |cx| move_control_tick(cx, moves, jump, false));
    let pace = (2.0 * walk) as f32;
    let body = mob(&h.world, h.id).mob.body;
    assert_eq!(
        body.speed.to_bits(),
        pace.to_bits(),
        "the ground pace, narrowed"
    );
    assert_eq!(
        body.zza.to_bits(),
        0.44_f32.to_bits(),
        "the forward input is not written"
    );
    assert_eq!(
        body.yya.to_bits(),
        (-pace).to_bits(),
        "below takes the negative input"
    );
    assert!(base(&h.world, h.id).no_gravity);
    {
        let body = &mut mob_mut(&mut h.world, h.id).mob.body;
        body.speed = 0.11;
        body.zza = 0.44;
        body.yya = 0.33;
    }
    base_mut(&mut h.world, h.id).yaw = 12.0;
    base_mut(&mut h.world, h.id).no_gravity = false;
    h.moves.set_wanted_position(0.5, 64.0, 0.5, 3.0);
    let Harness {
        world,
        id,
        moves,
        jump,
        ..
    } = &mut h;
    with_cx(world, *id, |cx| move_control_tick(cx, moves, jump, false));
    assert_eq!(h.moves.operation, MoveOperation::Wait, "consumed");
    assert!(
        base(&h.world, h.id).no_gravity,
        "gravity switched before the tiny exit"
    );
    assert_eq!(base(&h.world, h.id).yaw.to_bits(), 12.0_f32.to_bits());
    let body = mob(&h.world, h.id).mob.body;
    assert_eq!(
        body.speed.to_bits(),
        0.11_f32.to_bits(),
        "the pace is untouched"
    );
    assert_eq!(body.zza, 0.0);
    assert_eq!(body.yya, 0.0);
}

// =============================================================================================
// The skull
// =============================================================================================

#[test]
fn wither_skull_launch_flies_at_the_acceleration_power() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let id = wither_skull::launch(
        &mut h.world,
        h.id,
        Vec3::new(0.5, 67.0, 0.5),
        Vec3::new(0.0, 0.0, 1.0),
        false,
    )
    .expect("the skull");
    let flight = base(&h.world, id);
    assert!((flight.motion.z - 0.1).abs() < 1e-12 && flight.motion.x.abs() < 1e-12);
    assert_eq!(flight.type_id, ty("wither_skull"));
    let skull = wither_skull::state(&h.world, id).unwrap().clone();
    assert!(!skull.dangerous);
    wither_skull::set_dangerous(&mut h.world, id, true);
    assert!(wither_skull::state(&h.world, id).unwrap().dangerous);
    let slot = crate::entity::data::index(ty("wither_skull"), "DATA_DANGEROUS").unwrap();
    assert_eq!(
        base(&h.world, id).data.get(slot),
        Some(&crate::entity::data::DataValue::Boolean(true))
    );
}

#[test]
fn wither_skull_codec_round_trips() {
    let skull = WitherSkullState {
        acceleration_power: 0.2,
        dangerous: true,
    };
    let mut out = Compound::new();
    wither_skull::encode(&mut out, &skull);
    let mut read = WitherSkullState::default();
    wither_skull::decode(&out, &mut read);
    assert_eq!(read, skull);
    assert!(crate::entity::projectile::nbt::is_projectile_type(
        "minecraft:wither_skull"
    ));
}

#[test]
fn wither_skull_hit_hurts_eight_and_gives_wither() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 6.5));
    mob_mut(&mut h.world, zombie).living.health = 100.0;
    let id = wither_skull::launch(
        &mut h.world,
        h.id,
        Vec3::new(0.5, 64.5, 0.5),
        Vec3::new(0.0, -0.01, 1.0),
        false,
    )
    .expect("the skull");
    let before = mob(&h.world, zombie).living.health;
    let mut players = NoPlayers;
    for _ in 0..80 {
        if h.world.context_ref().entities.get(id).is_none() {
            break;
        }
        wither_skull::tick(&mut h.world, &mut players, id);
    }
    assert!(mob(&h.world, zombie).living.health < before);
    let wither = plank_data::effects::mob_effect_id("minecraft:wither").unwrap();
    assert!(mob(&h.world, zombie).living.effects.has(u32::from(wither)));
    assert!(
        h.world
            .context()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, crate::entity::events::EntityEvent::Explode(_)))
    );
}

// =============================================================================================
// The summon pattern
// =============================================================================================

/// Builds the wither pattern around `origin` (the bottom middle block): the T of soul sand
/// with the three skulls on top; `place` is the skull placed last.
fn build_pattern(world: &mut MemoryWorld, origin: BlockPos, along_x: bool) -> BlockPos {
    let soul = state("soul_sand");
    let skull = state("wither_skeleton_skull");
    let step = |i: i32| {
        if along_x {
            BlockPos::new(origin.x + i, origin.y, origin.z)
        } else {
            BlockPos::new(origin.x, origin.y, origin.z + i)
        }
    };
    for i in -1..=1 {
        let column = step(i);
        if i == 0 {
            world.put(BlockPos::new(column.x, column.y, column.z), soul);
        }
        let middle = BlockPos::new(column.x, column.y + 1, column.z);
        world.put(middle, soul);
        let top = BlockPos::new(column.x, column.y + 2, column.z);
        world.put(top, skull);
    }
    // The middle skull last (as a player placing it).
    step(0)
}

/// Builds the pattern and returns the top-left skull, the position whose placement a
/// `BlockPattern.find` from it can match (the pattern's origin is a prefix of the cube).
fn build_pattern_at_corner(world: &mut MemoryWorld, origin: BlockPos, along_x: bool) -> BlockPos {
    let _ = build_pattern(world, origin, along_x);
    if along_x {
        BlockPos::new(origin.x - 1, origin.y + 2, origin.z)
    } else {
        BlockPos::new(origin.x, origin.y + 2, origin.z - 1)
    }
}

#[test]
fn summon_pattern_spawns_a_charging_wither() {
    let mut world = MemoryWorld::new();
    let origin = BlockPos::new(20, 64, 20);
    let last = build_pattern_at_corner(&mut world, origin, true);
    let skull_state = world.state(last);
    crate::blocks::wither_build::check_spawn(&mut world, skull_state, last);
    let withers: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| entity.base.type_id == ty("wither"))
        .map(|entity| entity.base.id)
        .collect();
    assert_eq!(withers.len(), 1, "one wither");
    let wither = withers[0];
    assert!((base(&world, wither).pos.x - 20.5).abs() < 1e-12);
    assert!((base(&world, wither).pos.y - 64.55).abs() < 1e-9);
    let data = data(mob(&world, wither)).unwrap();
    assert_eq!(data.invulnerable_ticks, INVULNERABLE_TICKS);
    assert!((mob(&world, wither).living.health - 100.0).abs() < 1e-6);
    // The pattern is gone.
    for i in -1..=1 {
        let p = BlockPos::new(20 + i, 64, 20);
        assert!(plank_data::blocks::is_air(world.state(p)));
        assert!(plank_data::blocks::is_air(
            world.state(BlockPos::new(p.x, 65, p.z))
        ));
        assert!(plank_data::blocks::is_air(
            world.state(BlockPos::new(p.x, 66, p.z))
        ));
    }
}

#[test]
fn summon_pattern_never_spawns_on_peaceful() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 0;
    let origin = BlockPos::new(20, 64, 20);
    let last = build_pattern_at_corner(&mut world, origin, false);
    let skull_state = world.state(last);
    crate::blocks::wither_build::check_spawn(&mut world, skull_state, last);
    assert!(
        !world
            .context_ref()
            .entities
            .iter()
            .any(|entity| entity.base.type_id == ty("wither"))
    );
}

/// MV-B2: a silent wither still sends the 1022 destroy sound in 26.3 but not in 26.4 (the
/// blocks are destroyed either way).
#[test]
fn mv_b2_silent_wither_sends_no_destroy_sound_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
        for x in -2..3 {
            for y in 63..68 {
                for z in -2..3 {
                    h.world.put(BlockPos::new(x, y, z), state("stone"));
                }
            }
        }
        base_mut(&mut h.world, h.id).silent = true;
        hurt(&mut h, &DamageSource::of("minecraft:magic"), 4.0);
        base_mut(&mut h.world, h.id).tick_count = 0;
        for _ in 0..DESTROY_BLOCKS_DELAY {
            h.run(|cx| custom_server_ai_step(cx, None));
        }
        let destroyed = plank_data::blocks::is_air(h.world.state(BlockPos::new(1, 64, 1)));
        let sounded = h
            .world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| {
                matches!(
                    event,
                    crate::entity::events::EntityEvent::LevelEvent { event: 1022, .. }
                )
            });
        (destroyed, sounded)
    };
    assert_eq!(run(), (true, true), "26.3");
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(run(), (true, false), "26.4");
    });
}

/// Gates audit: a powered wither refuses ice balls like arrows and wind charges (26.4
/// `WitherBoss.hurtServer`); above half health one hurts.
#[test]
fn gates_a_powered_wither_refuses_ice_balls() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
        let ball = crate::interaction::shoot::fresh_projectile(
            &mut h.world,
            "minecraft:ice_ball",
            Vec3::new(4.5, 64.0, 0.5),
            0,
        )
        .unwrap();
        let ball = crate::entity::add_fresh_entity(&mut h.world, ball);
        let source = DamageSource {
            kind: "minecraft:thrown".to_owned(),
            direct: Some(crate::entity::EntityRef::Stored(ball)),
            causing: None,
            position: None,
        };
        assert!(hurt(&mut h, &source, 4.0), "above half health");
        mob_mut(&mut h.world, h.id).living.health = 150.0;
        assert!(is_powered(mob(&h.world, h.id)));
        assert!(!hurt(&mut h, &source, 10.0), "powered: no ice ball");
    });
}

/// `FlyingMoveControl.tick` divides by the float pi widened to double, not the double
/// pi: this gap's heading rounds to a different float under the double divisor.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the heading narrows to a float like the control's"
)]
fn the_move_control_divides_by_the_widened_float_pi() {
    use crate::entity::ai::control::{JumpControl, MoveControl, rotlerp};
    use crate::util::mth::atan2;

    let (x, z) = (0.3142, 1.026);
    let heading = |pi: f64| {
        let wanted = (atan2(z, x) * 180.0 / pi) as f32 - 90.0;
        rotlerp(0.0, wanted, 90.0)
    };
    let official = heading(f64::from(std::f32::consts::PI));
    let plain = heading(std::f64::consts::PI);
    assert_ne!(
        official.to_bits(),
        plain.to_bits(),
        "the gap must distinguish the divisors"
    );

    let mut h = Harness::new("minecraft:wither", Vec3::new(0.0, 64.0, 0.0));
    let mut moves = MoveControl::default();
    let mut jump = JumpControl::default();
    moves.set_wanted_position(x, 64.0, z, 1.0);
    let yaw = h.mob(|cx| {
        cx.base_mut().yaw = 0.0;
        move_control_tick(cx, &mut moves, &mut jump, false);
        cx.base().yaw
    });
    assert_eq!(yaw.to_bits(), official.to_bits());
}

/// The official yaw: `(float)Mth.atan2(z, x) * (180.0F / (float)Math.PI) - 90.0F`.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
fn float_order(atan2: f64) -> f32 {
    (atan2 as f32) * (180.0f32 / std::f32::consts::PI) - 90.0
}

/// The same formula with the atan2 result kept as a double until the end.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the old code's cast, for comparison"
)]
fn double_order(atan2: f64) -> f32 {
    (atan2 * 180.0 / std::f64::consts::PI) as f32 - 90.0
}

/// `WitherBoss.aiStep` computes the yaw in float after the atan2, not in double and then
/// narrowed: the motion is one where the two orders round to different floats.
#[test]
#[allow(
    clippy::float_cmp,
    reason = "the exact float is what the orders are compared on"
)]
fn wither_yaw_follows_the_official_float_order() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    let (x, z) = [
        (0.1, 0.5),
        (0.3, 0.7),
        (1.0, 0.1),
        (0.05, 0.3),
        (2.0, 1.0),
        (0.7, 1.3),
    ]
    .into_iter()
    .find(|(x, z)| {
        let atan2 = crate::util::mth::atan2(*z, *x);
        float_order(atan2) != double_order(atan2)
    })
    .expect("one of these motions tells the orders apart");
    base_mut(&mut h.world, h.id).motion = Vec3::new(x, 0.0, z);
    h.mob(pre_ai_step);
    assert_eq!(
        base(&h.world, h.id).yaw,
        float_order(crate::util::mth::atan2(z, x))
    );
}

/// The head targets and the no-gravity flag at their defaults are never sent.
#[test]
fn wither_defaults_are_not_synched() {
    let mut h = Harness::new("minecraft:wither", Vec3::new(0.5, 64.0, 0.5));
    h.world.step(2);
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    let sent = base.data.clone().pack_dirty_typed(base.type_id);
    for name in [
        "DATA_TARGET_A",
        "DATA_TARGET_B",
        "DATA_TARGET_C",
        "DATA_NO_GRAVITY",
    ] {
        let slot = crate::entity::data::index(base.type_id, name).unwrap();
        assert!(
            sent.iter().all(|(index, _)| *index != slot),
            "{name}: {sent:?}"
        );
    }
}
