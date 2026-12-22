//! What entities outside the activation range do, through the level's entity tick.

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::ai::brain::activity::Activity as BrainActivity;
use super::super::ai::brain::memory::{MemoryId, MemoryValue};
use super::super::mob::Mob;
use super::super::mob::species::Species;
use super::super::players::NoPlayers;
use super::super::{Entity, EntityKind, add_fresh_entity, tick_entities};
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
    let player = PlayerFacts::standing(9000, Vec3::new(PLAYER_X, 64.0, 0.5));
    world
        .context()
        .entities
        .add_player(9000, player.bounding_box);
    world.add_player(player);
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
