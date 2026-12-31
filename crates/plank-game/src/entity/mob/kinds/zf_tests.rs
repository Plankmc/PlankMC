//! ZF's suite (M11c1): the drowned, the zombie villager, the zombified piglin, the giant and
//! the shared neutral-mob anger (the enderman's included), against the M11c1 oracle digests
//! (`mobdata_c1`, `spawn_c1`, `convert`) and unit cases.

use std::fmt::Write as _;

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::oracle_c1;
use crate::entity::ai::path::fixture;
use crate::entity::mob::anger::{self, NeutralAnger};
use crate::entity::mob::placement::{
    Placement, check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
    placement_for,
};
use crate::entity::mob::spawn;
use crate::entity::mob::species::Species;
use crate::entity::players::NoPlayers;
use crate::hooks::{SpawnReason, TransformReason};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

/// The kinds of the package.
const ZF: [&str; 4] = ["drowned", "zombie_villager", "zombified_piglin", "giant"];

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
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

fn with_cx<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    f(&mut cx)
}

fn sha16(line: &str) -> String {
    Sha256::digest(line.as_bytes())[..8]
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The c1 masks on top of M11a's (`c1-digests.py`): nested UUIDs and the profession.
fn mask_c1(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        let uuid = rest.find("UUID:[I;");
        let profession = rest.find("profession:\"");
        match (uuid, profession) {
            (Some(u), p) if p.is_none_or(|p| u < p) => {
                out.push_str(&rest[..u]);
                out.push_str("UUID:*");
                let end = rest[u..].find(']').map_or(rest.len(), |e| u + e + 1);
                rest = &rest[end..];
            }
            (_, Some(p)) => {
                out.push_str(&rest[..p]);
                out.push_str("profession:*");
                let start = p + "profession:\"".len();
                let end = rest[start..]
                    .find('"')
                    .map_or(rest.len(), |e| start + e + 1);
                rest = &rest[end..];
            }
            _ => break,
        }
    }
    out.push_str(rest);
    out
}

// =============================================================================================
// The oracle digests
// =============================================================================================

