//! Fire, soul fire, portals and fire starters (M9b design D4, D20, D22) on [`MemoryWorld`].
//!
//! Fire draws from the level random ([`WorldContext::random`](crate::world::WorldContext)):
//! the tests seed it and replay the expected draws on a copy, or count outcomes over many
//! seeds against vanilla's odds (within 5σ).

use plank_data::blocks::{block, default_state};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::blocks::families::state::{Axis, get, get_bool, get_int, with_bool, with_int};
use crate::blocks::sign::{SignEditors, sound_id};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply, use_item_on,
};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, PlayerFacts, block_id, can_spread_fire_around};

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// The fire's position in most tests (inside one chunk).
const F: BlockPos = p(8, 64, 8);

fn fire_age(age: i32) -> u16 {
    with_int(fire_default(), "age", age)
}

fn age_of(state: u16) -> i32 {
    get_int(state, "age").unwrap()
}

/// A world where fire spreads everywhere (radius −1).
fn fire_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().rules.fire_spread_radius_around_player = -1;
    world
}

/// The tests' fires stand at chunk-local x and z 2..13, so the biome zoom reads only this
/// chunk's cells: the whole world is plains (the default biome, badlands, never rains).
fn plains(world: &mut MemoryWorld) {
    let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|biomes| biomes.id_of("minecraft:plains"))
        .unwrap();
    world.fill_biome(plains);
}

/// [`fire_world`] in plains, raining when `raining`.
fn weather_world(raining: bool) -> MemoryWorld {
    let mut world = fire_world();
    plains(&mut world);
    world.context().environment.raining = raining;
    world
}

fn seed(world: &mut MemoryWorld, seed: i64) {
    world.context().random = LegacyRandom::new(seed);
}

fn level_random(world: &MemoryWorld) -> LegacyRandom {
    world.context_ref().random.clone()
}

/// The pending fire tick at `pos`, as a delay from now.
fn pending_fire_tick(world: &MemoryWorld, pos: BlockPos) -> Option<i64> {
    let fire = block_id(fire_default());
    world
        .ticks(pos)?
        .blocks
        .scheduled()
        .iter()
        .find(|tick| tick.pos == pos && tick.kind == fire)
        .map(|tick| tick.trigger_tick - world.game_time())
}

/// The fire's scheduled tick, run now.
fn run_tick(world: &mut MemoryWorld, pos: BlockPos) {
    let state = world.state(pos);
    tick::tick(world, state, pos);
}

fn clear(world: &mut MemoryWorld, from: BlockPos, to: BlockPos) {
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                world.put(p(x, y, z), 0);
            }
        }
    }
}

/// Whether `count` successes in `n` trials agree with probability `p` within 5σ.
fn within_5_sigma(count: u32, n: u32, p: f64) -> bool {
    let expected = f64::from(n) * p;
    let sigma = (f64::from(n) * p * (1.0 - p)).sqrt();
    (f64::from(count) - expected).abs() <= 5.0 * sigma
}

fn player(entity_id: i32, feet: [f64; 3], spectator: bool) -> PlayerFacts {
    PlayerFacts {
        team: None,
        spectator,
        ..PlayerFacts::standing(entity_id, Vec3::new(feet[0], feet[1], feet[2]))
    }
}

// ---------------------------------------------------------------------------------------
// The tick: re-schedule and gate
// ---------------------------------------------------------------------------------------

#[test]
fn reschedule_30_plus_0_9() {
    // `onPlace` schedules 30 + nextInt(10) of the level random.
    let mut seen = [false; 10];
    for trial in 0..200 {
        let mut world = fire_world();
        world.put(F.below(), s("stone"));
        seed(&mut world, trial);
        let mut expected = LegacyRandom::new(trial);
        world.set_block_default(F, fire_default(), UpdateFlags::ALL);
        let delay = 30 + i64::from(expected.next_int_bounded(10));
        assert_eq!(pending_fire_tick(&world, F), Some(delay));
        assert_eq!(level_random(&world), expected);
        seen[usize::try_from(delay - 30).unwrap()] = true;
    }
    assert!(seen.iter().all(|&s| s), "every delay 30..39 appears");

    // Radius 0: every tick re-schedules first and does nothing else (planks never burn, the
    // age never changes, nothing is sent).
    let mut world = fire_world();
    world.context().rules.fire_spread_radius_around_player = 0;
    world.put(F.below(), s("oak_planks"));
    world.put(F.east(), s("oak_planks"));
    world.set_block_default(F, fire_default(), UpdateFlags::ALL);
    let changed = world.changed().len();
    let mut trigger = pending_fire_tick(&world, F).unwrap();
    let mut ticks = 0;
    for _ in 0..400 {
        world.step(1);
        let now = pending_fire_tick(&world, F).expect("always one pending tick");
        assert!((1..=39).contains(&now), "{now}");
        if now != trigger - 1 {
            // The tick ran this step and re-scheduled.
            assert!((30..=39).contains(&now), "{now}");
            ticks += 1;
        }
        trigger = now;
    }
    assert!(ticks >= 10, "{ticks}");
    assert_eq!(world.state(F), fire_default());
    assert_eq!(world.state(F.east()), s("oak_planks"));
    assert_eq!(world.changed().len(), changed);

    // A direct tick draws exactly the delay.
    let mut world = fire_world();
    world.context().rules.fire_spread_radius_around_player = 0;
    world.put(F, fire_age(3));
    seed(&mut world, 9);
    let mut expected = LegacyRandom::new(9);
    run_tick(&mut world, F);
    let delay = 30 + i64::from(expected.next_int_bounded(10));
    assert_eq!(pending_fire_tick(&world, F), Some(delay));
    assert_eq!(level_random(&world), expected);
    assert_eq!(world.state(F), fire_age(3));

    // Soul fire never ticks.
    let mut world = fire_world();
    world.put(F.below(), s("soul_soil"));
    world.set_block_default(F, soul_fire_default(), UpdateFlags::ALL);
    assert_eq!(world.state(F), soul_fire_default());
    assert!(world.ticks(F).unwrap().blocks.scheduled().is_empty());
}

