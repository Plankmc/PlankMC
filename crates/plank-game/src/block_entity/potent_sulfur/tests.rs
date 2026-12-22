//! Potent sulfur geysers over an in-memory world: the countdown, the launch and the gas.

use plank_types::GameMode;

use super::*;
use crate::block_entity::numeric_int;
use crate::entity::item::{SpawnSpec, new_entity};
use crate::loot::random::RandomSequences;
use crate::redstone::interact::testing::sound_names;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const POS: BlockPos = BlockPos { x: 0, y: 64, z: 0 };

fn block(name: &str) -> u16 {
    state::default_of(name).unwrap()
}

fn geyser(phase: &str) -> u16 {
    state::with(block(BLOCK), PROPERTY, phase)
}

/// A geyser at [`POS`] under `water` blocks of water, on `below`, in a world of `seed`.
fn column_seeded(seed: i64, water: i32, below: &str, phase: &str) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().loot_sequences = RandomSequences::new(seed);
    world.put(above(POS, -1), block(below));
    for by in 1..=water {
        world.put(above(POS, by), block("minecraft:water"));
    }
    world.set_block_default(POS, geyser(phase), UpdateFlags::ALL);
    world
}

fn column(water: i32, phase: &str) -> MemoryWorld {
    column_seeded(0, water, "minecraft:magma_block", phase)
}

fn tick_at(world: &mut MemoryWorld, time: i64) {
    world.set_game_time(time);
    ticker(world, POS);
}

fn saved(world: &MemoryWorld) -> i32 {
    numeric_int(&world.block_entity(POS).unwrap().nbt, COUNTDOWN).unwrap()
}

fn phase(world: &MemoryWorld) -> Option<&'static str> {
    property_of(world.state(POS), PROPERTY)
}

fn item(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    let stack = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:stone").unwrap(),
        1,
    );
    let spawn = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    let id = world.context().entity_ids.next();
    let entity = new_entity(id, u128::from(id.unsigned_abs()), stack, &spawn, 0.0);
    world.context().entities.add(entity);
    id
}

fn motion_y(world: &MemoryWorld, id: i32) -> f64 {
    world.context_ref().entities.get(id).unwrap().base.motion.y
}

fn geyser_events(world: &MemoryWorld) -> Vec<(i32, bool, f64)> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::PlayerGeyser {
                target,
                launch,
                max_motion_y,
            } => Some((*target, *launch, *max_motion_y)),
            _ => None,
        })
        .collect()
}

