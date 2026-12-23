//! NT's focused tests (`m11d_nt`): the nautilus and zombie nautilus codecs, synched values,
//! finalize draws, spawn rules, taming, saddle and armour, the dash, the air supply, the
//! brains and the oracle lines.

use std::fmt::Write as _;

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::zombie_nautilus::{
    DEFAULT_VARIANT, VARIANT_REGISTRY, WARM_VARIANT, ZombieNautilusData,
};
use super::*;
use crate::entity::EntityKind;
use crate::entity::data::DataValue;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::species::Species;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::memory::{MemoryPlayers, MemoryWorld};
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn item(name: &str) -> ItemId {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemId::from_name(name).unwrap()
}

fn facts(hand: ItemId) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = hand;
    facts
}

fn type_id(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn world_with(hand: ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.add_player(facts(hand));
    let id = world.add_mob("minecraft:nautilus", AT);
    (world, id)
}

fn nautilus_of(world: &MemoryWorld, id: i32) -> NautilusData {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Nautilus(data) => data.clone(),
            _ => panic!("not a nautilus"),
        },
        _ => panic!("not a mob"),
    }
}

fn zombie_variant(entity: &crate::entity::Entity) -> &'static str {
    match &entity.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::ZombieNautilus(data) => data.variant,
            _ => panic!("not a zombie nautilus"),
        },
        _ => panic!("not a mob"),
    }
}

fn run_interact(
    world: &mut MemoryWorld,
    players: &mut MemoryPlayers,
    id: i32,
    hand: Hand,
) -> InteractionResult {
    let mut cx = MobCtx { world, players, id };
    abstract_nautilus::interact(&mut cx, PLAYER, hand)
}

#[test]
fn m11d_nt_nautilus_codec_round_trips_the_tamable_base() {
    let mut data = NautilusData::default();
    let owner = [1, 2, 3, 4];
    data.load(
        &Compound::new()
            .with("Owner", plank_nbt::Tag::IntArray(owner.to_vec()))
            .with("Sitting", true),
    );
    assert!(data.base.tame.tame, "an owner tames it");
    assert!(data.base.tame.sitting);
    let mut out = Compound::new();
    data.save(&mut out);
    let keys: Vec<&str> = out.iter().map(|(key, _)| key).collect();
    assert_eq!(keys, ["Owner", "Sitting"], "the tamable base's key order");
    assert_eq!(KEYS, ["Owner", "Sitting"]);
}

#[test]
fn m11d_nt_zombie_nautilus_codec_writes_its_variant() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut data = ZombieNautilusData::default();
    assert_eq!(data.variant, DEFAULT_VARIANT);
    data.load(
        &Compound::new()
            .with("variant", "minecraft:warm")
            .with("Sitting", true),
    );
    assert_eq!(data.variant, WARM_VARIANT);
    assert!(data.base.tame.sitting);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.string("variant"), Some("minecraft:warm"));
    assert_eq!(
        super::super::zombie_nautilus::KEYS,
        ["Owner", "Sitting", "variant"]
    );
    // An unknown variant keeps the current one (the registry holder read).
    data.load(&Compound::new().with("variant", "minecraft:not_a_variant"));
    assert_eq!(data.variant, WARM_VARIANT);
}