#[test]
fn radius_gate() {
    let mut world = MemoryWorld::new();
    let corner = p(-40, -60, -40);
    // The default radius is 128: nobody around, no spread.
    assert!(!can_spread_fire_around(&world, corner));
    // Feet to the block's corner, strictly below the radius (S6: 127.9 in, 128.1 out).
    world.set_players(vec![player(1, [87.9, -60.0, -40.0], false)]);
    assert!(can_spread_fire_around(&world, corner));
    world.set_players(vec![player(1, [88.1, -60.0, -40.0], false)]);
    assert!(!can_spread_fire_around(&world, corner));
    world.set_players(vec![player(1, [88.0, -60.0, -40.0], false)]);
    assert!(
        !can_spread_fire_around(&world, corner),
        "exactly 128 is out"
    );
    // Three dimensions: 90.5 up and 90.5 across is 127.99 away.
    world.set_players(vec![player(1, [50.5, 30.5, -40.0], false)]);
    assert!(can_spread_fire_around(&world, corner));
    world.set_players(vec![player(1, [51.0, 31.0, -40.0], false)]);
    assert!(!can_spread_fire_around(&world, corner));
    // Spectators never count, however close.
    world.set_players(vec![player(2, [-39.5, -60.0, -39.5], true)]);
    assert!(!can_spread_fire_around(&world, corner));
    world.set_players(vec![
        player(2, [-39.5, -60.0, -39.5], true),
        player(1, [87.9, -60.0, -40.0], false),
    ]);
    assert!(can_spread_fire_around(&world, corner));
    // −1: everywhere, with nobody around.
    world.set_players(Vec::new());
    world.context().rules.fire_spread_radius_around_player = -1;
    assert!(can_spread_fire_around(&world, corner));
    // 0: nowhere, even standing on the corner.
    world.context().rules.fire_spread_radius_around_player = 0;
    world.set_players(vec![player(1, [-40.0, -60.0, -40.0], false)]);
    assert!(!can_spread_fire_around(&world, corner));
    world.context().rules.fire_spread_radius_around_player = 1;
    assert!(can_spread_fire_around(&world, corner));

    // Through the tick: five fires on planks age and burn only with a player in range.
    let fires: Vec<BlockPos> = (0..5).map(|i| p(2 + 3 * i, 64, 8)).collect();
    let build = |world: &mut MemoryWorld| {
        for &fire in &fires {
            world.put(fire.below(), s("oak_planks"));
            world.set_block_default(fire, fire_default(), UpdateFlags::ALL);
        }
    };
    let mut world = MemoryWorld::new();
    build(&mut world);
    world.set_players(vec![player(1, [8.0, 64.0, 8.0], true)]);
    world.step(400);
    for &fire in &fires {
        assert_eq!(world.state(fire), fire_default());
        assert_eq!(world.state(fire.below()), s("oak_planks"));
    }
    let mut world = MemoryWorld::new();
    build(&mut world);
    world.set_players(vec![player(1, [8.0, 64.0, 8.0], false)]);
    world.step(400);
    assert!(
        fires
            .iter()
            .any(|&fire| world.state(fire) != fire_default()),
        "a player in range lets the fires age"
    );
}

// ---------------------------------------------------------------------------------------
// The tick: survival, rain, ageing, burn-out, spread
// ---------------------------------------------------------------------------------------

#[test]
fn survival_removal_sequence() {
    // A floating fire (nothing below, nothing that burns): removed, then the tick goes on with
    // the old state: an age change writes it back invisibly, its `onPlace` removes it again
    // and draws a tick delay (dropped: the re-schedule is pending), and the fuel check finds
    // nothing.
    let mut branches = [0; 2];
    for trial in 0..40 {
        let mut world = fire_world();
        world.put(F, fire_age(2));
        seed(&mut world, trial);
        let mut expected = LegacyRandom::new(trial);
        run_tick(&mut world, F);
        let delay = 30 + i64::from(expected.next_int_bounded(10));
        let aged = expected.next_int_bounded(3) / 2 == 1;
        if aged {
            let _ = expected.next_int_bounded(10);
        }
        assert_eq!(level_random(&world), expected, "trial {trial}");
        assert_eq!(world.state(F), 0);
        assert_eq!(pending_fire_tick(&world, F), Some(delay));
        // The first removal and, after an age change, the `onPlace` removal.
        let removals = if aged { 2 } else { 1 };
        assert_eq!(
            world.changed(),
            vec![F; removals].as_slice(),
            "trial {trial}"
        );
        branches[usize::from(aged)] += 1;
    }
    assert!(branches[0] > 0 && branches[1] > 0, "{branches:?}");

    // On a sturdy block without fuel: fire up to age 3 stays, older fire goes.
    for (age, stays) in [(0, true), (3, true), (4, false), (15, false)] {
        let mut world = fire_world();
        world.put(F.below(), s("stone"));
        world.put(F, fire_age(age));
        run_tick(&mut world, F);
        assert_eq!(world.state(F) != 0, stays, "age {age}");
    }
}

#[test]
fn rain_extinguish_odds() {
    // Fire on stone with wool beside it: only rain (and at 15 the one-in-four burn-out of a
    // fire whose base does not burn) can take it away.
    for (age, n) in [(0, 4000), (5, 4000), (10, 4000), (14, 4000), (15, 4000)] {
        let chance = f64::from(tick::extinguish_chance(age));
        let expected = if age == 15 {
            chance + (1.0 - chance) / 4.0
        } else {
            chance
        };
        let mut world = weather_world(true);
        let mut gone = 0;
        for trial in 0..n {
            clear(&mut world, p(6, 63, 6), p(10, 69, 10));
            world.put(F.below(), s("stone"));
            world.put(F.east().below(), s("stone"));
            world.put(F.east(), s("white_wool"));
            world.put(F, fire_age(age));
            seed(&mut world, i64::from(trial));
            run_tick(&mut world, F);
            world.context().events.drain();
            if world.state(F) == 0 {
                gone += 1;
            }
        }
        assert!(
            within_5_sigma(gone, n, expected),
            "age {age}: {gone} of {n}"
        );
    }
    assert!((tick::extinguish_chance(0) - 0.2).abs() < f32::EPSILON);
    assert_eq!(tick::extinguish_chance(15), 0.2_f32 + 15.0_f32 * 0.03_f32);

    // Never: without rain, on netherrack (infiniburn), or under a roof over the fire and its
    // four sides. A roof that leaves one side open still lets the rain in.
    let roofed = |world: &mut MemoryWorld, open_side: Option<Direction>| {
        for x in 7..=9 {
            for z in 7..=9 {
                world.put(p(x, 70, z), s("stone"));
            }
        }
        if let Some(side) = open_side {
            world.put(crate::world::relative(F, side).above_n(6), 0);
        }
    };
    for (case, raining, below, open_side, never) in [
        ("clear", false, "stone", None, true),
        ("infiniburn", true, "netherrack", None, true),
        ("roofed", true, "stone", Some(None), true),
        (
            "roof open west",
            true,
            "stone",
            Some(Some(Direction::West)),
            false,
        ),
    ] {
        let mut world = weather_world(raining);
        if let Some(open) = open_side {
            roofed(&mut world, open);
        }
        let mut gone = 0;
        for trial in 0..300 {
            world.put(F.below(), s(below));
            world.put(F.east(), s("white_wool"));
            world.put(F, fire_age(10));
            seed(&mut world, trial);
            run_tick(&mut world, F);
            if world.state(F) == 0 {
                gone += 1;
            }
        }
        assert_eq!(gone == 0, never, "{case}: {gone}");
    }
}

#[test]
fn age_write_invisible() {
    // On netherrack nothing but the age changes; the age write sends nothing.
    let mut aged = 0;
    for trial in 0..30 {
        let mut world = fire_world();
        world.put(F.below(), s("netherrack"));
        world.put(F, fire_age(4));
        seed(&mut world, trial);
        run_tick(&mut world, F);
        let age = age_of(world.state(F));
        assert!(age == 4 || age == 5);
        aged += i32::from(age == 5);
        assert!(world.changed().is_empty(), "trial {trial}");
        assert!(world.context_ref().events.events().is_empty());
    }
    assert!(aged > 0);
    // Over many ticks the fire reaches 15 and stays there, still without a packet.
    let mut world = fire_world();
    world.put(F.below(), s("netherrack"));
    world.set_block_default(F, fire_default(), UpdateFlags::ALL);
    let changed = world.changed().len();
    world.step(3000);
    assert_eq!(world.state(F), fire_age(15));
    assert_eq!(world.changed().len(), changed);
}