/// `A`, `S` and `P` lines of the four kinds hash to `mobdata_c1` (Plank has no `STRUCTURE`
/// reason: a `P` line is the natural finalize, whose draws are the same for these kinds; no
/// seed's drowned holds a trident, so no nautilus jockey roll is drawn).
#[test]
fn mobdata_c1_matches_the_oracle() {
    let digest = oracle_c1::entries(oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, expected) in &digest {
        let parts: Vec<&str> = key.split(' ').collect();
        if !ZF.contains(&parts[1]) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
            [kind @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                let line = crate::entity::mob::tests::s_line(
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                );
                format!("{kind}{}", &line[1..])
            }
            _ => continue,
        };
        checked += 1;
        let hash = crate::entity::mob::tests::digest(&mask_c1(&line));
        if &hash != expected && !KNOWN.contains(&key.as_str()) {
            failures.push(line);
        }
    }
    assert!(checked >= 4 * 37, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Known differences of the oracle digests.
const KNOWN: [&str; 0] = [];

fn placement_name(placement: Placement) -> &'static str {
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

/// The oracle level of a `c1s_` fixture: the fixture built, its biome everywhere, the flat
/// level's sea level −63, normal difficulty at day time 18000, lit by the light engine.
fn spawn_world(f: &fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    // The neighbouring chunks the biome zoom and the light engine read.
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

/// The `R` line of `name` at fixture cell `cell` with `seed` (`SpawnGolden`'s placement case).
fn r_line(
    world: &mut MemoryWorld,
    (fx, idx): (&str, usize),
    name: &str,
    seed: i64,
    cell: (i32, i32, i32),
) -> String {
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

/// The `R` lines of the four kinds in every `c1s_` fixture hash to `spawn_c1` (placement,
/// type rule with its `L` draws, the mob's walk target rule, obstruction).
#[test]
fn spawn_c1_placement_lines_match_the_oracle() {
    let digest = oracle_c1::entries(oracle_c1::SPAWN);
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(oracle_c1::SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c1s_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"].split(',').filter(|n| ZF.contains(n)) {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let line = r_line(&mut world, (&f.name, idx), name, seed, cell);
                    let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                    checked += 1;
                    if digest.get(&key) != Some(&sha16(&mask_c1(&line))) {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert!(checked >= 100, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The oracle's `zombie_drowned` conversions (Paper, shared entity random): a zombie created at
/// the cell centre with yaw 0 and added, then its drowning tracker's conversion.
#[test]
fn zombie_to_drowned_matches_the_convert_oracle() {
    let digest = oracle_c1::entries(oracle_c1::CONVERT);
    let f = fixture::parse(oracle_c1::SCRIPT)
        .into_iter()
        .find(|f| f.name == "c1c_flat")
        .unwrap();
    let mut failures = Vec::new();
    for seed in 0..6_i64 {
        let mut world = f.world();
        world.context().environment.difficulty = 2;
        world.seed_randoms(seed + 1000, seed, 0);
        let mut zombie = spawn::create(&mut world, ty("zombie"), Vec3::new(72.5, 64.0, 72.5));
        zombie.base.yaw = 0.0;
        zombie.base.old_yaw = 0.0;
        if let EntityKind::Mob(record) = &mut zombie.kind {
            record.mob.body.head_yaw = 0.0;
            record.mob.body.body_yaw = 0.0;
        }
        let id = crate::entity::add_fresh_entity(&mut world, zombie);
        let new = with_cx(&mut world, id, |cx| {
            crate::entity::mob::convert::convert_to(cx, ty("drowned"), TransformReason::Drowned)
        })
        .expect("converted");
        let lr = world.context().random.next_long();
        let er = world.context().entity_random.next_long();
        let entity = world.context_ref().entities.get(new).unwrap();
        let nbt = crate::entity::mob::tests::canon_compound(
            &crate::entity::mob::tests::vanilla_save(entity),
        );
        let line = format!(
            "V c1c_flat 0 zombie_drowned {seed} result=drowned lr={lr:x} er={er:x} nbt={nbt}"
        );
        let key = format!("V c1c_flat 0 zombie_drowned {seed}");
        if digest.get(&key) != Some(&sha16(&line)) {
            failures.push(line);
        }
    }
    assert!(failures.is_empty(), "differ:\n{}", failures.join("\n"));
}

// =============================================================================================
// The drowned
// =============================================================================================

fn water(world: &mut MemoryWorld, from: BlockPos, to: BlockPos) {
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                world.put(BlockPos::new(x, y, z), state("water"));
            }
        }
    }
}

/// The spawn rule's biome split: 1 in 15 in a river (no depth), 1 in 40 and more than 5 below
/// the sea level elsewhere; water below and at the position; dark enough first.
#[test]
fn drowned_spawn_rule_by_biome_and_depth() {
    let check = |biome: &str, sea: i32, seed: i64| {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 40, 0), 0);
        let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
        world.fill_biome(id);
        world.set_sea_level(sea);
        water(
            &mut world,
            BlockPos::new(-2, 30, -2),
            BlockPos::new(2, 50, 2),
        );
        world.fill_sky_light(0);
        world.context().environment.difficulty = 2;
        let mut l = LegacyRandom::new(seed);
        let ok = check_spawn_rules(
            &world,
            ty("drowned"),
            SpawnReason::Natural,
            BlockPos::new(0, 40, 0),
            &mut l,
        );
        (ok, l.next_long())
    };
    // The draws: sky light ≤ nextInt(32), brightness ≤ nextInt(8), then the biome's roll.
    let expected = |seed: i64, bound: i32| {
        let mut l = LegacyRandom::new(seed);
        l.next_int_bounded(32);
        l.next_int_bounded(8);
        let hit = l.next_int_bounded(bound) == 0;
        (hit, l.next_long())
    };
    let mut river_hits = 0;
    let mut ocean_hits = 0;
    for seed in 0..400 {
        let (ok, after) = check("river", 63, seed);
        let (hit, want) = expected(seed, 15);
        assert_eq!((ok, after), (hit, want), "river seed {seed}");
        river_hits += i32::from(ok);
        // Deep enough: 40 < 46 − 5.
        let (ok, after) = check("ocean", 46, seed);
        let (hit, want) = expected(seed, 40);
        assert_eq!((ok, after), (hit, want), "ocean seed {seed}");
        ocean_hits += i32::from(ok);
        // Too shallow: the roll is drawn and the spawn refused.
        let (ok, after) = check("ocean", 45, seed);
        assert!(!ok);
        assert_eq!(after, expected(seed, 40).1);
    }
    assert!(river_hits > ocean_hits && ocean_hits > 0);
}

/// The trident throw: an owned trident at the drowned's eyes, aimed at the target, the held
/// trident kept, the shoot sound; no pickup.
#[test]
fn drowned_throws_a_trident_and_keeps_its_own() {
    let mut world = MemoryWorld::new();
    let drowned = world.add_mob("minecraft:drowned", Vec3::new(0.5, 64.0, 0.5));
    let target = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 0.5));
    let trident = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:trident").unwrap(),
        1,
    );
    mob_mut(&mut world, drowned)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, trident.clone());
    let thrown = with_cx(&mut world, drowned, |cx| {
        throw_trident(cx, EntityRef::Stored(target))
    })
    .expect("a trident");
    assert_eq!(
        mob(&world, drowned)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand),
        &trident
    );
    let entity = world.context_ref().entities.get(thrown).unwrap();
    assert_eq!(entity.base.type_id, ty("trident"));
    let EntityKind::Projectile(projectile) = &entity.kind else {
        panic!("a projectile")
    };
    let owner = world.context_ref().entities.get(drowned).unwrap().base.uuid;
    assert_eq!(projectile.common.owner, Some(owner));
    let m = entity.base.motion;
    let speed = (m.x * m.x + m.y * m.y + m.z * m.z).sqrt();
    assert!(m.x > 1.0 && (speed - 1.6).abs() < 0.2, "{m:?}");
    let sounds = world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter(|e| matches!(e, crate::entity::events::EntityEvent::Sound { .. }))
        .count();
    assert_eq!(sounds, 1);
}

/// `okTarget`: any target at night; by day only one in water.
#[test]
fn drowned_targets_only_at_night_or_in_water() {
    let mut world = MemoryWorld::new();
    let drowned = world.add_mob("minecraft:drowned", Vec3::new(0.5, 64.0, 0.5));
    let dry = world.add_mob("minecraft:zombie", Vec3::new(4.5, 64.0, 0.5));
    let wet = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 0.5));
    world
        .context()
        .entities
        .get_mut(wet)
        .unwrap()
        .base
        .physics
        .in_water = true;
    let ok = |world: &mut MemoryWorld, target: i32| {
        with_cx(world, drowned, |cx| {
            let facts = cx.living(EntityRef::Stored(target)).unwrap();
            ok_target(cx, &facts)
        })
    };
    world.context().environment.sky_darken = 11;
    assert!(ok(&mut world, dry) && ok(&mut world, wet));
    world.context().environment.sky_darken = 0;
    assert!(!ok(&mut world, dry));
    assert!(ok(&mut world, wet));
}

