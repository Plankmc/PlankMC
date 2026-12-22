//! HG's happy ghast tests: the codec, the synched flags, the baby dimensions, the harness and
//! the riders, the ridden input, the still timeout and the `mobdata_d` lines.

#![allow(clippy::unwrap_used, reason = "test data")]
#![allow(clippy::float_cmp, reason = "exact constants compared in tests")]

use plank_types::Vec3;

use super::*;
use crate::entity::EntityKind;
use crate::entity::mob::Mob;
use crate::entity::mob::tests::{a_line, digest, spawn_line};
use crate::entity::riding::RideInput;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(64.5, 64.0, 64.5);
const PLAYER: i32 = 900;

fn world_with_ghast() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let ghast = world.add_mob("minecraft:happy_ghast", AT);
    (world, ghast)
}

fn mob_in(world: &MemoryWorld, id: i32) -> &Mob {
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a mob");
    };
    mob
}

fn mob_in_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    mob
}

fn harness_item() -> plank_items::ItemId {
    plank_items::ItemId::from_name("minecraft:white_harness").unwrap()
}

/// `continuousHeal` uses the fast rate in the cloud layer too: a hurt ghast at the
/// overworld's cloud height heals one point at tick 20 in clear weather, where the slow rate
/// would wait 600 ticks.
#[test]
fn m11d_hg_heals_fast_in_the_cloud_layer() {
    use crate::entity::mob::MobCtx;
    use crate::entity::players::NoPlayers;

    let (mut world, id) = world_with_ghast();
    let max = mob_in(&world, id).living.max_health();
    {
        let mob = mob_in_mut(&mut world, id);
        mob.living.health = max - 1.0;
    }
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(64.5, 192.33, 64.5);
        entity.base.tick_count = 20;
    }
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    ai_step(&mut cx);
    assert_eq!(cx.mob().living.health, max, "fast heal in the clouds");

    // Below the cloud layer the same tick heals nothing.
    let (mut world, id) = world_with_ghast();
    let max = mob_in(&world, id).living.max_health();
    {
        let mob = mob_in_mut(&mut world, id);
        mob.living.health = max - 1.0;
    }
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(64.5, 64.0, 64.5);
        entity.base.tick_count = 20;
    }
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    ai_step(&mut cx);
    assert_eq!(cx.mob().living.health, max - 1.0, "slow heal below");
}

#[test]
fn m11d_hg_nbt_round_trips_the_still_timeout() {
    let nbt = plank_nbt::Compound::new().with("still_timeout", 7);
    let mut data = HappyGhastData::default();
    data.load(&nbt);
    assert_eq!(data.still_timeout, 7);
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("still_timeout"), Some(7));
    // Absent: 0, and the key is written back anyway (vanilla's putInt).
    let mut data = HappyGhastData::default();
    data.load(&plank_nbt::Compound::new());
    assert_eq!(data.still_timeout, 0);
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("still_timeout"), Some(0));
}

#[test]
fn m11d_hg_syncs_the_still_and_leash_holder_flags() {
    let (world, ghast) = world_with_ghast();
    let type_id = world
        .context_ref()
        .entities
        .get(ghast)
        .unwrap()
        .base
        .type_id;
    let mut data = HappyGhastData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    for name in ["IS_LEASH_HOLDER", "STAYS_STILL"] {
        assert_eq!(synched.get(index(type_id, name).unwrap()), None, "{name}");
    }
    data.leash_holder_time = 5;
    data.still_timeout = 3;
    sync_data(type_id, &data, &mut synched);
    for name in ["IS_LEASH_HOLDER", "STAYS_STILL"] {
        assert_eq!(
            synched.get(index(type_id, name).unwrap()),
            Some(&crate::entity::data::DataValue::Boolean(true)),
            "{name}"
        );
    }
}