#[test]
fn burnout_odds_and_replacement() {
    // Wool east of a fire on stone (and stone under the wool): nextInt(300) < 60 burns it;
    // then nextInt(age + 10) < 5 makes it fire of age + nextInt(5) / 4, else it is removed.
    for age in [0, 10] {
        let n = 10_000;
        let (mut replaced, mut removed, mut older) = (0, 0, 0);
        let mut world = fire_world();
        for trial in 0..n {
            clear(&mut world, p(6, 63, 6), p(10, 69, 10));
            world.put(F.below(), s("stone"));
            world.put(F.east().below(), s("stone"));
            world.put(F.east(), s("white_wool"));
            world.put(F, fire_age(age));
            seed(&mut world, i64::from(trial));
            run_tick(&mut world, F);
            world.context().events.drain();
            let east = world.state(F.east());
            if is_fire(east) {
                replaced += 1;
                let new_age = age_of(east);
                assert!(new_age == age || new_age == age + 1);
                older += u32::from(new_age == age + 1);
            } else if east == 0 {
                removed += 1;
            } else {
                assert_eq!(east, s("white_wool"));
            }
        }
        let hit = 60.0 / 300.0;
        let fire = 5.0 / f64::from(age + 10);
        assert!(
            within_5_sigma(replaced, n, hit * fire),
            "age {age}: {replaced}"
        );
        assert!(
            within_5_sigma(removed, n, hit * (1.0 - fire)),
            "age {age}: {removed}"
        );
        assert!(
            within_5_sigma(older, replaced, 0.2),
            "age {age}: {older} of {replaced}"
        );
    }
    // Rain at the burning block (short grass is open to the sky): always removed. On
    // netherrack the fire itself is never put out.
    let mut world = weather_world(true);
    let mut burnt = 0;
    for trial in 0..400 {
        world.put(F.below(), s("netherrack"));
        world.put(F.east().below(), s("dirt"));
        world.put(F.east(), s("short_grass"));
        world.put(F, fire_age(0));
        seed(&mut world, trial);
        run_tick(&mut world, F);
        let east = world.state(F.east());
        assert!(!is_fire(east), "trial {trial}");
        burnt += u32::from(east == 0);
    }
    assert!(burnt > 50, "{burnt}");
    // The chance bases and the burnout cut.
    let bases: Vec<i32> = tick::BURN_OUT.iter().map(|&(_, base)| base).collect();
    assert_eq!(bases, [300, 300, 250, 250, 300, 300]);
    assert_eq!(
        tick::BURN_OUT.map(|(direction, _)| direction),
        [
            Direction::East,
            Direction::West,
            Direction::Down,
            Direction::Up,
            Direction::North,
            Direction::South
        ]
    );
    assert_eq!(tick::burn_out_chance(300, false), 300);
    assert_eq!(tick::burn_out_chance(300, true), 250);
    assert_eq!(tick::burn_out_chance(250, true), 200);
}

/// `gameplay/increased_fire_burnout` read from the world's biomes (M9b D6, D20): in a jungle
/// the burn-out bases drop by 50, so wool east of a fire burns with 60 / 250 instead of
/// 60 / 300 per tick. The fire stands at chunk-local 2..13, so the biome zoom reads only the
/// filled chunk's cells.
#[test]
fn increased_burnout_in_a_jungle_world() {
    let biome = |name: &str| {
        plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|biomes| biomes.id_of(name))
            .unwrap()
    };
    for (name, base, other) in [
        ("minecraft:plains", 300.0, 250.0),
        ("minecraft:jungle", 250.0, 300.0),
    ] {
        let n = 10_000;
        let mut burnt = 0;
        let mut world = fire_world();
        world.put(F, 0);
        world.fill_biome(biome(name));
        assert_eq!(
            crate::environment::attributes::increased_fire_burnout(&world, F),
            name == "minecraft:jungle"
        );
        for trial in 0..n {
            clear(&mut world, p(6, 63, 6), p(10, 69, 10));
            world.put(F.below(), s("stone"));
            world.put(F.east().below(), s("stone"));
            world.put(F.east(), s("white_wool"));
            world.put(F, fire_age(0));
            seed(&mut world, i64::from(trial));
            run_tick(&mut world, F);
            world.context().events.drain();
            burnt += u32::from(world.state(F.east()) != s("white_wool"));
        }
        assert!(within_5_sigma(burnt, n, 60.0 / base), "{name}: {burnt}");
        assert!(!within_5_sigma(burnt, n, 60.0 / other), "{name}: {burnt}");
    }
}

#[test]
fn spread_odds_table() {
    // (max ignite odds + 40 + difficulty × 7) / (age + 30), halved with increased burnout.
    for (ignite, difficulty, age, burnout, odds) in [
        (60, 2, 0, false, 3),
        (60, 2, 0, true, 1),
        (60, 3, 15, false, 2),
        (30, 0, 0, false, 2),
        (30, 3, 0, false, 3),
        (30, 3, 15, false, 2),
        (30, 0, 15, false, 1),
        (5, 0, 0, false, 1),
        (5, 0, 15, false, 1),
        (5, 0, 15, true, 0),
        (5, 1, 15, true, 0),
        (100, 3, 0, true, 2),
    ] {
        assert_eq!(
            tick::spread_odds(ignite, difficulty, age, burnout),
            odds,
            "{ignite} {difficulty} {age} {burnout}"
        );
    }
    assert_eq!(
        (-1..=4).map(tick::spread_rate).collect::<Vec<_>>(),
        [100, 100, 100, 200, 300, 400]
    );

    // In the world: fire on netherrack, wool two above its east neighbour. The air at
    // (+1, +1, 0) catches with (odds + 1) / 100, the air above the wool (+1, +3, 0) with
    // (odds + 1) / 300.
    let wool = p(9, 66, 8);
    let low = p(9, 65, 8);
    let high = p(9, 67, 8);
    for (difficulty, age) in [(0, 0), (3, 0), (3, 15), (0, 15)] {
        let odds = tick::spread_odds(30, difficulty, age, false);
        let n = 12_000;
        let (mut low_fires, mut high_fires) = (0, 0);
        let mut world = fire_world();
        world.context().environment.difficulty = difficulty;
        for trial in 0..n {
            clear(&mut world, p(7, 63, 7), p(9, 68, 9));
            world.put(F.below(), s("netherrack"));
            world.put(wool, s("white_wool"));
            world.put(F, fire_age(age));
            seed(&mut world, i64::from(trial));
            run_tick(&mut world, F);
            world.context().events.drain();
            low_fires += u32::from(is_fire(world.state(low)));
            high_fires += u32::from(is_fire(world.state(high)));
        }
        let p_low = f64::from(odds + 1) / 100.0;
        let p_high = f64::from(odds + 1) / 300.0;
        assert!(
            within_5_sigma(low_fires, n, p_low),
            "difficulty {difficulty} age {age}: {low_fires}"
        );
        assert!(
            within_5_sigma(high_fires, n, p_high),
            "difficulty {difficulty} age {age}: {high_fires}"
        );
    }
}