#[test]
fn m11d_nt_sync_writes_the_dash_flags_and_variant() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let nautilus_type = type_id("nautilus");
    let flags = crate::entity::data::index(nautilus_type, "DATA_FLAGS_ID").unwrap();
    let dash = crate::entity::data::index(nautilus_type, "DASH").unwrap();
    let mut data = NautilusData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(nautilus_type, &data, &mut synched);
    assert_eq!(synched.get(flags), None, "the default flags stay unset");
    assert_eq!(synched.get(dash), None, "the default dash stays unset");
    data.base.tame.tame = true;
    data.base.tame.sitting = true;
    data.base.dash = true;
    sync_data(nautilus_type, &data, &mut synched);
    assert_eq!(synched.get(flags), Some(&DataValue::Byte(5)));
    assert_eq!(synched.get(dash), Some(&DataValue::Boolean(true)));

    let zombie_type = type_id("zombie_nautilus");
    let variant_slot = crate::entity::data::index(zombie_type, "DATA_VARIANT_ID").unwrap();
    let mut zombie = ZombieNautilusData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    super::super::zombie_nautilus::sync_data(zombie_type, &zombie, &mut synched);
    assert_eq!(
        synched.get(variant_slot),
        None,
        "the default variant stays unset"
    );
    zombie.variant = WARM_VARIANT;
    super::super::zombie_nautilus::sync_data(zombie_type, &zombie, &mut synched);
    let warm = plank_data::registry::synced_registry(VARIANT_REGISTRY)
        .unwrap()
        .id_of(WARM_VARIANT)
        .unwrap();
    assert_eq!(
        synched.get(variant_slot),
        Some(&DataValue::Encoded(super::super::cat::varint(warm)))
    );
}

#[test]
fn m11d_nt_nautilus_finalize_initialises_the_brain_memory() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let mut nautilus = spawn::create(&mut world, type_id("nautilus"), AT);
    let mut group = SpawnGroupData::default();
    spawn::finalize_spawn(
        &mut world,
        &mut nautilus,
        crate::hooks::SpawnReason::Natural,
        &mut group,
    );
    let EntityKind::Mob(mob) = &nautilus.kind else {
        panic!("not a mob")
    };
    let cooldown = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .and_then(|brain| {
            brain
                .memories
                .int(crate::entity::ai::brain::memory::MemoryId::AttackTargetCooldown)
        })
        .unwrap();
    assert!((2400..=3600).contains(&cooldown), "{cooldown}");
}

#[test]
fn m11d_nt_zombie_nautilus_finalize_picks_the_variant_from_the_biome() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap();
    world.fill_biome(plains);
    // A chunk must exist for the biome lookup to see the fill.
    world.put(
        BlockPos::new(8, 63, 8),
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
    );
    let mut zombie = spawn::create(&mut world, type_id("zombie_nautilus"), AT);
    let mut group = SpawnGroupData::default();
    spawn::finalize_spawn(
        &mut world,
        &mut zombie,
        crate::hooks::SpawnReason::Jockey,
        &mut group,
    );
    assert_eq!(zombie_variant(&zombie), DEFAULT_VARIANT);

    // The warm (coral) variant is gated on `#minecraft:spawns_coral_variant_zombie_nautilus`,
    // which names `minecraft:warm_ocean`. The tag ids and the synced registry ids are one
    // numbering, so the real warm ocean picks it through the production path.
    let warm_ocean = crate::environment::climate::biome_id("minecraft:warm_ocean").unwrap();
    world.fill_biome(warm_ocean);
    let mut zombie = spawn::create(&mut world, type_id("zombie_nautilus"), AT);
    let mut group = SpawnGroupData::default();
    spawn::finalize_spawn(
        &mut world,
        &mut zombie,
        crate::hooks::SpawnReason::Jockey,
        &mut group,
    );
    assert_eq!(zombie_variant(&zombie), WARM_VARIANT);

    // The picker itself, with the biome name the registry assigns to that id.
    let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let tagged = registry.entry(warm_ocean).unwrap();
    assert_eq!(tagged, "minecraft:warm_ocean");
    let picked = crate::entity::mob::variant::pick(
        VARIANT_REGISTRY,
        &crate::entity::mob::variant::VariantContext {
            biome: tagged,
            structure: None,
            moon_brightness: 0.0,
        },
        &mut LegacyRandom::new(1),
    );
    assert_eq!(picked, Some(WARM_VARIANT));
}