#[test]
fn m11d_hg_baby_dimensions_are_the_type_scaled() {
    let type_id = crate::entity::types::type_id("minecraft:happy_ghast").unwrap();
    let species = Species::HappyGhast(HappyGhastData::default());
    let adult = crate::entity::mob::dimensions(type_id, &species, false);
    let baby = crate::entity::mob::dimensions(type_id, &species, true);
    assert_eq!(adult, (4.0, 4.0, 2.6));
    assert_eq!(baby.0, 4.0 * BABY_SCALE);
    assert_eq!(baby.1, 4.0 * BABY_SCALE);
    assert_eq!(baby.2, BABY_EYE_HEIGHT);
}

#[test]
fn m11d_hg_harness_equips_then_mounts() {
    let (mut world, ghast) = world_with_ghast();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(64.5, 64.0, 70.0));
    facts.hands[0] = harness_item();
    world.add_player(facts);
    let mut players = world.memory_players().clone();
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        let result = interact(&mut cx, PLAYER, Hand::Main);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        let body = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
        assert_eq!(body.item(), harness_item());
        assert_eq!(
            cx.mob().mob.drop_chances.get(EquipmentSlot::Body),
            2.0,
            "a guaranteed drop"
        );
    }
    // With the harness on, a right-click with an empty hand mounts the player.
    world.set_players(vec![PlayerFacts::standing(
        PLAYER,
        Vec3::new(64.5, 64.0, 70.0),
    )]);
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        let result = interact(&mut cx, PLAYER, Hand::Main);
        // The ride answers without the `Animal` super (`HappyGhast.mobInteract`
        // returns success after mounting); the dispatcher turns the no-super pass
        // into a plain `Pass` for the caller, so the hand keeps its item.
        assert_eq!(result, InteractionResult::PassNoSuper);
        assert_eq!(cx.players.vehicle(PLAYER), Some(ghast));
    }
}

#[test]
fn m11d_hg_takes_four_riders() {
    assert!(can_add_passenger(0));
    assert!(can_add_passenger(3));
    assert!(!can_add_passenger(4));
    let (mut world, ghast) = world_with_ghast();
    for id in [901, 902, 903, 904] {
        world.add_player(PlayerFacts::standing(
            id,
            Vec3::new(64.5 + f64::from(id), 64.0, 64.5),
        ));
    }
    let mut players = world.memory_players().clone();
    for id in [901, 902, 903, 904] {
        assert!(crate::entity::mount::mount_player(
            &mut world,
            &mut players,
            id,
            ghast
        ));
    }
    world.add_player(PlayerFacts::standing(999, AT));
    players.add(PlayerFacts::standing(999, AT));
    assert!(!crate::entity::mount::mount_player(
        &mut world,
        &mut players,
        999,
        ghast
    ));
    let entity = world.context_ref().entities.get(ghast).unwrap();
    let seats: Vec<Vec3> = (0..4)
        .map(|index| passenger_attachment(entity, index).unwrap())
        .collect();
    assert_eq!(seats[0], Vec3::new(0.0, 4.0, 1.7));
    assert_eq!(seats[1], Vec3::new(-1.7, 4.0, 0.0));
    assert_eq!(seats[2], Vec3::new(0.0, 4.0, -1.7));
    assert_eq!(seats[3], Vec3::new(1.7, 4.0, 0.0));
}

#[test]
fn m11d_hg_ridden_input_reads_the_look() {
    let (mut world, ghast) = world_with_ghast();
    if let Some(data) = data_mut(mob_in_mut(&mut world, ghast)) {
        data.rider_pitch = 30.0;
    }
    let input = RideInput {
        forward: true,
        jump: true,
        ..RideInput::default()
    };
    let mob = mob_in(&world, ghast);
    let driven = ridden_input(mob, input);
    let flying = mob.living.attributes.value("minecraft:flying_speed");
    let pitch = 30.0_f32 * (std::f32::consts::PI / 180.0);
    let factor = f64::from(RIDDEN_INPUT_SCALE) * flying;
    assert_eq!(driven.x, 0.0);
    assert!((driven.z - f64::from(crate::util::mth::cos(pitch)) * factor).abs() < 1e-9);
    assert!(
        (driven.y - f64::from(-crate::util::mth::sin(pitch) + 0.5) * factor).abs() < 1e-9,
        "{driven:?}"
    );
    // Sneak pushes down.
    let down = ridden_input(
        mob,
        RideInput {
            sneak: true,
            ..RideInput::default()
        },
    );
    assert!(down.y < 0.0);
}

