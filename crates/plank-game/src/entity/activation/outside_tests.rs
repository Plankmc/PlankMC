//! What entities outside the activation range do, through the level's entity tick.

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::ai::brain::activity::Activity as BrainActivity;
use super::super::ai::brain::memory::{MemoryId, MemoryValue};
use super::super::mob::Mob;
use super::super::mob::species::Species;
use super::super::players::NoPlayers;
use super::super::{Entity, EntityKind, add_fresh_entity, tick_entities, tick_ridden_entities};
use super::DEFAULT_SIMULATION_DISTANCE;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Environment, PlayerFacts};

/// The server tick the villagers and animals were last inside an activation box.
const LEFT: i64 = 1000;
/// The game time of that tick.
const NOW: i64 = 24_000;
/// The player's x: 48 blocks from the entities, past their 32.
const PLAYER_X: f64 = 48.5;

fn state_of(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

/// A stone floor at y 63 around the origin, a player 48 blocks away, work hours.
fn level() -> MemoryWorld {
    level_with_player(PLAYER_X)
}

/// [`level`] with the player at `x`.
fn level_with_player(x: f64) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -16..=16 {
        for z in -16..=16 {
            world.put(BlockPos::new(x, 63, z), state_of("minecraft:stone"));
        }
    }
    world.set_game_time(NOW);
    world.set_environment(Environment {
        difficulty: 2,
        day_time: 2000,
        ..Environment::default()
    });
    world.add_player(PlayerFacts::standing(9000, Vec3::new(x, 64.0, 0.5)));
    world.context().entities.activation.set_server_tick(LEFT);
    world
}

fn entity(world: &mut MemoryWorld, id: i32) -> &mut Entity {
    world.context().entities.get_mut(id).unwrap()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut entity(world, id).kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// An old entity at rest that was inside an activation box at [`LEFT`].
fn outside(world: &mut MemoryWorld, id: i32) {
    let base = &mut entity(world, id).base;
    base.tick_count = 1000;
    base.on_ground = true;
    let (type_id, aabb) = (base.type_id, entity(world, id).bounding_box());
    let near = [aabb];
    world.context().entities.activation.activate(
        &near,
        &[(id, type_id, aabb)],
        DEFAULT_SIMULATION_DISTANCE,
        384,
    );
}

fn add_outside(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
    let id = world.add_mob(name, pos);
    outside(world, id);
    id
}

/// Runs `ticks` server ticks from the server tick the level is at.
fn run(world: &mut MemoryWorld, ticks: i64) {
    for _ in 0..ticks {
        let server = world.context_ref().entities.activation.server_tick() + 1;
        world.context().entities.activation.set_server_tick(server);
        world.set_game_time(NOW + server - LEFT);
        tick_entities(world, &mut NoPlayers);
    }
}

/// Moves the server tick between two immunity checks: the first check of an entity that left
/// its box at [`LEFT`] is at `LEFT + 1`, the next one at `LEFT + 21`.
fn between_checks(world: &mut MemoryWorld) {
    world
        .context()
        .entities
        .activation
        .set_server_tick(LEFT + 5);
}

/// The ticks of immunity the check of server tick `at` granted.
fn granted(world: &mut MemoryWorld, id: i32, at: i64) -> i64 {
    let done = world.context_ref().entities.activation.server_tick();
    run(world, at - done);
    let activated = world
        .context_ref()
        .entities
        .activation
        .entity(id)
        .activated_tick;
    if activated < at { -1 } else { activated - at }
}

fn set_memory(world: &mut MemoryWorld, id: i32, memory: MemoryId, value: MemoryValue, ttl: i64) {
    let brain = mob(world, id).ai.as_mut().unwrap().brain.as_mut().unwrap();
    brain.memories.set_with_expiry(memory, value, ttl);
}

fn job_site(world: &mut MemoryWorld, id: i32, pos: BlockPos) {
    let farmer =
        crate::entity::mob::kinds::villager::data::profession_id("minecraft:farmer").unwrap();
    world.put(pos, state_of("minecraft:composter"));
    let Species::Villager(state) = &mut mob(world, id).species else {
        panic!("a villager");
    };
    state.data = state.data.with_profession(farmer);
    let dimension = "minecraft:overworld".to_owned();
    set_memory(
        world,
        id,
        MemoryId::JobSite,
        MemoryValue::GlobalPos { dimension, pos },
        i64::MAX,
    );
}

/// Paper marks the active entities and refills the wake-up budgets on every server tick, a
/// frozen one too.
#[test]
fn a_frozen_game_still_refreshes_the_activation_boxes() {
    let mut world = level_with_player(8.5);
    let id = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
    world
        .context()
        .entities
        .activation
        .set_server_tick(LEFT + 7);
    tick_ridden_entities(&mut world, &mut NoPlayers, &[]);
    let activation = &world.context_ref().entities.activation;
    assert_eq!(activation.entity(id).activated_tick, LEFT + 7);
    assert_eq!(activation.wakeups(), [1; 4]);
}

#[test]
fn a_villager_outside_the_range_thinks_every_tick() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    set_memory(
        &mut world,
        id,
        MemoryId::GolemDetectedRecently,
        MemoryValue::Bool(true),
        600,
    );
    let Species::Villager(state) = &mut mob(&mut world, id).species else {
        panic!("a villager");
    };
    state.unhappy_counter = 40;
    run(&mut world, 100);
    let villager = mob(&mut world, id);
    let Species::Villager(state) = &villager.species else {
        panic!("a villager");
    };
    assert_eq!(state.unhappy_counter, 0, "the head shake");
    let brain = villager.ai.as_ref().unwrap().brain.as_ref().unwrap();
    assert_eq!(
        brain.memories.ttl(MemoryId::GolemDetectedRecently),
        Some(500),
        "one brain tick each server tick"
    );
}