#[test]
fn m11d_nt_a_drowned_spawns_a_zombie_nautilus_jockey() {
    let mut found = false;
    for seed in 0..500 {
        let mut world = MemoryWorld::new();
        world.seed_randoms(seed, seed * 31 + 7, seed);
        let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap();
        world.fill_biome(plains);
        let mut drowned = spawn::create(&mut world, type_id("drowned"), AT);
        let mut group = SpawnGroupData::default();
        spawn::finalize_spawn(
            &mut world,
            &mut drowned,
            crate::hooks::SpawnReason::Natural,
            &mut group,
        );
        let Some(vehicle) = drowned.base.vehicle else {
            continue;
        };
        let Some(entity) = world.context_ref().entities.get(vehicle) else {
            continue;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            continue;
        };
        if !matches!(mob.species, Species::ZombieNautilus(_)) {
            // A chicken jockey took the vehicle slot; try another seed.
            continue;
        }
        assert!(
            entity.base.passenger_ids.contains(&drowned.base.id),
            "the drowned rides the nautilus"
        );
        found = true;
        break;
    }
    assert!(found, "a seed spawns the drowned's zombie nautilus jockey");
}

#[test]
fn m11d_nt_nautilus_spawn_rule_needs_water_and_the_depth_band() {
    let mut world = MemoryWorld::new();
    world.set_sea_level(63);
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
    world.put(plank_types::BlockPos::new(0, 49, 0), water);
    world.put(plank_types::BlockPos::new(0, 50, 0), water);
    world.put(plank_types::BlockPos::new(0, 51, 0), water);
    assert!(check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 50, 0)
    ));
    // Above sea level - 5.
    assert!(!check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 59, 0)
    ));
    // Below sea level - 25.
    assert!(!check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 37, 0)
    ));
    // No water above.
    world.put(plank_types::BlockPos::new(0, 51, 0), sand);
    assert!(!check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 50, 0)
    ));
}

#[test]
fn m11d_nt_pufferfish_tames_one_in_three() {
    let seed = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(3) == 0)
        .expect("a taming seed");
    let (mut world, id) = world_with(item("minecraft:pufferfish"));
    let mut players = MemoryPlayers::new();
    world.context().entity_random.set_seed(seed);
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let data = nautilus_of(&world, id);
    assert!(data.base.tame.tame);
    assert_eq!(
        data.base.tame.owner,
        Some(u128::from(PLAYER.cast_unsigned()))
    );
    let events: Vec<i8> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect();
    assert!(events.contains(&7), "hearts on success: {events:?}");
}

#[test]
fn m11d_nt_a_missed_tame_shows_the_smoke_event() {
    let seed = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(3) != 0)
        .expect("a missing seed");
    let (mut world, id) = world_with(item("minecraft:pufferfish"));
    let mut players = MemoryPlayers::new();
    world.context().entity_random.set_seed(seed);
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert!(!nautilus_of(&world, id).base.tame.tame);
    let events: Vec<i8> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect();
    assert!(events.contains(&6), "smoke on a miss: {events:?}");
}

#[test]
fn m11d_nt_saddle_and_armour_need_a_tamed_adult() {
    use plank_items::components::equippable::EquipmentSlot;

    let (mut world, id) = world_with(item("minecraft:saddle"));
    let mut players = MemoryPlayers::new();
    // Untamed: the saddle passes to the breeding core.
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_ne!(result, InteractionResult::Success(SwingSource::Client));
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|e| match &e.kind {
                EntityKind::Mob(mob) => mob.mob.equipment.get(EquipmentSlot::Saddle).is_empty(),
                _ => false,
            })
    );
    // Tamed: the saddle equips.
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Nautilus(data) = &mut mob.species
    {
        data.base.tame.tame = true;
    }
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(crate::entity::mob::saddle::is_saddled(
        match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => mob,
            _ => panic!("not a mob"),
        }
    ));
}