#[test]
fn infiniburn() {
    // On netherrack: no rain, no fuel and age 15 never put it out.
    let mut world = weather_world(true);
    for trial in 0..300 {
        world.put(F.below(), s("netherrack"));
        world.put(F, fire_age(15));
        seed(&mut world, trial);
        run_tick(&mut world, F);
        assert_eq!(world.state(F), fire_age(15), "trial {trial}");
    }
    // Magma too; bedrock only with the end's tag.
    for (below, tag, stays) in [
        ("magma_block", "minecraft:infiniburn_overworld", true),
        ("bedrock", "minecraft:infiniburn_overworld", false),
        ("bedrock", "minecraft:infiniburn_end", true),
    ] {
        let mut world = fire_world();
        world.context().environment.infiniburn = tag;
        world.put(F.below(), s(below));
        world.put(F, fire_age(15));
        run_tick(&mut world, F);
        assert_eq!(world.state(F) != 0, stays, "{below} {tag}");
    }
}

// ---------------------------------------------------------------------------------------
// Placement state and survival
// ---------------------------------------------------------------------------------------

#[test]
fn soul_fire_base() {
    let mut world = fire_world();
    for (base, soul) in [
        ("soul_soil", true),
        ("soul_sand", true),
        ("stone", false),
        ("netherrack", false),
    ] {
        world.put(F.below(), s(base));
        assert_eq!(is_soul_fire(place::get_state(&world, F)), soul, "{base}");
    }
    // Soul fire survives only on its base: placed elsewhere it goes at once.
    world.put(F.below(), s("stone"));
    world.set_block_default(F, soul_fire_default(), UpdateFlags::ALL);
    assert_eq!(world.state(F), 0);
    world.put(F.below(), s("soul_soil"));
    world.set_block_default(F, soul_fire_default(), UpdateFlags::ALL);
    assert_eq!(world.state(F), soul_fire_default());
    // Its base replaced: removed by the shape update.
    world.context().events.drain();
    world.set_block_default(F.below(), s("stone"), UpdateFlags::ALL);
    assert_eq!(world.state(F), 0);
    // Fire whose base becomes soul soil turns into soul fire.
    world.put(F.below(), s("netherrack"));
    world.set_block_default(F, fire_age(7), UpdateFlags::ALL);
    world.set_block_default(F.below(), s("soul_sand"), UpdateFlags::ALL);
    assert_eq!(world.state(F), soul_fire_default());
    // Breaking soul fire or fire spawns no break particles.
    assert!(!place::spawns_destroy_particles(soul_fire_default()));
    assert!(!place::spawns_destroy_particles(fire_age(3)));
    assert!(place::spawns_destroy_particles(s("stone")));
    // 26.4 removed the override: fire sends the normal destroy event.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        assert!(place::spawns_destroy_particles(soul_fire_default()));
        assert!(place::spawns_destroy_particles(fire_age(3)));
        assert!(place::spawns_destroy_particles(s("stone")));
    });
}

#[test]
fn placement_side_flags() {
    let mut world = fire_world();
    let flags = |state: u16| -> Vec<&'static str> {
        ["north", "east", "south", "west", "up"]
            .into_iter()
            .filter(|flag| get_bool(state, flag))
            .collect()
    };
    // S6: against a plank's west side with air below: east only.
    world.put(F.east(), s("oak_planks"));
    let state = place::get_state(&world, F);
    assert!(is_fire(state));
    assert_eq!(flags(state), ["east"]);
    assert_eq!(age_of(state), 0);
    // Every side that burns, up included; down has no flag.
    world.put(F.west(), s("white_wool"));
    world.put(F.north(), s("oak_log"));
    world.put(F.above(), s("oak_leaves"));
    assert_eq!(
        flags(place::get_state(&world, F)),
        ["north", "east", "west", "up"]
    );
    // A waterlogged flammable block does not burn.
    world.put(F.south(), sw("oak_stairs", &[("waterlogged", "true")]));
    assert_eq!(
        flags(place::get_state(&world, F)),
        ["north", "east", "west", "up"]
    );
    world.put(F.south(), sw("oak_stairs", &[("waterlogged", "false")]));
    assert_eq!(
        flags(place::get_state(&world, F)),
        ["north", "east", "south", "west", "up"]
    );
    // Standing on something sturdy or flammable: no flags.
    world.put(F.below(), s("stone"));
    assert_eq!(place::get_state(&world, F), fire_default());
    world.put(F.below(), s("hay_block"));
    assert_eq!(place::get_state(&world, F), fire_default());
    // Survival follows: a sturdy top, or a neighbour that burns.
    let mut world = fire_world();
    assert!(!place::can_survive(&world, fire_default(), F));
    world.put(F.above(), s("white_wool"));
    assert!(place::can_survive(&world, fire_default(), F));
    world.put(F.above(), 0);
    world.put(F.below(), s("stone"));
    assert!(place::can_survive(&world, fire_default(), F));
    world.put(F.below(), sw("stone_slab", &[("type", "bottom")]));
    assert!(!place::can_survive(&world, fire_default(), F));
    // A shape update refreshes the flags and keeps the age.
    let mut world = fire_world();
    world.put(F.east(), s("oak_planks"));
    world.set_block_default(F, fire_age(6), UpdateFlags::ALL);
    assert_eq!(world.state(F), fire_age(6));
    world.set_block_default(F.west(), s("white_wool"), UpdateFlags::ALL);
    let state = world.state(F);
    assert_eq!(flags(state), ["east", "west"]);
    assert_eq!(age_of(state), 6);
    // The last fuel gone: removed.
    world.set_block_default(F.west(), 0, UpdateFlags::ALL);
    world.set_block_default(F.east(), 0, UpdateFlags::ALL);
    assert_eq!(world.state(F), 0);
}

// ---------------------------------------------------------------------------------------
// TNT
// ---------------------------------------------------------------------------------------