fn nauseated_players(world: &MemoryWorld) -> Vec<i32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::PlayerEffect { target, effect } => {
                assert_eq!(
                    *effect,
                    MobEffectInstance::with_flags(effect_id("minecraft:nausea"), 80, 0, true, true)
                );
                Some(*target)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_countdown_runs_on_whole_seconds_and_is_drawn_from_seed_and_position() {
    let mut world = column(1, "dormant");
    tick_at(&mut world, 19);
    assert_eq!(saved(&world), -1);
    tick_at(&mut world, 20);
    assert_eq!(saved(&world), 27);

    let mut world = column(4, "dormant");
    tick_at(&mut world, 20);
    assert_eq!(saved(&world), 57);

    let mut world = column(1, "erupting");
    tick_at(&mut world, 20);
    assert_eq!(saved(&world), 1);

    for (seed, pos, dormant, erupting) in [(0, BlockPos::new(1, 64, 1), 29, 1), (12345, POS, 18, 1)]
    {
        let mut random = geyser_random(seed, pos);
        assert_eq!(random.next_int_between_inclusive(15, 30), dormant);
        let mut random = geyser_random(seed, pos);
        random.next_int();
        assert_eq!(random.next_int_between_inclusive(1, 2), erupting);
    }
}

#[test]
fn a_phase_lasts_its_countdown_in_seconds_then_switches() {
    let mut world = column(1, "dormant");
    world.listen(BlockPos::new(0, 64, 3), 16);
    for second in 1..28 {
        tick_at(&mut world, second * 20);
        assert_eq!(phase(&world), Some("dormant"));
    }
    tick_at(&mut world, 28 * 20);
    assert_eq!(phase(&world), Some("erupting"));
    assert_eq!(saved(&world), 0);
    let events: Vec<_> = world.take_game_events().iter().map(|p| p.event).collect();
    assert_eq!(events, [GameEvent::BLOCK_ACTIVATE]);

    tick_at(&mut world, 29 * 20);
    assert_eq!(phase(&world), Some("erupting"));
    tick_at(&mut world, 30 * 20);
    assert_eq!(phase(&world), Some("dormant"));
    let events = world.take_game_events();
    assert!(
        events
            .iter()
            .any(|post| post.event == GameEvent::BLOCK_DEACTIVATE
                && post.origin == Vec3::new(0.5, 64.5, 0.5))
    );
}

#[test]
fn a_column_the_gas_cannot_leave_freezes_the_countdown() {
    let mut world = column(5, "dormant");
    tick_at(&mut world, 20);
    assert_eq!(saved(&world), -1);

    let mut world = column(1, "dormant");
    tick_at(&mut world, 20);
    world.put(above(POS, 2), block("minecraft:stone"));
    tick_at(&mut world, 40);
    assert_eq!(saved(&world), 27);
}

/// `validBlockState`: a geyser that rests again after being neither dormant nor erupting
/// draws its countdown afresh; other neighbour updates keep it.
#[test]
fn a_geyser_that_rests_again_forgets_its_countdown() {
    let mut world = column(4, "erupting");
    tick_at(&mut world, 20);
    let left = saved(&world);
    assert!(left > 0);
    let below = above(POS, -1);
    world.set_block_default(below, block("minecraft:stone"), UpdateFlags::ALL);
    assert_eq!(phase(&world), Some("wet"));
    assert_eq!(saved(&world), left);
    world.set_block_default(below, block("minecraft:magma_block"), UpdateFlags::ALL);
    assert_eq!(phase(&world), Some("dormant"));
    assert_eq!(saved(&world), -1);

    let mut world = column(1, "dormant");
    tick_at(&mut world, 20);
    let left = saved(&world);
    let beside = BlockPos::new(POS.x + 1, POS.y, POS.z);
    world.set_block_default(beside, block("minecraft:stone"), UpdateFlags::ALL);
    assert_eq!(phase(&world), Some("dormant"));
    assert_eq!(saved(&world), left);
}

#[test]
fn the_source_is_the_first_block_above_the_water() {
    for water in 1..=4 {
        let world = column(water, "wet");
        assert_eq!(find_source(&world, POS), Some(above(POS, water + 1)));
    }
    let world = column(5, "wet");
    assert_eq!(find_source(&world, POS), None);

    let mut world = column(1, "wet");
    let slab = state::with(block("minecraft:oak_slab"), "waterlogged", "true");
    world.put(above(POS, 2), slab);
    assert_eq!(find_source(&world, POS), None);

    for plant in ["minecraft:kelp_plant", "minecraft:seagrass"] {
        let mut world = column(2, "wet");
        world.put(above(POS, 1), block(plant));
        assert_eq!(find_source(&world, POS), Some(above(POS, 3)), "{plant}");
    }

    let mut world = column(1, "wet");
    world.put(above(POS, 2), block("minecraft:scaffolding"));
    assert_eq!(find_source(&world, POS), Some(above(POS, 2)));

    let mut world = column(1, "wet");
    world.put(above(POS, 2), block("minecraft:stone"));
    assert_eq!(find_source(&world, POS), None);
}

#[test]
fn an_eruption_lifts_entities_up_to_its_speed_limit() {
    let mut world = column(1, "continuous");
    let still = item(&mut world, Vec3::new(0.5, 66.0, 0.5));
    let fast = item(&mut world, Vec3::new(0.5, 67.0, 0.5));
    {
        let entities = &mut world.context().entities;
        entities.get_mut(fast).unwrap().base.motion.y = 0.5;
        entities.get_mut(fast).unwrap().base.fall_distance = 3.0;
    }
    tick_at(&mut world, 1);
    assert_eq!(motion_y(&world, still), f64::from(0.2_f32));
    assert_eq!(motion_y(&world, fast), 0.5);
    let base = &world.context_ref().entities.get(fast).unwrap().base;
    assert_eq!(base.fall_distance, 1.0);
    assert!(!base.needs_sync && !base.sync_velocity);
    // 0.2, 0.4 and 0.6: the third push is still under 0.3 + 0.1 per water block.
    for time in 2..6 {
        tick_at(&mut world, time);
    }
    let once = f64::from(0.2_f32);
    assert_eq!(motion_y(&world, still), once + once + once);
}

#[test]
fn the_column_ends_at_the_first_block_in_the_way() {
    let mut world = column(1, "continuous");
    world.put(above(POS, 3), block("minecraft:stone"));
    let below = item(&mut world, Vec3::new(0.5, 66.0, 0.5));
    let over = item(&mut world, Vec3::new(0.5, 68.0, 0.5));
    tick_at(&mut world, 1);
    assert_eq!(motion_y(&world, below), f64::from(0.2_f32));
    assert_eq!(motion_y(&world, over), 0.0);

    let mut world = column(1, "continuous");
    let top = item(&mut world, Vec3::new(0.5, 70.5, 0.5));
    let past = item(&mut world, Vec3::new(0.5, 71.5, 0.5));
    tick_at(&mut world, 1);
    assert_eq!(motion_y(&world, top), f64::from(0.2_f32));
    assert_eq!(motion_y(&world, past), 0.0);
}

#[test]
fn riders_and_unaffected_types_are_not_pushed() {
    let mut world = column(1, "continuous");
    let rider = item(&mut world, Vec3::new(0.5, 66.0, 0.5));
    let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(0.5, 66.0, 0.5));
    {
        let entities = &mut world.context().entities;
        entities.get_mut(rider).unwrap().base.vehicle = Some(9999);
        entities.get_mut(rider).unwrap().base.fall_distance = 5.0;
    }
    tick_at(&mut world, 1);
    assert_eq!(motion_y(&world, rider), 0.0);
    assert_eq!(motion_y(&world, dragon), 0.0);
    let base = &world.context_ref().entities.get(rider).unwrap().base;
    assert_eq!(base.fall_distance, 1.0);
}