#[test]
fn m11d_nt_nautilus_armour_equips_in_the_body_slot() {
    use plank_items::components::equippable::EquipmentSlot;

    let (mut world, id) = world_with(item("minecraft:copper_nautilus_armor"));
    let mut players = MemoryPlayers::new();
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Nautilus(data) = &mut mob.species
    {
        data.base.tame.tame = true;
    }
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Body).item().name(),
        "minecraft:copper_nautilus_armor"
    );
}

/// A wild adult nautilus accepts only its taming items: cod neither heals it nor
/// puts it in love. A tame adult and a baby still take the whole `#nautilus_food`.
#[test]
fn m11d_nt_a_wild_adult_refuses_plain_nautilus_food() {
    let (mut world, id) = world_with(item("minecraft:cod"));
    let mut players = MemoryPlayers::new();
    // Full health first: no love from cod.
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Pass, "wild adult refuses cod");
    {
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            panic!("not a mob")
        };
        assert_eq!(
            mob.mob.ageable.map_or(-1, |ageable| ageable.in_love),
            0,
            "no love from cod"
        );
    }
    // Hurt: no heal either.
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.health = 5.0;
    }
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(
        result,
        InteractionResult::Pass,
        "wild adult refuses cod hurt"
    );
    {
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            panic!("not a mob")
        };
        assert_eq!(mob.living.health, 5.0, "cod did not heal the wild adult");
    }

    // Tame: cod puts it in love as before.
    let (mut world, id) = world_with(item("minecraft:cod"));
    let mut players = MemoryPlayers::new();
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Nautilus(data) = &mut mob.species
    {
        data.base.tame.tame = true;
        data.base
            .tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
    }
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    {
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            panic!("not a mob")
        };
        assert!(
            mob.mob.ageable.is_some_and(|ageable| ageable.in_love > 0),
            "the tame adult falls in love"
        );
    }
}

#[test]
fn m11d_nt_a_start_jump_sets_the_dash_and_its_cooldown() {
    use plank_items::components::equippable::EquipmentSlot;

    let (mut world, id) = world_with(item("minecraft:saddle"));
    let mut players = MemoryPlayers::new();
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.equipment.set(
            EquipmentSlot::Saddle,
            plank_items::ItemStack::of(item("minecraft:saddle"), 1),
        );
        if let Species::Nautilus(data) = &mut mob.species {
            data.base.tame.tame = true;
        }
    }
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    abstract_nautilus::handle_start_jump(&mut cx);
    assert!(
        cx.mob()
            .species
            .nautilus_base()
            .is_some_and(|base| base.dash)
    );
    // The dash itself is the client's: the server only holds the cooldown.
    assert_eq!(cx.base().motion, plank_types::Vec3::ZERO);
    assert_eq!(
        cx.mob().species.nautilus_base().unwrap().dash_cooldown,
        abstract_nautilus::DASH_COOLDOWN_TICKS
    );
}

#[test]
fn m11d_nt_the_air_supply_dries_out_on_land() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:nautilus", AT);
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.air = 12;
    }
    // In water: full air.
    abstract_nautilus::handle_air_supply(&mut world, id, 12, true);
    assert_eq!(
        world.context_ref().entities.get(id).unwrap().base.air,
        crate::living::state::MAX_AIR
    );
    // Out of water: one less than the pre-tick air, then the dry-out hurt.
    abstract_nautilus::handle_air_supply(&mut world, id, 12, false);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 11);
    let health = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    };
    abstract_nautilus::handle_air_supply(&mut world, id, -19, false);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 0);
    let hurt = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    };
    assert!(hurt < health, "the dry-out hurts: {hurt}");
}