#[test]
fn tnt_burnt_out_primes_and_click_primes() {
    // The burn roll (M10 D18), with Paper's `checkBurnOut`: the TNT is replaced like any
    // block on the fire branch (and not removed on the other branch), then the cell is
    // removed and the TNT primed, so a burnt TNT always leaves air -- never the fire just
    // placed there. The fire's own tick delay draws from the level random too.
    let tnt = s("tnt");
    let mut hits = 0;
    let mut fire_hits = 0;
    for trial in 0..300 {
        let mut world = fire_world();
        // Stone under the TNT, as in a real burn-out: the fire branch's fire survives there.
        world.put(F.east().below(), s("stone"));
        world.put(F.east(), tnt);
        seed(&mut world, trial);
        let writes_before = world.changed().iter().filter(|&&c| c == F.east()).count();
        let mut expected = LegacyRandom::new(trial);
        tick::check_burn_out(&mut world, F.east(), 300, 4);
        let burnt = expected.next_int_bounded(300) < 100;
        let mut fire_branch = false;
        if burnt {
            hits += 1;
            if expected.next_int_bounded(14) < 5 {
                fire_branch = true;
                fire_hits += 1;
                let _ = expected.next_int_bounded(5);
            }
        }
        if !burnt {
            assert_eq!(level_random(&world), expected, "trial {trial}");
        }
        let entities = world.context_ref().entities.len();
        let writes = world.changed().iter().filter(|&&c| c == F.east()).count() - writes_before;
        if burnt {
            assert_eq!(world.state(F.east()), 0, "trial {trial}");
            assert_eq!(entities, 1, "trial {trial}");
            // Paper: the fire write plus the removal before priming on the fire branch,
            // only the removal on the other branch.
            assert_eq!(writes, if fire_branch { 2 } else { 1 }, "trial {trial}");
        } else {
            assert_eq!(world.state(F.east()), tnt, "trial {trial}");
            assert_eq!(entities, 0, "trial {trial}");
            assert_eq!(writes, 0, "trial {trial}");
        }
    }
    assert!(hits > 50, "{hits}");
    assert!(fire_hits > 10, "{fire_hits}");
    // `tnt_explodes` false: the TNT still burns away to air (the removal runs before the
    // prime that the gamerule refuses), and nothing primes.
    let mut world = fire_world();
    world.context().rules.tnt_explodes = false;
    world.put(F.east().below(), s("stone"));
    world.put(F.east(), tnt);
    let mut burnt = false;
    for trial in 0..300 {
        seed(&mut world, trial);
        tick::check_burn_out(&mut world, F.east(), 300, 4);
        if world.state(F.east()) != tnt {
            burnt = true;
            break;
        }
    }
    assert!(burnt);
    assert_eq!(world.state(F.east()), 0);
    assert!(world.context_ref().entities.is_empty());

    // Flint and steel or a fire charge on TNT: primed, the block to air, the item used.
    for item in ["flint_and_steel", "fire_charge"] {
        let mut world = fire_world();
        world.put(F, tnt);
        let mut stack = item_stack(item, if item == "fire_charge" { 4 } else { 1 });
        let outcome = dispatch(&mut world, &survival(), &mut stack, top(F));
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client),
            "{item}"
        );
        assert_eq!(world.state(F), 0, "{item}");
        assert_eq!(world.context_ref().entities.len(), 1, "{item}");
        if item == "fire_charge" {
            assert_eq!(stack.count(), 3);
        } else {
            assert_eq!(stack.damage(), 1);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Portals
// ---------------------------------------------------------------------------------------

/// An obsidian frame (corners included) around an inner `width` × `height` area along `axis`
/// whose lowest-coordinate inner block is `origin`.
fn frame(world: &mut MemoryWorld, origin: BlockPos, axis: Axis, width: i32, height: i32) {
    let at = |i: i32, j: i32| match axis {
        Axis::X => p(origin.x + i, origin.y + j, origin.z),
        _ => p(origin.x, origin.y + j, origin.z + i),
    };
    let obsidian = s("obsidian");
    for i in -1..=width {
        world.put(at(i, -1), obsidian);
        world.put(at(i, height), obsidian);
    }
    for j in 0..height {
        world.put(at(-1, j), obsidian);
        world.put(at(width, j), obsidian);
    }
}

fn portal_blocks(
    world: &MemoryWorld,
    from: BlockPos,
    to: BlockPos,
) -> Vec<(BlockPos, &'static str)> {
    let mut found = Vec::new();
    for z in from.z..=to.z {
        for y in from.y..=to.y {
            for x in from.x..=to.x {
                let state = world.state(p(x, y, z));
                if is_portal(state) {
                    found.push((p(x, y, z), get(state, "axis").unwrap()));
                }
            }
        }
    }
    found
}

fn light(world: &mut MemoryWorld, pos: BlockPos) {
    world.set_block_default(pos, fire_default(), UpdateFlags::ALL_IMMEDIATE);
}

#[test]
fn portal_x_first_and_sizes() {
    let origin = p(0, 64, 0);
    // 2 × 3 on the X axis: six portal blocks replace the fire, in x, y order.
    let mut world = fire_world();
    frame(&mut world, origin, Axis::X, 2, 3);
    let before = world.changed().len();
    light(&mut world, origin);
    let blocks = portal_blocks(&world, p(-2, 60, -2), p(3, 70, 2));
    assert_eq!(blocks.len(), 6);
    assert!(blocks.iter().all(|&(_, axis)| axis == "x"));
    let expected: Vec<BlockPos> = (64..67)
        .flat_map(|y| (0..2).map(move |x| p(x, y, 0)))
        .collect();
    assert_eq!(&world.changed()[before..], expected.as_slice());
    assert!(!is_fire(world.state(origin)));
    // 21 × 21: 441 blocks.
    let mut world = fire_world();
    frame(&mut world, origin, Axis::X, 21, 21);
    light(&mut world, p(5, 64, 0));
    assert_eq!(portal_blocks(&world, p(-1, 63, 0), p(22, 86, 0)).len(), 441);
    // 22 wide, 1 wide, 2 high, or something inside: the fire stays.
    for (width, height, obstacle) in [(22, 3, false), (1, 3, false), (2, 2, false), (2, 3, true)] {
        let mut world = fire_world();
        frame(&mut world, origin, Axis::X, width, height);
        if obstacle {
            world.put(p(1, 65, 0), s("stone"));
        }
        light(&mut world, origin);
        assert!(is_fire(world.state(origin)), "{width} × {height}");
        assert!(portal_blocks(&world, p(-1, 63, -1), p(23, 68, 1)).is_empty());
    }
    // A Z frame alone: the Z axis. A cross of both: X first.
    let mut world = fire_world();
    frame(&mut world, origin, Axis::Z, 2, 3);
    light(&mut world, origin);
    let blocks = portal_blocks(&world, p(-1, 63, -1), p(1, 68, 3));
    assert_eq!(blocks.len(), 6);
    assert!(blocks.iter().all(|&(_, axis)| axis == "z"));
    let mut world = fire_world();
    frame(&mut world, origin, Axis::X, 2, 3);
    frame(&mut world, origin, Axis::Z, 2, 3);
    light(&mut world, origin);
    let blocks = portal_blocks(&world, p(-1, 63, -1), p(3, 68, 3));
    assert_eq!(blocks.len(), 6);
    assert!(blocks.iter().all(|&(pos, axis)| axis == "x" && pos.z == 0));
    // Lit from the top of the frame's inside: the shape is found from below.
    let mut world = fire_world();
    frame(&mut world, origin, Axis::X, 3, 4);
    light(&mut world, p(2, 67, 0));
    assert_eq!(portal_blocks(&world, p(-1, 63, 0), p(4, 69, 0)).len(), 12);
    // No portals in the end.
    let mut world = fire_world();
    world.context().environment.infiniburn = "minecraft:infiniburn_end";
    frame(&mut world, origin, Axis::X, 2, 3);
    light(&mut world, origin);
    assert!(is_fire(world.state(origin)));
    // A shape that already holds portal blocks is not empty.
    let mut world = fire_world();
    frame(&mut world, origin, Axis::X, 2, 3);
    world.put(p(1, 66, 0), portal_default());
    assert!(portal::find_empty_portal_shape(&world, origin, Axis::X).is_none());
    let shape = portal::find_any_shape(&world, origin, Axis::X);
    assert_eq!((shape.width, shape.height, shape.portal_blocks), (2, 3, 1));
    assert!(shape.is_valid() && !shape.is_complete());
}

#[test]
fn portal_breaks_with_frame() {
    let origin = p(0, 64, 0);
    let lit = || {
        let mut world = fire_world();
        frame(&mut world, origin, Axis::X, 2, 3);
        light(&mut world, origin);
        assert_eq!(portal_blocks(&world, p(-1, 63, 0), p(2, 67, 0)).len(), 6);
        world
    };
    // A side, the bottom or the top frame block removed: the whole portal goes in the same
    // action.
    for frame_block in [p(-1, 65, 0), p(1, 63, 0), p(0, 67, 0), p(2, 64, 0)] {
        let mut world = lit();
        world.set_block_default(frame_block, 0, UpdateFlags::ALL);
        assert!(
            portal_blocks(&world, p(-1, 63, 0), p(2, 67, 0)).is_empty(),
            "{frame_block:?}"
        );
    }
    // A block placed beside it across its axis changes nothing; a complete shape stays.
    let mut world = lit();
    world.set_block_default(p(0, 65, -1), s("stone"), UpdateFlags::ALL);
    world.set_block_default(p(1, 65, 1), 0, UpdateFlags::ALL);
    assert_eq!(portal_blocks(&world, p(-1, 63, 0), p(2, 67, 0)).len(), 6);
    // A portal block broken inside: the rest follows.
    world.set_block_default(p(1, 65, 0), 0, UpdateFlags::ALL);
    assert!(portal_blocks(&world, p(-1, 63, 0), p(2, 67, 0)).is_empty());
}

// ---------------------------------------------------------------------------------------
// Fire starters
// ---------------------------------------------------------------------------------------

fn item_stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(
        ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
        count,
    )
}