#[test]
fn players_are_launched_by_their_own_server_side_motion() {
    let mut world = column(2, "continuous");
    world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, 67.0, 0.5)));
    let mut flying = PlayerFacts::standing(2, Vec3::new(0.5, 67.0, 0.5));
    flying.creative_flying = true;
    world.add_player(flying);
    let mut riding = PlayerFacts::standing(3, Vec3::new(0.5, 67.0, 0.5));
    riding.vehicle = Some(77);
    world.add_player(riding);
    let mut spectator = PlayerFacts::standing(4, Vec3::new(0.5, 67.0, 0.5));
    spectator.spectator = true;
    spectator.game_mode = GameMode::Spectator;
    world.add_player(spectator);
    tick_at(&mut world, 1);
    let max = f64::from(0.3_f32) + 2.0 * 0.1;
    assert_eq!(
        geyser_events(&world),
        [(1, true, max), (2, false, max), (3, false, max)]
    );
}

/// Water around the geyser's column, so that eyes near it have water below.
fn pool(phase: &str) -> MemoryWorld {
    let mut world = column(1, phase);
    for x in -3..=3 {
        for z in -3..=3 {
            world.put(BlockPos::new(x, 65, z), block("minecraft:water"));
        }
    }
    world
}

#[test]
fn the_gas_gives_nausea_every_ten_ticks_to_the_living_it_reaches() {
    let mut world = pool("wet");
    world.add_player(PlayerFacts::standing(1, Vec3::new(2.5, 65.0, 0.5)));
    // Eyes more than three blocks from the source.
    world.add_player(PlayerFacts::standing(2, Vec3::new(3.5, 65.0, 0.5)));
    let mut spectator = PlayerFacts::standing(3, Vec3::new(1.5, 65.0, 0.5));
    spectator.spectator = true;
    world.add_player(spectator);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(-1.5, 65.0, 0.5));
    tick_at(&mut world, 9);
    assert!(nauseated_players(&world).is_empty());
    tick_at(&mut world, 10);
    assert_eq!(nauseated_players(&world), [1]);
    let entity = world.context_ref().entities.get(zombie).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert!(mob.living.effects.has(effect_id("minecraft:nausea")));
}

#[test]
fn the_gas_needs_water_under_the_eyes_and_a_clear_line() {
    // The control: each case below differs from it in one thing.
    let mut world = pool("wet");
    world.add_player(PlayerFacts::standing(1, Vec3::new(2.5, 65.0, 0.5)));
    tick_at(&mut world, 10);
    assert_eq!(nauseated_players(&world), [1]);

    let mut world = column(1, "wet");
    world.add_player(PlayerFacts::standing(1, Vec3::new(2.5, 65.0, 0.5)));
    tick_at(&mut world, 10);
    assert!(nauseated_players(&world).is_empty(), "no water below");

    let mut world = pool("wet");
    world.add_player(PlayerFacts::standing(1, Vec3::new(2.5, 65.0, 0.5)));
    world.put(BlockPos::new(1, 65, 0), block("minecraft:stone"));
    tick_at(&mut world, 10);
    assert!(nauseated_players(&world).is_empty(), "a wall between");

    let mut world = pool("erupting");
    world.add_player(PlayerFacts::standing(1, Vec3::new(2.5, 65.0, 0.5)));
    tick_at(&mut world, 10);
    assert!(nauseated_players(&world).is_empty(), "erupting");
}

#[test]
fn a_change_to_an_eruption_announces_it() {
    let quiet = |world: &mut MemoryWorld| {
        world.context().events.drain();
        while world.context().block_events.take_first().is_some() {}
        world.take_game_events();
        world.listen(BlockPos::new(0, 64, 3), 16);
    };
    for (phase, sound) in [
        ("erupting", "minecraft:block.potent_sulfur.geyser_eruption"),
        (
            "continuous",
            "minecraft:block.potent_sulfur.geyser_continuous_eruption",
        ),
    ] {
        let mut world = column(1, "dormant");
        quiet(&mut world);
        world.set_block_default(POS, geyser(phase), UpdateFlags::ALL);
        assert_eq!(sound_names(&world), [sound]);
        let queued = world.context_ref().block_events.records().to_vec();
        assert_eq!(queued.len(), 1);
        assert_eq!((queued[0].pos, queued[0].b0, queued[0].b1), (POS, 0, 0));
        assert!(
            world
                .game_events()
                .iter()
                .any(|post| post.event == GameEvent::BLOCK_ACTIVATE)
        );
        // The block takes its own event, so the clients get it.
        let behaviour = crate::blocks::vanilla();
        assert!(behaviour.trigger_event(&mut world, geyser(phase), POS, 0, 0));
    }
    for phase in ["dry", "wet", "dormant"] {
        let mut world = column(1, "erupting");
        quiet(&mut world);
        world.set_block_default(POS, geyser(phase), UpdateFlags::ALL);
        assert!(sound_names(&world).is_empty(), "{phase}");
        assert!(world.context_ref().block_events.records().is_empty());
    }
}