#[test]
fn scared_villagers_outside_the_range_call_an_iron_golem() {
    let mut world = level();
    // A 5 x 5 pen, so that nobody flees out of the zombie's sight.
    for i in -1..=5 {
        for y in 64..=65 {
            for (x, z) in [(i, -1), (i, 5), (-1, i), (5, i)] {
                world.put(BlockPos::new(x, y, z), state_of("minecraft:stone"));
            }
        }
    }
    let ids: Vec<i32> = [(0.5, 0.5), (1.5, 0.5), (0.5, 1.5)]
        .into_iter()
        .map(|(x, z)| {
            let id = add_outside(&mut world, "minecraft:villager", Vec3::new(x, 64.0, z));
            set_memory(
                &mut world,
                id,
                MemoryId::LastSlept,
                MemoryValue::Long(NOW),
                i64::MAX,
            );
            id
        })
        .collect();
    let zombie = add_outside(&mut world, "minecraft:zombie", Vec3::new(4.5, 64.0, 4.5));
    mob(&mut world, zombie).mob.no_ai = true;
    run(&mut world, 600);
    let golem = crate::entity::types::type_id("minecraft:iron_golem").unwrap();
    let store = &world.context_ref().entities;
    let golems = store
        .tick_list()
        .iter()
        .filter(|id| store.get(**id).is_some_and(|e| e.base.type_id == golem))
        .count();
    assert!(golems >= 1, "{ids:?}");
}

#[test]
fn a_farmer_outside_the_range_harvests_ripe_wheat_beside_it() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    job_site(&mut world, id, BlockPos::new(-1, 64, 0));
    let wheat = plank_data::blocks::block("minecraft:wheat")
        .unwrap()
        .state_with(&[("age", "7")])
        .unwrap();
    let crop = BlockPos::new(1, 64, 0);
    world.put(BlockPos::new(1, 63, 0), state_of("minecraft:farmland"));
    world.put(crop, wheat);
    run(&mut world, 600);
    assert_ne!(world.state(crop), wheat);
}

#[test]
fn a_villager_in_panic_is_immune_for_100_ticks() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let brain = mob(&mut world, id)
        .ai
        .as_mut()
        .unwrap()
        .brain
        .as_mut()
        .unwrap();
    brain.set_active_activity_if_possible(BrainActivity::Panic);
    assert_eq!(granted(&mut world, id, LEFT + 1), 100);
}

#[test]
fn a_working_villager_wakes_for_20_ticks_after_100_outside() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    job_site(&mut world, id, BlockPos::new(-1, 64, 0));
    let brain = mob(&mut world, id)
        .ai
        .as_mut()
        .unwrap()
        .brain
        .as_mut()
        .unwrap();
    brain.set_active_activity_if_possible(BrainActivity::Work);
    assert_eq!(granted(&mut world, id, LEFT + 81), -1);
    assert_eq!(granted(&mut world, id, LEFT + 101), 20);
}

#[test]
fn an_angry_bee_is_immune_for_20_ticks() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:bee", Vec3::new(0.5, 64.0, 0.5));
    let Species::Bee(bee) = &mut mob(&mut world, id).species else {
        panic!("a bee");
    };
    bee.anger.end_time = NOW + 500;
    assert_eq!(granted(&mut world, id, LEFT + 1), 20);
}