fn survival() -> Placer {
    Placer {
        entity_id: 7,
        uuid: 0xAB,
        mode: GameMode::Survival,
        yaw: 180.0,
        pitch: 30.0,
        eyes: Vec3::new(8.5, 65.62, 11.5),
        feet: Vec3::new(8.5, 64.0, 11.5),
        secondary_use: false,
        op_level: 0,
    }
}

fn creative() -> Placer {
    Placer {
        mode: GameMode::Creative,
        ..survival()
    }
}

fn hit(pos: BlockPos, face: Direction) -> Hit {
    Hit {
        pos,
        face,
        location: Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ),
        inside: false,
    }
}

fn top(pos: BlockPos) -> Hit {
    hit(pos, Direction::Up)
}

/// The item's `useOn` with the use's level random seeded 1.
fn use_on(
    world: &mut MemoryWorld,
    who: &Placer,
    stack: &mut ItemStack,
    at: Hit,
) -> Option<UseOutcome> {
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: who,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        sequences: None,
        hotbar: None,
    };
    starter::use_on(world, &mut context, Hand::Main, stack, at)
}

/// The whole `use_item_on` dispatch with the main hand.
fn dispatch(world: &mut MemoryWorld, who: &Placer, stack: &mut ItemStack, at: Hit) -> UseOutcome {
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: who,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        sequences: None,
        hotbar: None,
    };
    use_item_on(
        world,
        &mut context,
        Hand::Main,
        stack,
        &ItemStack::EMPTY,
        at,
    )
}

/// `(sound, position, pitch, except)` of the sounds in the outbox.
fn sounds(world: &MemoryWorld) -> Vec<(u32, [f64; 3], f32, Option<i32>)> {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match *event {
            WorldEvent::Sound {
                sound,
                pos,
                pitch,
                except,
                ..
            } => Some((sound, pos, pitch, except)),
            _ => None,
        })
        .collect()
}

fn centre(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

#[test]
fn flint_and_steel_places_and_damages() {
    let flint_sound = sound_id(starter::FLINT_AND_STEEL_SOUND).unwrap();
    let pitch = LegacyRandom::new(1).next_float() * 0.4 + 0.8;
    // On stone, through the whole dispatch: fire above, the sound for the others, one point of
    // damage, the fire's first tick.
    let mut world = fire_world();
    world.put(F, s("stone"));
    let mut stack = item_stack("flint_and_steel", 1);
    let outcome = dispatch(&mut world, &survival(), &mut stack, top(F));
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(world.state(F.above()), fire_default());
    assert_eq!(stack.damage(), 1);
    assert_eq!(
        sounds(&world),
        [(flint_sound, centre(F.above()), pitch, Some(7))]
    );
    assert!(world.changed().contains(&F.above()));
    assert!((30..=39).contains(&pending_fire_tick(&world, F.above()).unwrap()));
    // Against a plank's west side with air below (S6): fire[east=true].
    let mut world = fire_world();
    world.put(F, s("oak_planks"));
    let mut stack = item_stack("flint_and_steel", 1);
    use_on(&mut world, &survival(), &mut stack, hit(F, Direction::West)).unwrap();
    assert_eq!(
        world.state(F.west()),
        with_bool(fire_default(), "east", true)
    );
    // On soul soil: soul fire.
    let mut world = fire_world();
    world.put(F, s("soul_soil"));
    let mut stack = item_stack("flint_and_steel", 1);
    use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
    assert_eq!(world.state(F.above()), soul_fire_default());
    assert_eq!(stack.damage(), 1);
    // Creative: no damage.
    let mut world = fire_world();
    world.put(F, s("stone"));
    let mut stack = item_stack("flint_and_steel", 1);
    use_on(&mut world, &creative(), &mut stack, top(F)).unwrap();
    assert_eq!(world.state(F.above()), fire_default());
    assert_eq!(stack.damage(), 0);
    // The last point breaks it.
    let mut world = fire_world();
    world.put(F, s("stone"));
    let mut stack = item_stack("flint_and_steel", 1);
    let max = stack.max_damage().unwrap();
    stack.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(max - 1),
    );
    let outcome = use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
    assert!(stack.is_empty());
    assert_eq!(outcome.replies, [UseReply::ItemBroke { hand: Hand::Main }]);
    // Nowhere to place it: the target is not air, or fire there would not survive.
    let mut world = fire_world();
    world.put(F, s("stone"));
    world.put(F.above(), s("stone"));
    let mut stack = item_stack("flint_and_steel", 1);
    let outcome = use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
    assert_eq!(outcome.result, InteractionResult::Fail);
    let outcome = use_on(&mut world, &survival(), &mut stack, hit(F, Direction::East)).unwrap();
    assert_eq!(outcome.result, InteractionResult::Fail);
    assert_eq!(world.state(F.east()), 0);
    assert_eq!(stack.damage(), 0);
    assert!(world.context_ref().events.events().is_empty());
    // Under the top of an empty frame (fire there would not survive): the portal is lit.
    let mut world = fire_world();
    frame(&mut world, p(0, 64, 0), Axis::X, 2, 3);
    let mut stack = item_stack("flint_and_steel", 1);
    let outcome = use_on(
        &mut world,
        &survival(),
        &mut stack,
        hit(p(1, 67, 0), Direction::Down),
    );
    assert_eq!(
        outcome.unwrap().result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(portal_blocks(&world, p(-1, 63, 0), p(2, 67, 0)).len(), 6);
}

#[test]
fn fire_charge_shrinks() {
    let charge_sound = sound_id(starter::FIRE_CHARGE_SOUND).unwrap();
    let mut random = LegacyRandom::new(1);
    let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
    let mut world = fire_world();
    world.put(F, s("stone"));
    let mut stack = item_stack("fire_charge", 4);
    let outcome = dispatch(&mut world, &survival(), &mut stack, top(F));
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(world.state(F.above()), fire_default());
    assert_eq!(stack.count(), 3);
    // Everyone hears it, the user too.
    assert_eq!(
        sounds(&world),
        [(charge_sound, centre(F.above()), pitch, None)]
    );
    // Creative keeps the charge (the dispatch restores the count).
    let mut world = fire_world();
    world.put(F, s("stone"));
    let mut stack = item_stack("fire_charge", 4);
    dispatch(&mut world, &creative(), &mut stack, top(F));
    assert_eq!(world.state(F.above()), fire_default());
    assert_eq!(stack.count(), 4);
    // A failed use keeps it.
    let mut world = fire_world();
    world.put(F, s("stone"));
    world.put(F.above(), s("stone"));
    let mut stack = item_stack("fire_charge", 4);
    let outcome = use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
    assert_eq!(outcome.result, InteractionResult::Fail);
    assert_eq!(stack.count(), 4);
}

#[test]
fn lights_campfire_candle_cake() {
    let flint_sound = sound_id(starter::FLINT_AND_STEEL_SOUND).unwrap();
    for (name, properties) in [
        ("campfire", vec![("lit", "false")]),
        ("soul_campfire", vec![("lit", "false")]),
        ("candle", vec![("lit", "false"), ("candles", "3")]),
        ("red_candle", vec![("lit", "false")]),
        ("candle_cake", vec![("lit", "false")]),
        ("lime_candle_cake", vec![("lit", "false")]),
    ] {
        for item in ["flint_and_steel", "fire_charge"] {
            let mut world = fire_world();
            let unlit = sw(name, &properties);
            world.put(F, unlit);
            assert!(starter::can_light(unlit), "{name}");
            let mut stack = item_stack(item, 2);
            let outcome = use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
            assert_eq!(
                outcome.result,
                InteractionResult::Success(SwingSource::Client)
            );
            assert_eq!(
                world.state(F),
                with_bool(unlit, "lit", true),
                "{name} {item}"
            );
            assert_eq!(world.state(F.above()), 0, "{name} {item}");
            if item == "flint_and_steel" {
                assert_eq!(stack.damage(), 1);
                assert_eq!(sounds(&world)[0].0, flint_sound);
                assert_eq!(sounds(&world)[0].1, centre(F));
            } else {
                assert_eq!(stack.count(), 1);
            }
        }
    }
    // Lit or waterlogged: not lightable, and fire cannot go on top of them.
    for state in [
        sw("campfire", &[("lit", "true")]),
        sw("campfire", &[("lit", "false"), ("waterlogged", "true")]),
        sw("candle", &[("lit", "false"), ("waterlogged", "true")]),
        sw("candle", &[("lit", "true")]),
        sw("candle_cake", &[("lit", "true")]),
    ] {
        assert!(!starter::can_light(state));
        let mut world = fire_world();
        world.put(F, state);
        let mut stack = item_stack("flint_and_steel", 1);
        let outcome = use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
        assert_eq!(outcome.result, InteractionResult::Fail);
        assert_eq!(world.state(F), state);
    }
    assert!(!starter::can_light(s("cake")));
    assert!(!starter::can_light(s("stone")));
}

#[test]
fn breaking_fire_1009() {
    for fire in [fire_age(5), soul_fire_default()] {
        let mut world = fire_world();
        world.put(F, fire);
        world.behaviour().player_will_destroy(
            &mut world,
            fire,
            F,
            7,
            &plank_items::ItemStack::EMPTY,
        );
        let events: Vec<&WorldEvent> = world.context_ref().events.events().iter().collect();
        assert_eq!(
            events,
            [&WorldEvent::LevelEvent {
                event: EXTINGUISH_EVENT,
                pos: F,
                data: 0,
                global: false,
                except: None,
            }]
        );
    }
    // 26.4 dropped the override: breaking fire sends no 1009.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut world = fire_world();
        world.put(F, fire_age(5));
        world.behaviour().player_will_destroy(
            &mut world,
            fire_age(5),
            F,
            7,
            &plank_items::ItemStack::EMPTY,
        );
        assert!(world.context_ref().events.events().is_empty());
    });
    // Other blocks: no 1009.
    let mut world = fire_world();
    world.put(F, s("stone"));
    world.behaviour().player_will_destroy(
        &mut world,
        s("stone"),
        F,
        7,
        &plank_items::ItemStack::EMPTY,
    );
    assert!(world.context_ref().events.events().is_empty());
}