#[test]
fn m11d_hg_ridden_travel_moves_along_the_look() {
    let (mut world, ghast) = world_with_ghast();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let mut players = world.memory_players().clone();
    players.get_mut(PLAYER).unwrap().yaw = 0.0;
    players.get_mut(PLAYER).unwrap().pitch = 0.0;
    let start = AT;
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        cx.mob_mut().mob.equipment.set(
            EquipmentSlot::Body,
            plank_items::ItemStack::of(harness_item(), 1),
        );
        assert!(crate::entity::mount::mount_player(
            cx.world, cx.players, PLAYER, ghast
        ));
        cx.players.set_ride_input(
            PLAYER,
            RideInput {
                forward: true,
                ..RideInput::default()
            },
        );
        let input = ridden_input(
            cx.mob(),
            RideInput {
                forward: true,
                ..RideInput::default()
            },
        );
        tick_ridden(&mut cx, PLAYER, input);
    }
    travel(&mut world, ghast);
    let end = world.context_ref().entities.get(ghast).unwrap().base.pos;
    assert!(
        end.z > start.z,
        "forward at yaw 0 goes +z: {start:?} -> {end:?}"
    );
    assert!(
        (end.x - start.x).abs() < 0.01,
        "no strafe: {start:?} -> {end:?}"
    );
}

#[test]
fn m11d_hg_unharnessed_ghast_is_not_ridden() {
    let (mut world, ghast) = world_with_ghast();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let mut players = world.memory_players().clone();
    {
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        // The mount link can exist without a harness (a summon or a plugin), but no player
        // controls it then.
        assert!(crate::entity::mount::mount_player(
            cx.world, cx.players, PLAYER, ghast
        ));
    }
    let drive = crate::entity::riding::ridden_drive(world.as_dyn(), &players, ghast);
    assert!(drive.is_none());
    let start = world.context_ref().entities.get(ghast).unwrap().base.pos;
    travel(&mut world, ghast);
    let end = world.context_ref().entities.get(ghast).unwrap().base.pos;
    assert_eq!(start, end, "no input, no motion");
}

#[test]
fn m11d_hg_hatched_ghastling_persists() {
    let (mut world, ghast) = world_with_ghast();
    let entity = world.context().entities.get_mut(ghast).unwrap();
    set_baby(entity);
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::HappyGhast(data) = &mut mob.species
    {
        data.still_timeout = 4;
    }
    let entity = world.context_ref().entities.get(ghast).unwrap().clone();
    let stored = crate::entity::nbt::encode(&entity).unwrap();
    assert_eq!(stored.int("still_timeout"), Some(4));
    let crate::entity::nbt::Decoded::Record(loaded) =
        crate::entity::nbt::decode_with(&stored, &mut JavaRandom::new(0))
    else {
        panic!("a happy ghast decodes into a record");
    };
    let EntityKind::Mob(mob) = &loaded.kind else {
        panic!("a mob");
    };
    assert_eq!(
        mob.species,
        Species::HappyGhast(HappyGhastData {
            still_timeout: 4,
            ..HappyGhastData::default()
        })
    );
    assert!(mob.is_baby());
    assert_eq!(
        mob.mob.ageable.unwrap().age,
        crate::entity::mob::breeding::BABY_START_AGE
    );
}