/// The goals in vanilla's insertion order.
#[test]
fn drowned_goal_order() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:drowned", Vec3::new(0.5, 64.0, 0.5));
    let ai = mob(&world, id).ai.as_deref().unwrap();
    let names: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect();
    assert_eq!(
        names,
        vec![
            (4, "ZombieAttackTurtleEggGoal"),
            (8, "LookAtPlayerGoal"),
            (8, "RandomLookAroundGoal"),
            (1, "DrownedGoToWaterGoal"),
            (2, "DrownedTridentAttackGoal"),
            (2, "DrownedAttackGoal"),
            (5, "DrownedGoToBeachGoal"),
            (6, "DrownedSwimUpGoal"),
            (7, "RandomStrollGoal"),
        ]
    );
    assert_eq!(ai.targets.goals.len(), 6);
}

/// Go to water by day (out of water, a water block among the tries); swim up at night in deep
/// water (searching for land while it runs).
#[test]
fn drowned_goes_to_water_by_day_and_swims_up_at_night() {
    use crate::entity::ai::goal::target::gl_test_support::{day, harness, night};
    let mut h = harness("drowned", Vec3::new(0.5, 64.0, 0.5));
    water(
        &mut h.world,
        BlockPos::new(-12, 56, -12),
        BlockPos::new(12, 66, 12),
    );
    let id = h.id;
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = false;
    let mut goal = DrownedGoal::GoToWater(GoToWater::NEW);
    night(&mut h);
    assert!(!h.run(|cx| goal.can_use(cx)), "not at night");
    day(&mut h);
    assert!(h.run(|cx| goal.can_use(cx)), "by day");
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    assert!(!h.run(|cx| goal.can_use(cx)), "already in water");
    let mut swim = DrownedGoal::SwimUp(SwimUp::NEW);
    h.world.set_sea_level(70);
    assert!(!h.run(|cx| swim.can_use(cx)), "not by day");
    night(&mut h);
    assert!(h.run(|cx| swim.can_use(cx)));
    h.run(|cx| swim.start(cx));
    assert!(matches!(&mob(&h.world, id).species, Species::Drowned(d) if d.searching_for_land));
    h.run(|cx| swim.stop(cx));
    assert!(matches!(&mob(&h.world, id).species, Species::Drowned(d) if !d.searching_for_land));
    h.world.set_sea_level(66);
    assert!(!h.run(|cx| swim.can_use(cx)), "not 2 below the sea level");
}

/// `DrownedSwimUpGoal.tick`: the search runs only below one under the sea level and
/// only when the navigation is done or its next position is close; a failed search
/// sets `stuck` with no move, a found step moves at speed 1.
#[test]
fn swim_up_tick_searches_only_when_due_and_marks_a_failed_search_stuck() {
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::goal::target::gl_test_support::harness;

    let mut h = harness("drowned", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    h.world.set_sea_level(70);
    h.nav.stable = true;
    let mut goal = SwimUp::NEW;
    // Navigation not done and no path at all: no search, no draw, not stuck.
    h.world.context().entity_random = JavaRandom::new(9);
    h.run(|cx| goal.tick(cx));
    assert!(h.nav.requests.is_empty(), "{:?}", h.nav.requests);
    assert!(!goal.stuck);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        JavaRandom::new(9).next_long(),
        "no draw while the way up is not due"
    );
    // A close path target makes the search due even though navigation is not done.
    h.nav.path = Some(crate::entity::ai::path::path::Path::new(
        vec![],
        BlockPos::new(0, 64, 0),
        false,
    ));
    h.run(|cx| goal.tick(cx));
    assert!(
        matches!(
            h.nav.requests.last(),
            Some(NavRequest::MoveToPos { speed, .. }) if (*speed - 1.0).abs() < f64::EPSILON
        ),
        "{:?}",
        h.nav.requests
    );
    assert!(!goal.stuck);
    // At one below the sea level the goal rests, however the navigation stands.
    h.world.context().entities.get_mut(id).unwrap().base.pos = Vec3::new(0.5, 69.0, 0.5);
    h.nav.requests.clear();
    h.nav.done = true;
    h.run(|cx| goal.tick(cx));
    assert!(h.nav.requests.is_empty(), "{:?}", h.nav.requests);
    assert!(!goal.stuck);
    // Below it again with every candidate refused: stuck, and still no move.
    h.world.context().entities.get_mut(id).unwrap().base.pos = Vec3::new(0.5, 64.0, 0.5);
    h.nav.stable = false;
    h.run(|cx| goal.tick(cx));
    assert!(goal.stuck);
    assert!(h.nav.requests.is_empty(), "{:?}", h.nav.requests);
}