/// The neighbours of a position, for the tests' layouts.
trait Near: Sized {
    fn offset(self, dx: i32, dy: i32, dz: i32) -> Self;
    fn below(self) -> Self {
        self.offset(0, -1, 0)
    }
    fn above(self) -> Self {
        self.offset(0, 1, 0)
    }
    fn above_n(self, n: i32) -> Self {
        self.offset(0, n, 0)
    }
    fn east(self) -> Self {
        self.offset(1, 0, 0)
    }
    fn west(self) -> Self {
        self.offset(-1, 0, 0)
    }
    fn north(self) -> Self {
        self.offset(0, 0, -1)
    }
    fn south(self) -> Self {
        self.offset(0, 0, 1)
    }
}

impl Near for BlockPos {
    fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        p(self.x + dx, self.y + dy, self.z + dz)
    }
}

// ---------------------------------------------------------------------------------------
// The portal's random tick (zombified piglins)
// ---------------------------------------------------------------------------------------

#[test]
fn portal_random_tick_spawns_zombified_piglin() {
    use crate::world::random::SimpleRandom;

    let seed = (0..10_000)
        .find(|&seed| SimpleRandom::new(seed).next_int_bounded(2000) < 3)
        .unwrap();
    let pos = p(4, 65, 4);
    let floor = p(4, 63, 4);
    let setup = || {
        let mut world = MemoryWorld::new();
        world.put(pos, portal_default());
        world.put(p(4, 64, 4), portal_default());
        world.put(floor, s("stone"));
        world.context().environment.difficulty = 3;
        world.context().environment.nether_portal_spawns_piglin = true;
        world.set_players(vec![player(1, [4.5, 64.0, 4.5], false)]);
        world
    };
    let piglins = |world: &MemoryWorld| {
        world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                crate::entity::types::type_name(entity.base.type_id)
                    == Some("minecraft:zombified_piglin")
            })
            .count()
    };
    let mut world = setup();
    let mut random = SimpleRandom::new(seed);
    portal::random_tick(&mut world, portal_default(), pos, &mut random);
    assert_eq!(piglins(&world), 1);
    // It spawned above the floor (inside the portal) with a mob's portal cooldown.
    let piglin = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            crate::entity::types::type_name(entity.base.type_id)
                == Some("minecraft:zombified_piglin")
        })
        .unwrap();
    assert_eq!(piglin.base.block_pos(), p(4, 64, 4));
    assert_eq!(piglin.base.portal_cooldown, 300);

    // A magma floor: the block's spawn predicate accepts fire-immune types (official
    // 26.3 and 26.4 `Blocks.MAGMA_BLOCK` registration), and the zombified piglin is
    // fire-immune, so the same roll spawns on magma too.
    let mut world = setup();
    world.put(floor, s("magma_block"));
    let mut random = SimpleRandom::new(seed);
    portal::random_tick(&mut world, portal_default(), pos, &mut random);
    assert_eq!(piglins(&world), 1, "magma accepts the fire-immune piglin");

    // Peaceful, monsters off, the attribute off or no player: no spawn.
    for change in 0..4 {
        let mut world = setup();
        match change {
            0 => world.context().environment.difficulty = 0,
            1 => world.context().rules.spawn_monsters = false,
            2 => world.context().environment.nether_portal_spawns_piglin = false,
            _ => world.set_players(Vec::new()),
        }
        let mut random = SimpleRandom::new(seed);
        portal::random_tick(&mut world, portal_default(), pos, &mut random);
        assert_eq!(piglins(&world), 0, "case {change}");
    }
}