#[test]
fn a_llama_in_a_caravan_is_immune_for_a_tick() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:llama", Vec3::new(0.5, 64.0, 0.5));
    let llama = crate::entity::mob::kinds::llama::llama_of_mut(mob(&mut world, id)).unwrap();
    llama.caravan_head = Some(77);
    assert_eq!(granted(&mut world, id, LEFT + 1), 1);
}

#[test]
fn a_sheared_sheep_is_immune_for_a_tick() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:sheep", Vec3::new(0.5, 64.0, 0.5));
    let Species::Sheep(sheep) = &mut mob(&mut world, id).species else {
        panic!("a sheep");
    };
    sheep.sheared = true;
    assert_eq!(granted(&mut world, id, LEFT + 1), 1);
}

/// `getTarget` of a frog is its brain's attack target.
#[test]
fn a_frog_with_an_attack_target_is_immune_for_20_ticks() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:frog", Vec3::new(0.5, 64.0, 0.5));
    let prey = world.add_mob("minecraft:slime", Vec3::new(1.5, 64.0, 0.5));
    set_memory(
        &mut world,
        id,
        MemoryId::AttackTarget,
        MemoryValue::Entity(crate::entity::EntityRef::Stored(prey)),
        i64::MAX,
    );
    assert_eq!(granted(&mut world, id, LEFT + 1), 20);
}

/// Only an `Animal`'s youth counts: a young dolphin is an `AgeableMob`, not an `Animal`.
#[test]
fn a_young_dolphin_is_no_young_animal() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:dolphin", Vec3::new(0.5, 64.0, 0.5));
    mob(&mut world, id).mob.ageable.as_mut().unwrap().age = -24000;
    assert_eq!(granted(&mut world, id, LEFT + 1), -1);
}

/// A cow whose floor is gone while it is outside the range still believes it stands: its
/// temporarily active ticks do not move it.
#[test]
fn a_temporarily_active_mob_does_not_move() {
    let mut world = level();
    let id = add_outside(&mut world, "minecraft:cow", Vec3::new(0.5, 70.0, 0.5));
    run(&mut world, 100);
    assert_eq!(
        entity(&mut world, id).base.pos.y.to_bits(),
        70.0_f64.to_bits()
    );
}

#[test]
fn a_mob_in_a_portal_or_on_a_players_leash_is_active() {
    let mut world = level();
    let [idle, travelling, led] =
        [0.5, 2.5, 4.5].map(|x| add_outside(&mut world, "minecraft:cow", Vec3::new(x, 64.0, 0.5)));
    let mut process = crate::fire::portal::process::PortalProcess::new(
        crate::fire::portal::process::PortalKind::Nether,
        BlockPos::new(0, 64, 0),
    );
    process.time = 10;
    entity(&mut world, travelling).base.portal = Some(process);
    let uuid = world.players()[0].uuid;
    mob(&mut world, led).mob.leash = Some(crate::entity::leash::LeashData::new(
        crate::entity::leash::Holder::Entity(uuid),
    ));
    // Between two immunity checks.
    world
        .context()
        .entities
        .activation
        .set_server_tick(LEFT + 5);
    let active =
        [idle, travelling, led].map(|id| crate::entity::activation::is_active(&mut world, id));
    assert_eq!(active, [false, true, true]);
}

#[test]
fn an_armor_stand_outside_the_range_does_not_fall() {
    let mut world = level();
    let stand = Compound::new().with("id", "minecraft:armor_stand").with(
        "Pos",
        plank_nbt::Tag::List(
            [0.5_f64, 70.0, 0.5]
                .into_iter()
                .map(plank_nbt::Tag::Double)
                .collect::<Vec<_>>(),
        ),
    );
    let crate::entity::nbt::Decoded::Record(record) = crate::entity::nbt::decode(&stand) else {
        panic!("a stand record");
    };
    let mut record = record;
    record.base.id = world.context_ref().entity_ids.next();
    let id = add_fresh_entity(&mut world, *record);
    outside(&mut world, id);
    run(&mut world, 100);
    assert_eq!(
        entity(&mut world, id).base.pos.y.to_bits(),
        70.0_f64.to_bits()
    );
}