#[test]
fn m11d_nt_brain_specs_have_the_oracle_sensors_and_activities() {
    use crate::entity::ai::brain::activity::Activity;
    use crate::entity::ai::brain::sensor::SensorKind;

    let spec = ai::brain_spec(type_id("nautilus"));
    assert_eq!(
        spec.sensors,
        [
            SensorKind::NearestLivingEntities,
            SensorKind::NearestAdult,
            SensorKind::NearestPlayers,
            SensorKind::HurtBy,
            SensorKind::NautilusTemptations,
        ]
    );
    assert_eq!(
        spec.activities
            .iter()
            .map(|activity| activity.activity)
            .collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle, Activity::Fight]
    );
    let zombie = ai::zombie_brain_spec(type_id("zombie_nautilus"));
    assert_eq!(
        zombie
            .activities
            .iter()
            .map(|activity| activity.activity)
            .collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle, Activity::Fight]
    );
}

#[test]
fn m11d_nt_sensor_list_and_delays_match_the_oracle() {
    // The oracle's `H dt_water nautilus 1 trace ... sensors=...` line: the five sensors in
    // list order with the delays drawn from the case's sseed (232).
    let names: Vec<&str> = ai::SENSORS.iter().map(|kind| kind.name()).collect();
    assert_eq!(
        names,
        [
            "nearest_living_entities",
            "nearest_adult",
            "nearest_players",
            "hurt_by",
            "nautilus_temptations",
        ]
    );
    let mut e = JavaRandom::new(232);
    let delays: Vec<i32> = ai::SENSORS
        .iter()
        .map(|kind| e.next_int(kind.scan_rate()))
        .collect();
    assert_eq!(delays, [6, 4, 14, 7, 16]);
}

/// The nautilus's `dt_water` trace matches the oracle from tick 0 up to tick 2; the first
/// divergence at tick 3 is a known difference (the stroll's target and path), recorded here
/// so a later fix fails this test and extends the range.
/// The M11d brain script (the `dt_water` fixture lives there, not in the M11a path scripts).
const D_BRAIN: &str = include_str!("../../../ai/testdata/d_brain.fx");

#[test]
fn m11d_nt_trace_matches_the_oracle_through_tick_2() {
    let expected = crate::entity::ai::oracle_d::trace_digest();
    let lines = crate::entity::mob::trace::run_case_in(&[D_BRAIN], "dt_water", 1);
    let mut first = None;
    for line in &lines {
        let fields: Vec<&str> = line.split(' ').collect();
        if fields.len() < 5 {
            continue;
        }
        let key = format!("{}:{}:{}:{}", fields[1], fields[2], fields[3], fields[4]);
        let Some(want) = expected.get(&key) else {
            continue;
        };
        if crate::entity::mob::tests::digest(line) != *want {
            first = Some(key);
            break;
        }
    }
    assert_eq!(
        first.as_deref(),
        Some("dt_water:nautilus:1:3"),
        "the matched prefix changed: extend the range when it grows"
    );
}

/// The `N` oracle line of mob type `path` (the navigation's properties).
fn navigation_line(path: &str) -> String {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    let id = type_id(path);
    let entity = spawn::create(&mut MemoryWorld::new(), id, AT);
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

#[test]
fn m11d_nt_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1).copied() != Some("nautilus") {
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
                    crate::hooks::SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if crate::entity::mob::tests::digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and 18 S lines of the nautilus");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The zombie nautilus's `A`, `N` and `S` lines hash to `mobdata_c1.digest` (its `P` lines use
/// the `STRUCTURE` reason, which Plank has no reason for yet).
#[test]
fn m11d_nt_zombie_nautilus_mobdata_lines_match_the_c1_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1).copied() != Some("zombie_nautilus") {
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
                    crate::hooks::SpawnReason::Natural,
                )
            }
            // `P`: the STRUCTURE reason is not modelled.
            _ => continue,
        };
        checked += 1;
        if crate::entity::mob::tests::digest(&line) != *hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and 18 S lines of the zombie nautilus");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_nt_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"]
                .split(',')
                .filter(|name| *name == "nautilus")
            {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let key = format!("R {} {idx} {name} {seed}", f.name);
                    let Some(hash) = expected.get(key.as_str()) else {
                        continue;
                    };
                    let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id =
                        crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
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
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule = check_type_rule(
                        &world,
                        type_id,
                        crate::hooks::SpawnReason::Natural,
                        pos,
                        &mut l,
                    );
                    let mob_rule =
                        check_mob_rule(&world, &entity, crate::hooks::SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        heightmap_name(heightmap_for(type_id, placement)),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    checked += 1;
                    if crate::entity::mob::tests::digest(&line) != *hash {
                        failures.push(line);
                    }
                }
            }
        }
    }
    // The committed script has three ds_ fixtures (the oracle ran sixteen), two seeds each.
    assert_eq!(checked, 6, "the nautilus R lines of the ds_ fixtures");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle level of a `ds_` fixture: the fixture built, its biome everywhere, sea level