/// `MoveToBlockGoal.start` as the beach goal runs it: the land search clears, the
/// navigation heads for the block above the beach block, the tick counter resets
/// and the stay length takes its two draws (the first sizes the second).
#[test]
fn beach_start_clears_the_search_heads_for_the_block_and_draws_the_stay() {
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::goal::target::gl_test_support::harness;

    let mut h = harness("drowned", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    if let Species::Drowned(data) = &mut mob_mut(&mut h.world, id).species {
        data.searching_for_land = true;
    }
    let mut goal = GoToBeach {
        block_pos: BlockPos::new(2, 64, -3),
        try_ticks: 99,
        max_stay_ticks: 7,
        ..GoToBeach::NEW
    };
    h.world.context().entity_random = JavaRandom::new(42);
    h.run(|cx| goal.start(cx));
    let mut e = JavaRandom::new(42);
    let outer = e.next_int(1200) + 1200;
    let stay = e.next_int(outer) + 1200;
    assert_eq!(goal.try_ticks, 0);
    assert_eq!(goal.max_stay_ticks, stay);
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToPos {
            x: 2.5,
            y: 65.0,
            z: -2.5,
            speed: 1.0
        }]
    );
    assert!(matches!(
        &mob(&h.world, id).species,
        Species::Drowned(data) if !data.searching_for_land
    ));
    assert_eq!(h.world.context().entity_random.next_long(), e.next_long());
}

/// Out of the water the control does not run: an airborne drowned sinks by 0.008 (grounded
/// it does not), and in water while searching for land the lift of 0.002 lands before the
/// idle branch zeroes the pace.
#[test]
fn drowned_move_control_sinks_dry_and_lifts_when_searching() {
    use crate::entity::ai::control::{JumpControl, MoveControl};
    use crate::entity::ai::goal::target::gl_test_support::harness;
    use crate::entity::ai::test_support::Harness;

    fn base_mut(h: &mut Harness, id: i32) -> &mut crate::entity::EntityBase {
        &mut h.world.context().entities.get_mut(id).unwrap().base
    }

    let mut h = harness("drowned", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    let mut moves = MoveControl::default();
    let mut jump = JumpControl::default();

    base_mut(&mut h, id).physics.in_water = false;
    base_mut(&mut h, id).on_ground = false;
    base_mut(&mut h, id).motion = Vec3::new(0.1, 0.2, 0.3);
    let ran = with_cx(&mut h.world, id, |cx| {
        move_control_tick(cx, &mut moves, &mut jump, false)
    });
    assert!(!ran, "dry: the default control runs instead");
    let motion = base_mut(&mut h, id).motion;
    assert_eq!(motion.x.to_bits(), 0.1_f64.to_bits());
    assert_eq!(
        motion.y.to_bits(),
        (0.2_f64 - 0.008).to_bits(),
        "the dry sink"
    );
    assert_eq!(motion.z.to_bits(), 0.3_f64.to_bits());
    base_mut(&mut h, id).on_ground = true;
    let ran = with_cx(&mut h.world, id, |cx| {
        move_control_tick(cx, &mut moves, &mut jump, false)
    });
    assert!(!ran);
    assert_eq!(base_mut(&mut h, id).motion, motion, "grounded: no sink");
    // Searching for land in water: the lift applies, then the idle branch zeroes the pace.
    if let Species::Drowned(data) = &mut mob_mut(&mut h.world, id).species {
        data.searching_for_land = true;
    }
    base_mut(&mut h, id).physics.in_water = true;
    base_mut(&mut h, id).on_ground = false;
    base_mut(&mut h, id).motion = Vec3::new(0.1, 0.2, 0.3);
    {
        let body = &mut mob_mut(&mut h.world, id).mob.body;
        body.speed = 0.33;
        body.zza = 0.22;
    }
    let ran = with_cx(&mut h.world, id, |cx| {
        move_control_tick(cx, &mut moves, &mut jump, false)
    });
    assert!(ran, "swimming: this control runs");
    assert_eq!(
        base_mut(&mut h, id).motion.y.to_bits(),
        (0.2_f64 + 0.002).to_bits(),
        "the searching lift lands before the idle return"
    );
    let body = mob_mut(&mut h.world, id).mob.body;
    assert_eq!(body.speed, 0.0);
    assert_eq!(body.zza, 0.0);
}

/// With a target in the water the drowned swims without searching: a target above lifts
/// it, a target below does not. The moving stroke then eases the pace by 1/8 and adds
/// the lift first, then the stroke terms (raw horizontal gap at 0.005, the normalised
/// vertical gap at 0.1).
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "expected pace narrows the same way"
)]
fn drowned_move_control_target_lift_and_stroke_terms() {
    use crate::entity::ai::control::{JumpControl, MoveControl};
    use crate::entity::ai::goal::target::gl_test_support::harness;
    use crate::entity::ai::test_support::Harness;

    fn base_mut(h: &mut Harness, id: i32) -> &mut crate::entity::EntityBase {
        &mut h.world.context().entities.get_mut(id).unwrap().base
    }

    let mut h = harness("drowned", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(0.5, 66.0, 0.5));
    h.world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .physics
        .in_water = true;
    mob_mut(&mut h.world, id).mob.target = Some(crate::entity::EntityRef::Stored(cow));

    base_mut(&mut h, id).physics.in_water = true;
    base_mut(&mut h, id).on_ground = false;
    base_mut(&mut h, id).motion = Vec3::new(0.1, 0.2, 0.3);
    let mut moves = MoveControl::default();
    let mut jump = JumpControl::default();
    let ran = with_cx(&mut h.world, id, |cx| {
        move_control_tick(cx, &mut moves, &mut jump, false)
    });
    assert!(ran, "the target in water makes it swim");
    assert_eq!(
        base_mut(&mut h, id).motion.y.to_bits(),
        (0.2_f64 + 0.002).to_bits(),
        "target above lifts"
    );
    // The same target below: no lift, still swimming, pace zeroed by the idle branch.
    h.world.context().entities.get_mut(cow).unwrap().base.pos = Vec3::new(0.5, 62.0, 0.5);
    base_mut(&mut h, id).motion = Vec3::new(0.1, 0.2, 0.3);
    mob_mut(&mut h.world, id).mob.body.speed = 0.33;
    let ran = with_cx(&mut h.world, id, |cx| {
        move_control_tick(cx, &mut moves, &mut jump, false)
    });
    assert!(ran);
    assert_eq!(
        base_mut(&mut h, id).motion.y.to_bits(),
        0.2_f64.to_bits(),
        "target below: no lift"
    );
    assert_eq!(mob_mut(&mut h.world, id).mob.body.speed, 0.0);
    // The moving stroke, searching again so the lift lands first.
    if let Species::Drowned(data) = &mut mob_mut(&mut h.world, id).species {
        data.searching_for_land = true;
    }
    let walk = with_cx(&mut h.world, id, |cx| {
        cx.attribute("minecraft:movement_speed")
    });
    base_mut(&mut h, id).motion = Vec3::new(0.1, 0.2, 0.3);
    base_mut(&mut h, id).yaw = 0.0;
    moves.set_wanted_position(10.5, 66.0, 0.5, 1.0);
    let ran = with_cx(&mut h.world, id, |cx| {
        move_control_tick(cx, &mut moves, &mut jump, false)
    });
    assert!(ran);
    let pace_target = (1.0 * walk) as f32;
    let pace = 0.0_f32 + 0.125 * (pace_target - 0.0);
    let span = (10.0_f64 * 10.0 + 2.0 * 2.0 + 0.0 * 0.0).sqrt();
    let rise = 2.0 / span;
    let motion = base_mut(&mut h, id).motion;
    assert_eq!(
        motion.x.to_bits(),
        (0.1 + f64::from(pace) * 10.0 * 0.005).to_bits()
    );
    assert_eq!(
        motion.y.to_bits(),
        (0.2_f64 + 0.002 + f64::from(pace) * rise * 0.1).to_bits(),
        "lift first, then the normalised vertical term"
    );
    assert_eq!(motion.z.to_bits(), 0.3_f64.to_bits());
    assert_eq!(base_mut(&mut h, id).yaw.to_bits(), 270.0_f32.to_bits());
    assert_eq!(
        mob_mut(&mut h.world, id).mob.body.body_yaw.to_bits(),
        270.0_f32.to_bits()
    );
    assert_eq!(
        mob_mut(&mut h.world, id).mob.body.speed.to_bits(),
        pace.to_bits()
    );
}