#[test]
fn m11d_hg_baby_brain_runs_the_idle_activity() {
    use crate::entity::ai::brain::activity::Activity;

    let (world, ghast) = world_with_ghast();
    let mob = mob_in(&world, ghast);
    let ai = mob.ai.as_deref().unwrap();
    let brain = ai.brain.as_deref().unwrap();
    assert!(brain.is_active(Activity::Core));
    assert!(brain.is_active(Activity::Idle));
    // The adult's goals are registered, the brain exists for the baby tick.
    assert_eq!(ai.goals.goals.len(), 3);
}
#[test]
fn m11d_hg_still_timeout_counts_down_after_the_grace() {
    let (mut world, ghast) = world_with_ghast();
    if let Some(data) = data_mut(mob_in_mut(&mut world, ghast)) {
        data.still_timeout = 10;
        data.was_baby = Some(false);
        data.passengers_seen = Some(0);
    }
    let mut players = world.memory_players().clone();
    for (time, expected) in [(30_i64, 10), (61, 9)] {
        world.set_game_time(time);
        #[allow(clippy::cast_possible_truncation, reason = "a small test tick")]
        let tick_count = time as i32;
        world
            .context()
            .entities
            .get_mut(ghast)
            .unwrap()
            .base
            .tick_count = tick_count;
        {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: ghast,
            };
            post_tick(&mut cx);
        }
        assert_eq!(
            data(mob_in(&world, ghast)).unwrap().still_timeout,
            expected,
            "at {time}"
        );
    }
}

#[test]
fn m11d_hg_player_above_forces_still() {
    let (mut world, ghast) = world_with_ghast();
    let top = world
        .context_ref()
        .entities
        .get(ghast)
        .map(|entity| entity.base.bounding_box()[4])
        .unwrap();
    world.add_player(PlayerFacts::standing(
        PLAYER,
        Vec3::new(64.5, top + 0.5, 64.5),
    ));
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: ghast,
    };
    post_tick(&mut cx);
    assert_eq!(data(cx.mob()).unwrap().still_timeout, MAX_STILL_TIMEOUT);
}

#[test]
fn m11d_hg_leash_distances_are_the_ghast_ones() {
    let (world, ghast) = world_with_ghast();
    let mob = mob_in(&world, ghast);
    assert_eq!(crate::entity::mob::leash::elastic_distance(mob), 10.0);
    assert_eq!(crate::entity::mob::leash::snap_distance(mob), 16.0);
    assert!(crate::entity::mob::leash::supports_quad_leash_as_holder(
        mob
    ));
}

#[test]
fn m11d_hg_shears_take_the_harness_off() {
    // Sneaking: the secondary use is active, so the generic equipment path refuses and the
    // harness stays (the happy ghast's own interaction passes).
    let (mut world, ghast) = world_with_ghast();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(64.5, 64.0, 70.0));
    facts.hands[0] = plank_items::ItemId::from_name("minecraft:shears").unwrap();
    facts.sneaking = true;
    world.add_player(facts);
    let mut players = world.memory_players().clone();
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        cx.mob_mut().mob.equipment.set(
            EquipmentSlot::Body,
            plank_items::ItemStack::of(harness_item(), 1),
        );
        let result = crate::entity::mob::kinds::interact(&mut cx, PLAYER, Hand::Main);
        assert_eq!(result, InteractionResult::Pass);
        assert_eq!(
            cx.mob().mob.equipment.get(EquipmentSlot::Body).item(),
            harness_item()
        );
    }
    assert!(
        !world
            .context_ref()
            .entities
            .iter()
            .any(|entity| matches!(entity.kind, EntityKind::Item(_))),
        "nothing dropped while sneaking"
    );

    // Not sneaking: the generic equipment path takes the harness off ahead of the ride and
    // drops it as an item entity.
    let (mut world, ghast) = world_with_ghast();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(64.5, 64.0, 70.0));
    facts.hands[0] = plank_items::ItemId::from_name("minecraft:shears").unwrap();
    world.add_player(facts);
    let mut players = world.memory_players().clone();
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        cx.mob_mut().mob.equipment.set(
            EquipmentSlot::Body,
            plank_items::ItemStack::of(harness_item(), 1),
        );
        let result = crate::entity::mob::kinds::interact(&mut cx, PLAYER, Hand::Main);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        assert!(cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty());
    }
    assert!(
        world
            .context_ref()
            .entities
            .iter()
            .any(|entity| matches!(entity.kind, EntityKind::Item(_)))
    );
}