/// Paper's portal piglin switches (Spigot `enable-zombie-pigmen-portal-spawns`, on by
/// default; Paper `entities.behavior.nerf-pigmen-from-nether-portals`, off by default):
/// with spawns off the portal roll produces nothing even though monsters are on; with
/// nerf on the piglin still spawns but unaware (`Mob.aware` false, saved as
/// `Bukkit.Aware`).
#[test]
fn portal_piglin_switches() {
    use crate::world::random::SimpleRandom;

    let seed = (0..10_000)
        .find(|&seed| SimpleRandom::new(seed).next_int_bounded(2000) < 3)
        .unwrap();
    let pos = p(4, 65, 4);
    let setup = || {
        let mut world = MemoryWorld::new();
        world.put(pos, portal_default());
        world.put(p(4, 64, 4), portal_default());
        world.put(p(4, 63, 4), s("stone"));
        world.context().environment.difficulty = 3;
        world.context().environment.nether_portal_spawns_piglin = true;
        world.set_players(vec![player(1, [4.5, 64.0, 4.5], false)]);
        world
    };
    let piglin = |world: &MemoryWorld| {
        world
            .context_ref()
            .entities
            .iter()
            .find(|entity| {
                crate::entity::types::type_name(entity.base.type_id)
                    == Some("minecraft:zombified_piglin")
            })
            .map(|entity| match &entity.kind {
                crate::entity::EntityKind::Mob(mob) => mob.mob.aware,
                _ => panic!("the piglin is a mob"),
            })
    };
    // Spawns switched off: nothing, monsters notwithstanding.
    let mut world = setup();
    world
        .context()
        .environment
        .enable_zombie_pigmen_portal_spawns = false;
    let mut random = SimpleRandom::new(seed);
    portal::random_tick(&mut world, portal_default(), pos, &mut random);
    assert_eq!(piglin(&world), None);
    // Nerfed: spawns, unaware.
    let mut world = setup();
    world.context().environment.nerf_pigmen_from_nether_portals = true;
    let mut random = SimpleRandom::new(seed);
    portal::random_tick(&mut world, portal_default(), pos, &mut random);
    assert_eq!(piglin(&world), Some(false));
    // Defaults: spawns, aware.
    let mut world = setup();
    assert!(
        world
            .context_ref()
            .environment
            .enable_zombie_pigmen_portal_spawns
    );
    assert!(
        !world
            .context_ref()
            .environment
            .nerf_pigmen_from_nether_portals
    );
    let mut random = SimpleRandom::new(seed);
    portal::random_tick(&mut world, portal_default(), pos, &mut random);
    assert_eq!(piglin(&world), Some(true));
}

/// MV-B2: 26.4 places fire before its flint and steel sound (after the game event), while
/// lighting a campfire or candle still plays it first; 26.3 always plays first.
///
/// The three records live in three separate outboxes (`changed`, the game events and
/// `events`), so `MemoryWorld` cannot record their interleaving; the test pins the branch
/// decision and, through the shared level random, that the pitch is still the first draw of
/// the use in every mode, with the block, the game event and the sound all happening.
#[test]
fn mv_b2_flint_sound_order_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = |lights: bool| {
        let mut world = fire_world();
        let clicked = if lights {
            with_bool(s("campfire"), "lit", false)
        } else {
            s("stone")
        };
        world.put(F, clicked);
        world.listen(F, 8);
        world.context().random = LegacyRandom::new(1);
        let mut stack = item_stack("flint_and_steel", 1);
        let outcome = use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        let pitch = LegacyRandom::new(1).next_float() * 0.4 + 0.8;
        let played = sounds(&world);
        assert_eq!(played.len(), 1, "one sound");
        assert!((played[0].2 - pitch).abs() < 1e-9, "the first draw");
        assert!(!world.changed().is_empty(), "the block was written");
        assert!(!world.game_events().is_empty(), "the game event was posted");
    };
    run(false);
    run(true);
    assert!(starter::sound_before_block(false), "26.3 fire");
    assert!(starter::sound_before_block(true), "26.3 campfire");
    game_data::with_version(GameVersion::V26_4, || {
        run(false);
        run(true);
        assert!(!starter::sound_before_block(false), "26.4 fire");
        assert!(starter::sound_before_block(true), "26.4 campfire");
    });
}

/// MV-B2: 26.4 plays the flint and steel sound with the player's sound source; 26.3 always
/// uses blocks.
#[test]
fn mv_b2_flint_and_steel_sound_source_in_26_4() {
    use plank_data::{GameVersion, game_data};

    fn source(world: &MemoryWorld) -> Option<crate::world::events::SoundSource> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .find_map(|event| match *event {
                WorldEvent::Sound { source, .. } => Some(source),
                _ => None,
            })
    }

    let mut world = fire_world();
    world.put(F, s("stone"));
    let mut stack = item_stack("flint_and_steel", 1);
    dispatch(&mut world, &survival(), &mut stack, top(F));
    assert_eq!(
        source(&world),
        Some(crate::world::events::SoundSource::Blocks)
    );
    assert_eq!(
        sounds(&world)[0].3,
        Some(7),
        "26.3 excludes the user, whose client plays it"
    );
    game_data::with_version(GameVersion::V26_4, || {
        let mut world = fire_world();
        world.put(F, s("stone"));
        let mut stack = item_stack("flint_and_steel", 1);
        dispatch(&mut world, &survival(), &mut stack, top(F));
        assert_eq!(
            source(&world),
            Some(crate::world::events::SoundSource::Players)
        );
        assert_eq!(sounds(&world)[0].3, None, "26.4 plays it for the user too");
        // Lighting an unlit campfire goes through the same call.
        let mut world = fire_world();
        world.put(F, with_bool(s("campfire"), "lit", false));
        let mut stack = item_stack("flint_and_steel", 1);
        use_on(&mut world, &survival(), &mut stack, top(F)).unwrap();
        assert_eq!(sounds(&world)[0].3, None);
    });
}

/// Gates audit: lighting TNT by hand plays the flint and steel sound as the player in 26.4
/// (`TntBlock.useItemOn`); 26.3 plays none.
#[test]
fn gates_lighting_tnt_plays_the_flint_sound_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let flint = sound_id(starter::FLINT_AND_STEEL_SOUND).unwrap();
    let heard = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            let mut world = fire_world();
            world.put(F, s("tnt"));
            let mut stack = item_stack("flint_and_steel", 1);
            dispatch(&mut world, &survival(), &mut stack, top(F));
            assert_eq!(world.state(F), 0, "primed");
            sounds(&world)
                .iter()
                .filter(|(sound, _, _, except)| *sound == flint && except.is_none())
                .count()
        })
    });
    assert_eq!(heard, [0, 1], "flint sounds (26.3, 26.4)");
}

/// Portal blocks met before the obstruction of a row stay counted, though the row does not count
/// towards the height.
#[test]
fn portal_count_keeps_the_cells_scanned_before_an_obstruction() {
    let origin = p(0, 64, 0);
    let mut world = fire_world();
    frame(&mut world, origin, Axis::X, 2, 4);
    // The top row is walked westward: the portal block is met before the stone.
    world.put(p(1, 67, 0), portal_default());
    world.put(p(0, 67, 0), s("stone"));
    let shape = portal::find_any_shape(&world, origin, Axis::X);
    assert_eq!((shape.width, shape.height, shape.portal_blocks), (2, 0, 1));
}