/// A zombie with its eyes in water starts converting after 600 ticks and becomes a drowned 301
/// ticks later: level event 1040, the `DROWNED` transform, the equipment kept.
#[test]
fn zombie_converts_into_a_drowned_end_to_end() {
    let mut world = MemoryWorld::new();
    water(&mut world, BlockPos::new(0, 64, 0), BlockPos::new(0, 66, 0));
    let at = Vec3::new(0.5, 64.0, 0.5);
    let zombie = world.add_mob("minecraft:zombie", at);
    let sword = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:iron_sword").unwrap(),
        1,
    );
    mob_mut(&mut world, zombie)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, sword.clone());
    for _ in 0..900 {
        with_cx(&mut world, zombie, super::super::zombie::ai_step);
    }
    assert!(world.context_ref().entities.get(zombie).is_some());
    with_cx(&mut world, zombie, super::super::zombie::ai_step);
    assert!(world.context_ref().entities.get(zombie).is_none());
    let drowned = world
        .context_ref()
        .entities
        .iter()
        .find(|e| e.base.type_id == ty("drowned"))
        .map(|e| e.base.id)
        .expect("a drowned");
    assert_eq!(
        world.context_ref().entities.get(drowned).unwrap().base.pos,
        at
    );
    assert_eq!(
        mob(&world, drowned)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand),
        &sword
    );
    let events: Vec<i32> = world
        .context()
        .events
        .drain()
        .filter_map(|e| match e {
            WorldEvent::LevelEvent { event, .. } => Some(event),
            _ => None,
        })
        .collect();
    assert!(events.contains(&1040), "{events:?}");
}

// =============================================================================================
// The zombie villager
// =============================================================================================

/// The constructor draws the profession between the UUID and the yaw; `finalizeSpawn` takes
/// the type from the biome.
#[test]
fn zombie_villager_profession_draw_and_biome_type() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 63, 0), state("stone"));
    let desert = crate::environment::climate::biome_id("minecraft:desert").unwrap();
    world.fill_biome(desert);
    world.seed_randoms(5, 5, 5);
    let mut entity = spawn::create(&mut world, ty("zombie_villager"), Vec3::new(0.5, 64.0, 0.5));
    let mut e = JavaRandom::new(5);
    crate::util::uuid::insecure_uuid(&mut e);
    let profession = e.next_int(15).cast_unsigned();
    let yaw = e.next_float() * std::f32::consts::TAU;
    assert_eq!(entity.base.yaw.to_bits(), yaw.to_bits());
    let EntityKind::Mob(record) = &entity.kind else {
        unreachable!()
    };
    let Species::ZombieVillager(data) = &record.species else {
        unreachable!()
    };
    assert_eq!(data.villager.profession, profession);
    assert!(!data.finalized);
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut spawn::SpawnGroupData::default(),
    );
    let EntityKind::Mob(record) = &entity.kind else {
        unreachable!()
    };
    let mut out = Compound::new();
    record.species.save(&mut out);
    let data = out.compound("VillagerData").unwrap();
    assert_eq!(data.string("type"), Some("minecraft:desert"));
    assert_eq!(out.boolean("VillagerDataFinalized"), Some(true));
}