#[test]
fn m11d_hg_quad_leash_holder_is_notified() {
    use crate::entity::EntityRef;

    let mut world = MemoryWorld::new();
    let ghast = world.add_mob("minecraft:happy_ghast", AT);
    let llama = world.add_mob("minecraft:llama", Vec3::new(64.5, 64.0, 66.5));
    assert!(crate::entity::mob::leash::set_leashed_to(
        &mut world,
        llama,
        EntityRef::Stored(ghast)
    ));
    let mut players = world.memory_players().clone();
    crate::entity::mob::leash::tick(&mut world, &mut players, llama, None);
    // The happy ghast is a quad-leash holder: it keeps the leash-holder flag for five ticks.
    assert_eq!(data(mob_in(&world, ghast)).unwrap().leash_holder_time, 5);
}

#[test]
fn m11d_hg_baby_flies() {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::navigation::NavKind;

    let (mut world, ghast) = world_with_ghast();
    let entity = world.context().entities.get_mut(ghast).unwrap();
    set_baby(entity);
    let mob = mob_in(&world, ghast);
    let ai = mob.ai.as_ref().unwrap();
    let nav = &ai.navigation;
    assert_eq!(nav.kind, NavKind::Fly, "BabyFlyingPathNavigation");
    assert!(nav.can_float());
    assert!(!nav.can_open_doors());
    assert!(nav.can_pass_doors());
    assert!(ai.goals.goals.is_empty(), "a baby has no goals");
}

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

/// The happy ghast's `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_hg_mobdata_lines_match_the_oracle() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"happy_ghast") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => navigation_line(path),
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
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and 18 S lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle `N` line of a mob: its navigation's kind, evaluator, doors, float and the
/// maluses that differ from the type defaults.
fn navigation_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;

    let type_id = crate::entity::types::type_id(&format!("minecraft:{path}")).unwrap();
    let entity = crate::entity::mob::spawn::create(&mut MemoryWorld::new(), type_id, AT);
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let nav = &mob.ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {path} nav={} eval={} doors={}/{} float={} malus:",
        nav.kind.java_name(),
        nav.evaluator_name(),
        nav.can_open_doors(),
        nav.can_pass_doors(),
        nav.can_float(),
    );
    for path_type in PathType::ALL {
        let value = nav.maluses().get(path_type);
        if value.to_bits() != path_type.default_malus().to_bits() {
            let _ = write!(line, " {}={:x}", path_type.java_name(), value.to_bits());
        }
    }
    line
}

// =============================================================================================
// The spawn_d R lines
// =============================================================================================

/// The `ds_` fixtures of the M11d spawn oracle.
const SPAWN_D_SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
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

/// The oracle level of a `ds_` fixture (the bee's setup): the fixture built, its biome
/// everywhere, sea level -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    use crate::entity::ai::path::fixture;
    use crate::world::BlockWorld;
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = plank_types::BlockPos::new(x, 0, z);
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
    let _ = fixture::ORIGIN;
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
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::world::BlockWorld;
    let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
    let type_id = ty(name);
    let entity = crate::entity::mob::spawn::create(
        world,
        type_id,
        Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ),
    );
    world.context().random = crate::loot::random::LegacyRandom::new(seed);
    world.context().entity_random = crate::util::java_random::JavaRandom::new(seed + 1000);
    let placement = placement_for(type_id);
    let position = check_position(world, type_id, placement, pos);
    let mut l = std::mem::replace(
        &mut world.context().random,
        crate::loot::random::LegacyRandom::new(0),
    );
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