/// -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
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
    world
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

/// The rider's Breath of the Nautilus is ambient, visible and icon-shown (`AbstractNautilus`
/// in both versions), so its particles are faint.
#[test]
fn the_rider_effect_is_ambient() {
    let (mut world, id) = world_with(item("minecraft:air"));
    let mut players = MemoryPlayers::new();
    players.add(facts(item("minecraft:air")));
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .passenger_ids = vec![PLAYER];
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        abstract_nautilus::apply_rider_effect(&mut cx);
    }
    let effect =
        u32::from(plank_data::effects::mob_effect_id("minecraft:breath_of_the_nautilus").unwrap());
    let state = &players.get(PLAYER).unwrap().state;
    let instance = state.effects.get(effect).expect("the rider has the effect");
    assert!(instance.ambient, "ambient");
    assert!(instance.visible, "visible");
    assert!(instance.show_icon, "show icon");
    assert_eq!(instance.duration, 60);
}

/// `ChargeAttack.dealDamageToTarget` runs the post-attack effects: Thorns on the victim hurts
/// the nautilus.
#[test]
fn a_charge_into_thorns_hurts_the_nautilus() {
    use crate::entity::ai::brain::behaviors::charge::ChargeAttack;
    use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
    use crate::entity::ai::test_support::Harness;
    use plank_items::components::equippable::EquipmentSlot;

    for thorns in [false, true] {
        let mut h = Harness::new("minecraft:nautilus", AT);
        let victim = h.world.add_mob("minecraft:zombie", AT);
        let enchantments: &[(&str, i32)] = if thorns { &[("thorns", 10)] } else { &[] };
        let chestplate = crate::loot::tests::tool("minecraft:diamond_chestplate", enchantments);
        let Some(EntityKind::Mob(mob)) = h
            .world
            .context()
            .entities
            .get_mut(victim)
            .map(|entity| &mut entity.kind)
        else {
            panic!("not a mob")
        };
        mob.mob.equipment.set(EquipmentSlot::Chest, chestplate);
        let mut memories = Memories::default();
        for memory in [MemoryId::AttackTarget, MemoryId::ChargeCooldownTicks] {
            memories.register(memory);
        }
        memories.set(
            MemoryId::AttackTarget,
            MemoryValue::Entity(crate::entity::EntityRef::Stored(victim)),
        );
        let mut charge = ChargeAttack::new(80, 1.0, 0.5, 12.0, 10.0, "");
        h.run(|cx| charge.tick(cx, &mut memories, 1));
        assert!(
            memories.has(MemoryId::ChargeCooldownTicks),
            "the charge hit"
        );
        let health = |id| match &h.world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => (mob.living.health, mob.living.max_health()),
            _ => panic!("not a mob"),
        };
        let (zombie, zombie_max) = health(victim);
        assert!(zombie < zombie_max, "the zombie was hurt");
        let (own, own_max) = health(h.id);
        assert_eq!(own < own_max, thorns, "thorns {thorns}: {own}");
    }
}