/// `VillagerData`, `Offers`, `Gossips`, `Xp`, `ConversionTime` and `ConversionPlayer`
/// round-trip; experience keeps it from despawning.
#[test]
fn zombie_villager_codec_round_trips() {
    let mut nbt = Compound::new();
    let mut villager = Compound::new();
    villager.insert("level", 3);
    villager.insert("profession", Tag::String("minecraft:mason".into()));
    villager.insert("type", Tag::String("minecraft:taiga".into()));
    nbt.insert("VillagerData", Tag::Compound(villager));
    let mut offers = Compound::new();
    offers.insert("Recipes", Tag::List(Vec::new()));
    nbt.insert("Offers", Tag::Compound(offers));
    nbt.insert("Gossips", Tag::List(Vec::new()));
    nbt.insert("Xp", 42);
    nbt.insert("ConversionTime", 1200);
    nbt.insert("ConversionPlayer", Tag::IntArray(vec![1, 2, 3, 4]));
    nbt.insert("IsBaby", true);
    let mut data = super::super::zombie_villager::ZombieVillagerData::default();
    data.load(&nbt);
    assert!(data.finalized && data.zombie.baby && data.converting());
    let mut out = Compound::new();
    data.save(&mut out);
    for key in [
        "VillagerData",
        "Offers",
        "Gossips",
        "Xp",
        "ConversionTime",
        "ConversionPlayer",
        "IsBaby",
    ] {
        assert_eq!(out.get(key), nbt.get(key), "{key}");
    }
    assert_eq!(out.boolean("VillagerDataFinalized"), Some(true));
    let species = Species::ZombieVillager(data);
    assert_eq!(
        super::super::zombie_villager::remove_when_far_away(&species, false),
        Some(false)
    );
    let fresh =
        Species::ZombieVillager(super::super::zombie_villager::ZombieVillagerData::default());
    assert_eq!(
        super::super::zombie_villager::remove_when_far_away(&fresh, false),
        Some(true)
    );
}

// =============================================================================================
// The zombified piglin and the shared anger
// =============================================================================================

fn player_world(uuid: u128) -> (MemoryWorld, i32, i32) {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let piglin = world.add_mob("minecraft:zombified_piglin", Vec3::new(0.5, 64.0, 0.5));
    let mut player = PlayerFacts::standing(77, Vec3::new(4.5, 64.0, 0.5));
    player.uuid = uuid;
    world.set_players(vec![player]);
    (world, piglin, 77)
}

/// A golden sword (a golden spear on `L.nextInt(20) == 0`), no reinforcement draw, the spawn
/// rule refusing nether wart blocks.
#[test]
fn zombified_piglin_finalize_and_spawn_rule() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 63, 0), state("netherrack"));
    let rule = |world: &MemoryWorld| {
        super::super::zombified_piglin::check_spawn_rules(
            world,
            ty("zombified_piglin"),
            SpawnReason::Natural,
            BlockPos::new(0, 64, 0),
            &mut LegacyRandom::new(0),
        )
    };
    world.context().environment.difficulty = 0;
    assert!(!rule(&world), "peaceful");
    world.context().environment.difficulty = 2;
    assert!(rule(&world));
    world.put(BlockPos::new(0, 63, 0), state("nether_wart_block"));
    assert!(!rule(&world));
    let id = world.add_mob("minecraft:zombified_piglin", Vec3::new(0.5, 64.0, 0.5));
    let base = mob(&world, id)
        .living
        .attributes
        .base("minecraft:spawn_reinforcements");
    assert_eq!(base, 0.0);
}

/// Taking a first target draws the anger sound and alert delays; anger starts a 20 to 39
/// second timer; another zombified piglin without a target is alerted.
#[test]
fn zombified_piglin_anger_alerts_the_others() {
    let (mut world, piglin, player) = player_world(9);
    let other = world.add_mob("minecraft:zombified_piglin", Vec3::new(10.5, 64.0, 0.5));
    let far = world.add_mob("minecraft:zombified_piglin", Vec3::new(0.5, 64.0, 60.5));
    world.seed_randoms(3, 3, 3);
    with_cx(&mut world, piglin, |cx| {
        cx.set_target(
            Some(EntityRef::Player(player)),
            crate::hooks::TargetReason::Unknown,
        );
    });
    let mut e = JavaRandom::new(3);
    let first = e.next_int(21);
    let alert = e.next_int(41) + 80;
    let Species::ZombifiedPiglin(data) = &mob(&world, piglin).species else {
        unreachable!()
    };
    assert_eq!(
        (data.first_anger_sound_in, data.ticks_until_next_alert),
        (first, alert)
    );
    world.set_game_time(1000);
    with_cx(&mut world, piglin, |cx| {
        anger::update_persistent_anger(cx, true);
    });
    let ticks = e.next_int(381) + 400;
    let Species::ZombifiedPiglin(data) = &mob(&world, piglin).species else {
        unreachable!()
    };
    assert_eq!(data.anger.end_time, 1000 + i64::from(ticks));
    assert_eq!(data.anger.angry_at, Some(9));
    with_cx(&mut world, piglin, |cx| {
        super::super::zombified_piglin::alert_others(cx, EntityRef::Player(player));
    });
    assert_eq!(
        mob(&world, other).mob.target,
        Some(EntityRef::Player(player))
    );
    assert_eq!(mob(&world, far).mob.target, None);
}