/// An expired cloud goes although no full tick of it runs.
#[test]
fn an_area_effect_cloud_expires_outside_the_range() {
    let mut world = level();
    let cloud = Compound::new()
        .with("id", "minecraft:area_effect_cloud")
        .with("Duration", 100_i32)
        .with(
            "Pos",
            plank_nbt::Tag::List(
                [0.5_f64, 64.0, 0.5]
                    .into_iter()
                    .map(plank_nbt::Tag::Double)
                    .collect::<Vec<_>>(),
            ),
        );
    let crate::entity::nbt::Decoded::Record(record) = crate::entity::nbt::decode(&cloud) else {
        panic!("a cloud record");
    };
    let mut record = record;
    record.base.id = world.context_ref().entity_ids.next();
    let id = add_fresh_entity(&mut world, *record);
    outside(&mut world, id);
    // Five ticks after leaving, the first immunity check is 15 ticks away.
    world
        .context()
        .entities
        .activation
        .set_server_tick(LEFT + 5);
    run(&mut world, 1);
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .is_none_or(|e| !e.base.is_alive())
    );
}

/// Fluids push neither an axolotl nor a frog.
#[test]
fn axolotls_and_frogs_are_not_pushed_by_fluids() {
    for name in ["minecraft:axolotl", "minecraft:frog"] {
        let type_id = crate::entity::types::type_id(name).unwrap();
        assert!(!Species::for_type(type_id).is_pushed_by_fluid(), "{name}");
    }
}

// Projectiles and passengers.

fn pos_tag(pos: Vec3) -> plank_nbt::Tag {
    plank_nbt::Tag::List(
        [pos.x, pos.y, pos.z]
            .into_iter()
            .map(plank_nbt::Tag::Double)
            .collect::<Vec<_>>(),
    )
}

/// Adds the record stored as `compound` at `pos`.
fn add_record(world: &mut MemoryWorld, compound: Compound, pos: Vec3) -> i32 {
    let compound = compound.with("Pos", pos_tag(pos));
    let crate::entity::nbt::Decoded::Record(record) = crate::entity::nbt::decode(&compound) else {
        panic!("a record: {compound:?}");
    };
    let mut record = record;
    record.base.id = world.context_ref().entity_ids.next();
    add_fresh_entity(world, *record)
}

fn add(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
    add_record(world, Compound::new().with("id", name), pos)
}

/// A projectile of `name` flying east, old, inside an activation box at [`LEFT`] only.
fn flying(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
    let id = add(world, name, pos);
    outside(world, id);
    let base = &mut entity(world, id).base;
    base.on_ground = false;
    base.motion = Vec3::new(0.3, 0.1, 0.0);
    id
}

/// An arrow of `name` resting on the floor, stuck in it or not.
fn resting_arrow(world: &mut MemoryWorld, name: &str, stuck: bool) -> i32 {
    let compound = Compound::new()
        .with("id", name)
        .with("inGround", stuck)
        .with("life", 0_i16);
    let id = add_record(world, compound, Vec3::new(0.5, 64.0, 0.5));
    outside(world, id);
    id
}

fn position(world: &mut MemoryWorld, id: i32) -> Vec3 {
    entity(world, id).base.pos
}

fn arrow_life(world: &mut MemoryWorld, id: i32) -> i32 {
    let EntityKind::Projectile(projectile) = &entity(world, id).kind else {
        panic!("a projectile");
    };
    projectile.kind.arrow().unwrap().life
}

const THROTTLED: [&str; 4] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:llama_spit",
    "minecraft:shulker_bullet",
];

#[test]
fn a_flying_projectile_outside_the_range_waits_for_its_immunity_check() {
    for name in THROTTLED {
        let mut world = level();
        let start = Vec3::new(0.5, 100.0, 0.5);
        let id = flying(&mut world, name, start);
        between_checks(&mut world);
        run(&mut world, 15);
        assert_eq!(position(&mut world, id), start, "{name}");
        // Airborne: active for 100 ticks.
        assert_eq!(granted(&mut world, id, LEFT + 21), 100, "{name}");
        assert_ne!(position(&mut world, id), start, "{name}");
    }
}

/// `checkDespawn` does not wait for the activation range.
#[test]
fn a_shulker_bullet_outside_the_range_goes_in_peaceful() {
    let mut world = level();
    let id = flying(
        &mut world,
        "minecraft:shulker_bullet",
        Vec3::new(0.5, 100.0, 0.5),
    );
    world.context().environment.difficulty = 0;
    run(&mut world, 1);
    assert!(world.context_ref().entities.get(id).is_none());
}