/// The happy ghast's `R` placement lines in every `ds_` fixture hash to `spawn_d.digest`.
#[test]
fn m11d_hg_spawn_placement_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    let expected = crate::entity::ai::oracle_d::spawn_digest();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SPAWN_D_SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            if !options["types"]
                .split(',')
                .any(|name| name == "happy_ghast")
            {
                continue;
            }
            for seed in options["seeds"].split(',') {
                let seed: i64 = seed.parse().unwrap();
                let line = r_line(&mut world, (&f.name, idx), "happy_ghast", seed, cell);
                let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                checked += 1;
                if expected.get(&key) != Some(&digest(&line)) {
                    failures.push(format!("{key}\n  {line}"));
                }
            }
        }
    }
    assert!(checked >= 6, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// =============================================================================================
// The dt_brain canuse lines
// =============================================================================================

/// The happy ghast `canuse` case's `U` lines, hashed like the trace digest: every goal of the
/// selector, the mob random reset to the case seed before each `canUse`, the next int printed.
#[test]
fn m11d_hg_canuse_lines_match_the_oracle() {
    const DT_BRAIN: &str = include_str!("../../../ai/testdata/d_brain.fx");
    let expected = crate::entity::ai::oracle_d::trace_digest();
    let actual = canuse_lines(DT_BRAIN, "dt_brain", 8);
    let mut matched = 0;
    let mut failures = Vec::new();
    for line in &actual {
        let fields: Vec<&str> = line.splitn(7, ' ').collect();
        let ["U", fx, mob, case, label, priority, rest] = fields.as_slice() else {
            continue;
        };
        let goal = rest.split(' ').next().unwrap_or("");
        let priority = priority.strip_prefix("p=").unwrap_or(priority);
        let key = format!("{fx}:{mob}:{case}:U:{label}:{priority}:{goal}#1");
        match expected.get(&key) {
            Some(want) if *want == digest(line) => matched += 1,
            Some(want) => failures.push(format!(
                "{key}\n  plank:  {line} ({})\n  oracle: {want}",
                digest(line)
            )),
            None => failures.push(format!("{key}\n  plank:  {line}\n  oracle: (missing key)")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(matched, 3, "three happy ghast U lines");
}

/// The `U` lines of the `canuse` case `idx` of fixture `fx`, in the oracle's order (both
/// selectors, priorities ascending within each).
#[allow(
    clippy::too_many_lines,
    reason = "the fixture replay and the U-line formatting"
)]
fn canuse_lines(script: &str, fx: &str, idx: usize) -> Vec<String> {
    use crate::entity::ai::path::fixture::{self, Bench, ORIGIN};
    use crate::entity::players::NoPlayers;

    // Build the fixture (the oracle's work area) with the shared level accounting.
    let mut bench = Bench::new();
    let mut world = None;
    let mut elapsed = 0_i64;
    let mut created = 0_u32;
    for f in fixture::parse(script) {
        bench.build(&f);
        if f.name == fx {
            let cases = f
                .cases
                .iter()
                .filter(|c| c[1] == "trace" || c[1] == "canuse");
            for case in cases.take(idx) {
                let options = fixture::options(case, 4);
                if case[1] == "trace" {
                    elapsed += options
                        .get("ticks")
                        .map_or(60, |t| t.parse::<i64>().unwrap());
                }
                created += 1 + u32::from(options.contains_key("target"));
            }
            world = Some(std::mem::take(&mut bench.world));
            break;
        }
        for case in f
            .cases
            .iter()
            .filter(|c| c[1] == "trace" || c[1] == "canuse")
        {
            let options = fixture::options(case, 4);
            if case[1] == "trace" {
                elapsed += options
                    .get("ticks")
                    .map_or(60, |t| t.parse::<i64>().unwrap());
            }
            created += 1 + u32::from(options.contains_key("target"));
        }
    }
    let mut world = world.expect("the fixture");
    world.set_game_time(11 + elapsed);
    for _ in 0..created {
        world.context_ref().entity_ids.next();
    }
    let f = fixture::parse(script)
        .into_iter()
        .find(|f| f.name == fx)
        .unwrap();
    let case = f
        .cases
        .iter()
        .filter(|c| c[1] == "trace" || c[1] == "canuse")
        .nth(idx)
        .unwrap();
    let options = fixture::options(case, 4);
    let seed: i64 = options.get("seed").map_or(0, |s| s.parse().unwrap());
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    world.context().environment.sky_darken = 11;
    let (x, y, z) = fixture::ints(&case[3]);
    let pos = Vec3::new(
        f64::from(ORIGIN.x + x) + 0.5,
        f64::from(ORIGIN.y + y),
        f64::from(ORIGIN.z + z) + 0.5,
    );
    let type_id = crate::entity::types::type_id("minecraft:happy_ghast").unwrap();
    let mut entity = crate::entity::mob::spawn::create(&mut world, type_id, pos);
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.old_head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
        mob.mob.body.old_body_yaw = 0.0;
        mob.mob.persistence_required = true;
    }
    crate::entity::mob::spawn::sync_data(&mut entity);
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    crate::entity::mob::spawn::on_added(&mut world, id);
    let mut players = NoPlayers;
    let mut lines = Vec::new();
    let mut ai = world
        .context()
        .entities
        .get_mut(id)
        .and_then(|e| match &mut e.kind {
            EntityKind::Mob(mob) => mob.ai.take(),
            _ => None,
        })
        .unwrap_or_default();
    {
        let (goals, targets, _brain, parts) = ai.split();
        for (label, selector) in [("goal", goals), ("target", targets)] {
            for wrapped in &mut selector.goals {
                world.context().entity_random.set_seed(seed);
                let mut mob_cx = crate::entity::mob::MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id,
                };
                let mut ai_cx = crate::entity::ai::AiCx {
                    mob: &mut mob_cx,
                    nav: &mut *parts.navigation,
                    moves: &mut *parts.moves,
                    look: &mut *parts.look,
                    jump: &mut *parts.jump,
                    sensing: &mut *parts.sensing,
                };
                let can = wrapped.goal.can_use(&mut ai_cx);
                let next = ai_cx.mob.world.context().entity_random.next_int_unbounded();
                lines.push(format!(
                    "U {fx} happy_ghast {idx} {label} p={} {} flags={} canUse={} next={:x}",
                    wrapped.priority,
                    wrapped.goal.java_name(),
                    flags_text(wrapped.goal.flags()),
                    can,
                    next
                ));
            }
        }
    }
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.ai = Some(ai);
    }
    lines
}