/// `isAngryAt`: the anger target, or with `universal_anger` every valid player while angry
/// without one.
#[test]
fn universal_anger_angers_at_every_player() {
    let (mut world, piglin, player) = player_world(9);
    world.set_game_time(100);
    if let Some(anger) = anger::anger_mut(mob_mut(&mut world, piglin)) {
        anger.end_time = 500;
    }
    let angry_at = |world: &mut MemoryWorld| {
        with_cx(world, piglin, |cx| {
            let facts = cx.living(EntityRef::Player(player)).unwrap();
            anger::is_angry_at(cx, &facts)
        })
    };
    assert!(!angry_at(&mut world), "no anger target, no rule");
    world.context().rules.universal_anger = true;
    assert!(angry_at(&mut world));
    world.context().rules.universal_anger = false;
    if let Some(anger) = anger::anger_mut(mob_mut(&mut world, piglin)) {
        anger.angry_at = Some(9);
    }
    assert!(angry_at(&mut world));
}

/// `isAngryAt` pins its guard order: an unattackable player (creative, spectator, or a
/// peaceful world) is never angry-at, and the universal shortcut needs anger with no
/// stored target; a stored target must match by UUID.
#[test]
fn angry_at_guards_unattackable_players_and_matches_the_target() {
    let (mut world, piglin, player) = player_world(9);
    world.set_game_time(100);
    world.context().rules.universal_anger = true;
    if let Some(anger) = anger::anger_mut(mob_mut(&mut world, piglin)) {
        anger.end_time = 500;
    }
    let angry_at_facts = |world: &mut MemoryWorld, creative: bool, spectator: bool| {
        with_cx(world, piglin, |cx| {
            let mut facts = cx.living(EntityRef::Player(player)).unwrap();
            facts.creative = creative;
            facts.spectator = spectator;
            anger::is_angry_at(cx, &facts)
        })
    };
    assert!(
        angry_at_facts(&mut world, false, false),
        "universal anger, no target"
    );
    assert!(
        !angry_at_facts(&mut world, true, false),
        "creative: the can-attack guard answers first"
    );
    assert!(
        !angry_at_facts(&mut world, false, true),
        "spectator: the can-attack guard answers first"
    );
    world.context().environment.difficulty = 0;
    assert!(
        !angry_at_facts(&mut world, false, false),
        "peaceful: a player cannot be attacked"
    );
    world.context().environment.difficulty = 2;
    // A stored target defeats the universal shortcut, whatever it is.
    if let Some(anger) = anger::anger_mut(mob_mut(&mut world, piglin)) {
        anger.angry_at = Some(8);
    }
    assert!(
        !angry_at_facts(&mut world, false, false),
        "stored target of another player: no universal anger"
    );
    if let Some(anger) = anger::anger_mut(mob_mut(&mut world, piglin)) {
        anger.angry_at = Some(9);
    }
    assert!(
        angry_at_facts(&mut world, false, false),
        "the stored target itself"
    );
}

/// `forgive_dead_players`: a dying player's neutral mobs stop being angry at it.
#[test]
fn forgive_dead_players_ends_the_anger() {
    let (mut world, piglin, _) = player_world(9);
    let enderman = world.add_mob("minecraft:enderman", Vec3::new(2.5, 64.0, 0.5));
    for id in [piglin, enderman] {
        if let Some(anger) = anger::anger_mut(mob_mut(&mut world, id)) {
            anger.angry_at = Some(9);
            anger.end_time = 500;
        }
    }
    world.context().rules.forgive_dead_players = false;
    anger::tell_player_died(&mut world, 9, Vec3::new(4.5, 64.0, 0.5));
    assert_eq!(anger::anger(mob(&world, piglin)).unwrap().angry_at, Some(9));
    world.context().rules.forgive_dead_players = true;
    anger::tell_player_died(&mut world, 9, Vec3::new(4.5, 64.0, 0.5));
    for id in [piglin, enderman] {
        let anger = anger::anger(mob(&world, id)).unwrap();
        assert_eq!((anger.angry_at, anger.end_time), (None, -1));
    }
}

/// The legacy `AngerTime` is relative: on the first tick the end time becomes the game time
/// plus it (the enderman and the zombified piglin alike).
#[test]
fn legacy_anger_time_is_relative_to_the_first_tick() {
    let mut nbt = Compound::new();
    nbt.insert("AngerTime", 300);
    let mut loaded = NeutralAnger::default();
    loaded.load(&nbt);
    assert_eq!((loaded.end_time, loaded.legacy_time), (-1, Some(300)));
    let mut world = MemoryWorld::new();
    world.set_game_time(5000);
    let id = world.add_mob("minecraft:enderman", Vec3::new(0.5, 64.0, 0.5));
    *anger::anger_mut(mob_mut(&mut world, id)).unwrap() = loaded;
    with_cx(&mut world, id, anger::tick_initial);
    assert_eq!(anger::anger(mob(&world, id)).unwrap().end_time, 5300);
    let mut out = Compound::new();
    anger::anger(mob(&world, id)).unwrap().save(&mut out);
    assert_eq!(out.long("anger_end_time"), Some(5300));
    assert!(out.get("AngerTime").is_none());
}