#[test]
fn throwables_fireballs_rockets_and_tridents_always_tick() {
    for name in [
        "minecraft:snowball",
        "minecraft:ender_pearl",
        "minecraft:trident",
        "minecraft:small_fireball",
        "minecraft:wind_charge",
        "minecraft:wither_skull",
    ] {
        assert!(
            super::always_active(crate::entity::types::type_id(name).unwrap()),
            "{name}"
        );
    }
    let mut world = level();
    let start = Vec3::new(0.5, 100.0, 0.5);
    let ids =
        ["minecraft:snowball", "minecraft:trident"].map(|name| flying(&mut world, name, start));
    run(&mut world, 1);
    for id in ids {
        assert_ne!(position(&mut world, id), start);
    }
}

#[test]
fn a_young_projectile_outside_the_range_ticks() {
    let mut world = level();
    let start = Vec3::new(0.5, 100.0, 0.5);
    let id = flying(&mut world, "minecraft:arrow", start);
    entity(&mut world, id).base.tick_count = 100;
    run(&mut world, 1);
    assert_ne!(position(&mut world, id), start);
}

/// The player's box reaches 16 blocks past itself: to x 32.2.
#[test]
fn a_projectile_is_active_within_the_misc_range() {
    let mut world = level();
    let near = Vec3::new(32.5, 100.0, 0.5);
    let far = Vec3::new(31.5, 100.0, 0.5);
    let [near_id, far_id] = [near, far].map(|pos| {
        let id = flying(&mut world, "minecraft:arrow", pos);
        entity(&mut world, id).base.motion = Vec3::new(0.0, 0.1, 0.0);
        id
    });
    between_checks(&mut world);
    run(&mut world, 1);
    assert_ne!(position(&mut world, near_id), near);
    assert_eq!(position(&mut world, far_id), far);
}

#[test]
fn only_a_stuck_arrow_counts_its_life_while_inactive() {
    let mut world = level();
    let arrow = resting_arrow(&mut world, "minecraft:arrow", true);
    let spectral = resting_arrow(&mut world, "minecraft:spectral_arrow", true);
    between_checks(&mut world);
    run(&mut world, 10);
    assert_eq!(arrow_life(&mut world, arrow), 10);
    assert_eq!(arrow_life(&mut world, spectral), 0);
}

#[test]
fn a_resting_arrow_that_is_not_stuck_stays_active() {
    let mut world = level();
    let id = resting_arrow(&mut world, "minecraft:arrow", false);
    assert_eq!(granted(&mut world, id, LEFT + 1), 1);
}

/// Fluids push an arrow only while it is not stuck.
#[test]
fn a_stuck_arrow_in_water_has_no_water_immunity() {
    for (stuck, expected) in [(true, -1), (false, 100)] {
        let mut world = level();
        let id = resting_arrow(&mut world, "minecraft:arrow", stuck);
        entity(&mut world, id).base.physics.in_water = true;
        assert_eq!(granted(&mut world, id, LEFT + 1), expected, "stuck {stuck}");
    }
}

/// A bobber on the ground, cast by the level's player, who holds the rod.
fn bobber_on_land(world: &mut MemoryWorld) -> i32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    let rod = plank_items::ItemId::from_name("minecraft:fishing_rod").unwrap();
    let mut player = world.players()[0];
    player.hands[0] = rod;
    world.add_player(player);
    let caster = crate::entity::projectile::fishing_hook::Caster {
        entity_id: player.entity_id,
        // The level's player port knows its players by their entity id.
        uuid: u128::try_from(player.entity_id).unwrap(),
        feet: player.feet,
        eyes: player.eyes,
        yaw: 0.0,
        pitch: 0.0,
    };
    let stack = plank_items::ItemStack::of(rod, 1);
    let id = crate::entity::projectile::fishing_hook::cast(world, &caster, &stack).expect("a cast");
    let base = &mut entity(world, id).base;
    base.pos = Vec3::new(0.5, 64.0, 0.5);
    base.old_pos = base.pos;
    base.motion = Vec3::ZERO;
    outside(world, id);
    world.context().entities.moved(id);
    id
}

fn hook_life(world: &mut MemoryWorld, id: i32) -> i32 {
    let EntityKind::Projectile(projectile) = &entity(world, id).kind else {
        panic!("a projectile");
    };
    let crate::entity::projectile::ProjectileKind::FishingHook(hook) = &projectile.kind else {
        panic!("a bobber");
    };
    hook.life
}