/// The oracle's `[MOVE, LOOK]` flag text.
fn flags_text(flags: crate::entity::ai::goal::Flags) -> String {
    use crate::entity::ai::goal::{JUMP, LOOK, MOVE, TARGET};
    let mut names = Vec::new();
    if flags & MOVE != 0 {
        names.push("MOVE");
    }
    if flags & LOOK != 0 {
        names.push("LOOK");
    }
    if flags & JUMP != 0 {
        names.push("JUMP");
    }
    if flags & TARGET != 0 {
        names.push("TARGET");
    }
    format!("[{}]", names.join(", "))
}
/// The `dt_brain` happy ghast trace against the oracle's `T` lines: every tick of the matched
/// prefix is identical and the first divergence is not before the prefix.
#[test]
fn m11d_hg_brain_trace_prefix_matches_the_oracle() {
    const FX: &str = include_str!("../../../ai/testdata/d_brain.fx");
    // The prefix observed when this test was written; the first divergence is printed below.
    // Ticks 0..3 match exactly (the -0.0 yaw of the look control included). At tick 4 the
    // random-float goal restarts in Plank while the oracle's stopped: the move control's
    // operation differs after the third tick (a `canReach` answer, see the research note).
    let matched_prefix: usize = 4;
    let expected = crate::entity::ai::oracle_d::trace_digest();
    let actual = crate::entity::mob::trace::run_case_in(&[FX], "dt_brain", 2);
    assert_eq!(actual.len(), 121, "120 ticks and the initial line");
    let first = actual.iter().enumerate().find(|(tick, line)| {
        expected.get(&format!("dt_brain:happy_ghast:2:{tick}")) != Some(&digest(line))
    });
    let matched = first.map_or(121, |(tick, _)| tick);
    let plank = first.map_or_default(|(_, line)| line.clone());
    assert!(
        matched >= matched_prefix,
        "dt_brain:happy_ghast:2: first divergence at tick {matched}, expected the {matched_prefix}-tick prefix\n  plank: {plank}"
    );
}