/// The reset goal runs with `universal_anger` after a player's hurt: the mob and (for the
/// zombified piglin) the others of its type forget their targets and restart their timers.
#[test]
fn reset_universal_anger_goal_refreshes_the_others() {
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:zombified_piglin", Vec3::new(0.5, 64.0, 0.5));
    let other = h
        .world
        .add_mob("minecraft:zombified_piglin", Vec3::new(5.5, 64.0, 0.5));
    let mut player = PlayerFacts::standing(77, Vec3::new(3.5, 64.0, 0.5));
    player.uuid = 9;
    h.world.set_players(vec![player]);
    h.world.context().environment.difficulty = 2;
    let id = h.id;
    mob_mut(&mut h.world, id).mob.last_hurt_by_mob = Some((EntityRef::Player(77), 10));
    mob_mut(&mut h.world, id).mob.last_hurt_by_mob_stamp = 10;
    for mob_id in [id, other] {
        if let Some(anger) = anger::anger_mut(mob_mut(&mut h.world, mob_id)) {
            anger.angry_at = Some(9);
        }
    }
    let mut goal = anger::ResetUniversalAngerGoal::new(true);
    assert!(!h.run(|cx| goal.can_use(cx)), "the rule is off");
    h.world.context().rules.universal_anger = true;
    assert!(h.run(|cx| goal.can_use(cx)));
    h.world.set_game_time(50);
    h.run(|cx| goal.start(cx));
    for mob_id in [id, other] {
        let anger = anger::anger(mob(&h.world, mob_id)).unwrap();
        assert_eq!(anger.angry_at, None);
        assert!((450..=830).contains(&anger.end_time), "{}", anger.end_time);
    }
    assert!(!h.run(|cx| goal.can_use(cx)), "the hurt was seen");
}

// =============================================================================================
// The giant
// =============================================================================================

/// No goals; health 100, attack 50, speed 0.5; its spawn check wants light.
#[test]
fn giant_has_no_goals_and_wants_light() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:giant", Vec3::new(0.5, 64.0, 0.5));
    let record = mob(&world, id);
    let ai = record.ai.as_deref().unwrap();
    assert!(ai.goals.goals.is_empty() && ai.targets.goals.is_empty());
    let attributes = &record.living.attributes;
    assert_eq!(attributes.value("minecraft:max_health"), 100.0);
    assert_eq!(attributes.value("minecraft:attack_damage"), 50.0);
    assert_eq!(attributes.value("minecraft:movement_speed"), 0.5);
    let entity = world.context_ref().entities.get(id).unwrap().clone();
    let mut l = LegacyRandom::new(0);
    // Full light by day: a giant may spawn, a zombie villager may not.
    world.context().environment.sky_darken = 0;
    assert!(check_mob_rule(
        &world,
        &entity,
        SpawnReason::Natural,
        &mut l
    ));
    let villager = spawn::create(&mut world, ty("zombie_villager"), Vec3::new(0.5, 64.0, 0.5));
    assert!(!check_mob_rule(
        &world,
        &villager,
        SpawnReason::Natural,
        &mut l
    ));
    world.context().environment.sky_darken = 11;
    assert!(!check_mob_rule(
        &world,
        &entity,
        SpawnReason::Natural,
        &mut l
    ));
    assert!(check_mob_rule(
        &world,
        &villager,
        SpawnReason::Natural,
        &mut l
    ));
}

/// Gates audit: a drowned with a trident stands still once its target is within 10 blocks and
/// was in sight for 5 ticks (`RangedAttackGoal.tick`, in both versions; only the frostbite's
/// goal keeps moving). The goal is the one `registerGoals` gave the mob.
#[test]
fn gates_a_trident_drowned_stops_in_range() {
    use crate::entity::ai::goal::target::gl_test_support::{add_mob, harness, night, set_target};
    use crate::entity::ai::{NavRequest, RecordingNavigator};
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut h = harness("drowned", Vec3::new(0.5, 64.0, 0.5));
        night(&mut h);
        let target = add_mob(&mut h, "villager", Vec3::new(6.5, 64.0, 0.5));
        set_target(&mut h, Some(EntityRef::Stored(target)));
        let trident = plank_items::ItemId::from_name("minecraft:trident").unwrap();
        let id = h.id;
        let drowned = mob_mut(&mut h.world, id);
        drowned
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, ItemStack::of(trident, 1));
        let mut goal = drowned
            .ai
            .as_deref()
            .unwrap()
            .goals
            .goals
            .iter()
            .find(|wrapped| wrapped.goal.java_name() == "DrownedTridentAttackGoal")
            .unwrap()
            .goal
            .clone();
        h.nav = RecordingNavigator::accepting();
        assert!(h.run(|cx| goal.can_use(cx)));
        h.run(|cx| goal.start(cx));
        for _ in 0..8 {
            h.run(|cx| goal.tick(cx));
        }
        h.nav.requests.last() == Some(&NavRequest::Stop)
    };
    let stopped = [GameVersion::V26_3, GameVersion::V26_4]
        .map(|version| game_data::with_version(version, run));
    assert_eq!(stopped, [true, true], "stopped in range (26.3, 26.4)");
}

#[test]
fn a_converted_creature_shows_its_name_at_once() {
    let mut world = MemoryWorld::new();
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
    let entity = world.context().entities.get_mut(zombie).unwrap();
    entity.base.custom_name = Some(Tag::String("Bob".into()));
    let new = with_cx(&mut world, zombie, |cx| {
        crate::entity::mob::convert::convert_to(cx, ty("drowned"), TransformReason::Drowned)
    })
    .expect("converted");
    let slot = crate::entity::data::index(ty("drowned"), "DATA_CUSTOM_NAME").unwrap();
    let drowned = world.context_ref().entities.get(new).unwrap();
    assert!(drowned.base.data.get(slot).is_some());
}