/// 24 blocks from its owner a bobber on land runs one tick in 20: its own move is cancelled,
/// so it stays on the ground and counts its life once per check.
#[test]
fn a_bobber_on_land_outside_the_range_ticks_once_a_second() {
    let mut world = level_with_player(24.5);
    let id = bobber_on_land(&mut world);
    world.step(101);
    assert_eq!(hook_life(&mut world, id), 6);
    assert!(entity(&mut world, id).base.on_ground);

    // The owner puts the rod away: the bobber goes with its next tick, not at once.
    let mut player = world.players()[0];
    player.hands = Default::default();
    world.add_player(player);
    world.step(19);
    assert!(world.context_ref().entities.get(id).is_some());
    world.step(1);
    assert!(world.context_ref().entities.get(id).is_none());
}

/// Passengers of every kind tick with their vehicle, whatever it is.
#[test]
fn a_rider_that_is_no_mob_ticks_with_its_vehicle() {
    for vehicle in [
        "minecraft:cow",
        "minecraft:minecart",
        "minecraft:armor_stand",
    ] {
        let mut world = level_with_player(8.5);
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let vehicle_id = if vehicle == "minecraft:cow" {
            world.add_mob(vehicle, pos)
        } else {
            add(&mut world, vehicle, pos)
        };
        let tnt = add_record(
            &mut world,
            Compound::new()
                .with("id", "minecraft:tnt")
                .with("fuse", 80_i16),
            pos,
        );
        assert!(crate::entity::mount::mount_force(
            &mut world, tnt, vehicle_id
        ));
        run(&mut world, 10);
        let EntityKind::PrimedTnt(state) = &entity(&mut world, tnt).kind else {
            panic!("tnt");
        };
        assert_eq!(state.fuse, 70, "{vehicle}");
    }
}

/// A rider of an inactive vehicle runs its own inactive tick: an item ages without moving
/// and a firework rocket ages until it explodes.
#[test]
fn a_rider_of_an_inactive_vehicle_runs_its_inactive_tick() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = level();
    let pos = Vec3::new(0.5, 64.0, 0.5);
    let cow = add_outside(&mut world, "minecraft:cow", pos);
    let item = add_record(
        &mut world,
        Compound::new().with("id", "minecraft:item").with(
            "Item",
            Compound::new()
                .with("id", "minecraft:stone")
                .with("count", 1_i32),
        ),
        pos,
    );
    let rocket = add_record(
        &mut world,
        Compound::new()
            .with("id", "minecraft:firework_rocket")
            .with("Life", 0_i32)
            .with("LifeTime", 5_i32),
        pos,
    );
    for rider in [item, rocket] {
        assert!(crate::entity::mount::mount_force(&mut world, rider, cow));
        outside(&mut world, rider);
    }
    run(&mut world, 5);
    let EntityKind::Item(state) = &entity(&mut world, item).kind else {
        panic!("an item");
    };
    assert_eq!(state.age, 5);
    assert!(world.context_ref().entities.get(rocket).is_some());
    run(&mut world, 1);
    assert!(world.context_ref().entities.get(rocket).is_none());
}

/// Displays, interactions and cushions are misc entities of the activation range: outside it
/// one that rests on the ground runs one tick in 20, and so does what rides it. One that does
/// not stand on the ground is immune for 100 ticks from its next check.
#[test]
fn a_rider_of_a_resting_display_interaction_or_cushion_waits_outside_the_range() {
    for vehicle in [
        "minecraft:block_display",
        "minecraft:item_display",
        "minecraft:text_display",
        "minecraft:interaction",
        "minecraft:cushion",
    ] {
        // 40 server ticks with checks at the 16th and 36th: two ticks, or the last 25.
        for (on_ground, ticked) in [(true, 2), (false, 25)] {
            let mut world = level();
            let pos = Vec3::new(0.5, 64.0, 0.5);
            let vehicle_id = add(&mut world, vehicle, pos);
            let tnt = add_record(
                &mut world,
                Compound::new()
                    .with("id", "minecraft:tnt")
                    .with("fuse", 80_i16),
                pos,
            );
            assert!(crate::entity::mount::mount_force(
                &mut world, tnt, vehicle_id
            ));
            outside(&mut world, vehicle_id);
            entity(&mut world, vehicle_id).base.on_ground = on_ground;
            between_checks(&mut world);
            run(&mut world, 40);
            let EntityKind::PrimedTnt(state) = &entity(&mut world, tnt).kind else {
                panic!("tnt");
            };
            assert_eq!(state.fuse, 80 - ticked, "{vehicle} on_ground {on_ground}");
        }
    }
}
