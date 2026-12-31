//! Falling blocks tick by tick on [`MemoryWorld::step`] (D17, S1, S7): the fall tick and its
//! delays, the hole and the entity, landings (placement, waterlogging, breaking into items,
//! concrete powder in water), the timeouts, anvil damage and chipping, stalactite columns,
//! scaffolding, brushable blocks, the block-entity data merge and the dragon egg.

use crate::blocks::families::state::in_tag;
use plank_data::blocks::{block, default_state};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::blocks::falling::{
    dragon_egg_attack, fall_delay, is_free, spawn_falling_stalactite, start_falling,
};
use crate::entity::events::EntityEvent;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, block_id};

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// A stone floor at y = 60 over x, z in −4..=12.
fn floor_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -4..=12 {
        for z in -4..=12 {
            world.put(p(x, 60, z), s("stone"));
        }
    }
    world
}

/// The falling blocks of the store, by id.
fn falling_ids(world: &MemoryWorld) -> Vec<i32> {
    let mut ids: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::FallingBlock(_)))
        .map(Entity::id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The items of the store: (position, item name, count).
fn items(world: &MemoryWorld) -> Vec<(Vec3, String, i32)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some((
                e.base.pos,
                item.stack().item().name().to_owned(),
                item.stack().count(),
            )),
            _ => None,
        })
        .collect()
}

fn block_of(world: &MemoryWorld, id: i32) -> FallingBlockEntity {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::FallingBlock(block) => block.clone(),
        other => panic!("not a falling block: {other:?}"),
    }
}

fn base_of(world: &MemoryWorld, id: i32) -> EntityBase {
    world.context_ref().entities.get(id).unwrap().base.clone()
}

fn gone(world: &MemoryWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_none()
}

/// The entity outbox, drained.
fn outbox(world: &mut MemoryWorld) -> Vec<EntityEvent> {
    world.context().events.entities.take()
}

/// The outbox's events other than spawns, drained.
fn landing_events(world: &mut MemoryWorld) -> Vec<EntityEvent> {
    outbox(world)
        .into_iter()
        .filter(|e| !matches!(e, EntityEvent::Spawned { .. }))
        .collect()
}

/// Adds a falling block of `state` at the bottom centre of `pos` (a summon: no start position
/// synched, the defaults of `fall`), returning its id.
fn summon(world: &mut MemoryWorld, state: u16, pos: BlockPos) -> i32 {
    let id = world.context().entity_ids.next();
    let mut entity = new_entity(id, u128::from(id.cast_unsigned()), state, pos);
    entity.base.data = crate::entity::data::SynchedData::default();
    add_fresh_entity(world, entity)
}

/// Steps until the entity `id` is gone (at most `limit` ticks); returns the ticks.
fn step_until_gone(world: &mut MemoryWorld, id: i32, limit: u32) -> u32 {
    for tick in 1..=limit {
        world.step(1);
        if gone(world, id) {
            return tick;
        }
    }
    panic!("falling block {id} still there after {limit} ticks");
}

fn schedule(world: &mut MemoryWorld, pos: BlockPos, delay: i32) {
    let block = block_id(world.state(pos));
    assert!(schedule_tick(
        world,
        TickKind::Block,
        pos,
        block,
        delay,
        TickPriority::Normal,
    ));
}

/// D17: sand placed over air falls at its tick 2 ticks later (`onPlace`); a dragon egg's delay
/// is 5 (`getDelayAfterPlace`; the placement hooks schedule with [`fall_delay`]).
#[test]
fn fall_delay_2_dragon_egg_5() {
    for name in [
        "sand",
        "red_sand",
        "gravel",
        "white_concrete_powder",
        "anvil",
    ] {
        assert_eq!(fall_delay(s(name)), 2, "{name}");
    }
    assert_eq!(fall_delay(s("dragon_egg")), 5);

    let mut world = floor_world();
    let at = p(0, 70, 0);
    assert!(world.set_block_default(at, s("sand"), UpdateFlags::ALL));
    world.step(1);
    assert_eq!(world.state(at), s("sand"));
    assert!(falling_ids(&world).is_empty());
    world.step(1);
    assert_eq!(world.state(at), 0);
    let ids = falling_ids(&world);
    assert_eq!(ids.len(), 1);
    assert_eq!(block_of(&world, ids[0]).state, s("sand"));

    // A dragon egg with its own delay: nothing at 4, the fall at 5.
    let egg = p(4, 70, 4);
    world.put(egg, s("dragon_egg"));
    schedule(&mut world, egg, fall_delay(s("dragon_egg")));
    world.step(4);
    assert_eq!(world.state(egg), s("dragon_egg"));
    world.step(1);
    assert_eq!(world.state(egg), 0);
    assert_eq!(falling_ids(&world).len(), 2);
}

/// D17: `isFree` (air, `#fire`, liquids, replaceable blocks); a block on anything else stays.
#[test]
fn free_below_rules() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for name in [
        "air",
        "fire",
        "soul_fire",
        "water",
        "lava",
        "short_grass",
        "snow",
    ] {
        assert!(is_free(s(name)), "{name} is free");
    }
    for name in ["stone", "oak_slab", "torch", "oak_fence", "glass", "chest"] {
        assert!(!is_free(s(name)), "{name} is not free");
    }
    let mut world = floor_world();
    let cases = [
        ("stone", false),
        ("short_grass", true),
        ("water", true),
        ("oak_slab", false),
    ];
    for (i, (below, _)) in cases.iter().enumerate() {
        let x = i32::try_from(i).unwrap() * 2;
        world.put(p(x, 69, 0), s(below));
        world.put(p(x, 70, 0), s("gravel"));
        schedule(&mut world, p(x, 70, 0), 1);
    }
    world.step(1);
    for (i, (below, falls)) in cases.iter().enumerate() {
        let x = i32::try_from(i).unwrap() * 2;
        assert_eq!(world.state(p(x, 70, 0)) == 0, *falls, "gravel on {below}");
    }
    assert_eq!(falling_ids(&world).len(), 2);
}

/// D17 (S1): `fall` writes the hole first, then adds the entity (its spawn bundle goes out
/// before the hole's broadcast): the entity sits at the cell's bottom centre with its start
/// position synched; a waterlogged block leaves its water and falls dry.
#[test]
fn hole_written_before_entity() {
    let mut world = floor_world();
    let at = p(2, 70, 2);
    world.put(at, s("sand"));
    let id = fall(&mut world, at, s("sand")).unwrap();
    assert_eq!(world.state(at), 0);
    assert_eq!(world.changed(), [at]);
    assert_eq!(outbox(&mut world), [EntityEvent::Spawned { id }]);
    let base = base_of(&world, id);
    assert_eq!(base.pos, Vec3::new(2.5, 70.0, 2.5));
    assert_eq!(base.motion, Vec3::ZERO);
    assert_eq!(base.data.values(), [(DATA_START_POS, start_pos_value(at))]);
    assert_eq!(block_of(&world, id).start_pos, at);

    // A waterlogged stalactite: the water stays in the cell, the entity is dry.
    let wet = sw(
        "pointed_dripstone",
        &[
            ("thickness", "tip"),
            ("vertical_direction", "down"),
            ("waterlogged", "true"),
        ],
    );
    let cell = p(6, 70, 6);
    world.put(cell, wet);
    let id = fall(&mut world, cell, wet).unwrap();
    assert!(state::is_water_source(world.state(cell)));
    assert!(!state::get_bool(block_of(&world, id).state, "waterlogged"));
}

/// D17 (S1, S7): a landing places the block with `setBlockAndUpdate`, then the outbox carries
/// `add_transient_block` (for `block_update` + `add_transient_block` to the viewers) and the
/// removal, in that order; nothing drops.
#[test]
fn landing_transient_block_then_removal() {
    let mut world = floor_world();
    let at = p(0, 64, 0);
    world.put(at, s("sand"));
    let id = fall(&mut world, at, s("sand")).unwrap();
    outbox(&mut world);
    // 3 blocks: gravity 0.04 and drag 0.98, the 13th move reaches the floor.
    assert_eq!(step_until_gone(&mut world, id, 40), 13);
    let landed = p(0, 61, 0);
    assert_eq!(world.state(landed), s("sand"));
    assert_eq!(
        landing_events(&mut world),
        [
            EntityEvent::AddTransientBlock {
                id,
                pos: landed,
                state: s("sand"),
            },
            EntityEvent::Removed {
                id,
                reason: RemovalReason::Discarded,
            },
        ]
    );
    assert!(items(&world).is_empty());
}

/// D17 (S7, S1): a column of five gravel filled over air falls in one step, bottom first, and
/// lands as a stack, bottom first.
#[test]
fn gravel_column_lands_as_a_stack() {
    let mut world = floor_world();
    for y in 66..=70 {
        assert!(world.set_block_default(p(0, y, 0), s("gravel"), UpdateFlags::ALL));
    }
    world.step(2);
    let ids = falling_ids(&world);
    assert_eq!(ids.len(), 5);
    // Spawned bottom first (and already moved once: an entity added during the block ticks
    // ticks in the same tick's entity phase, S1).
    let starts: Vec<i32> = ids
        .iter()
        .map(|&id| block_of(&world, id).start_pos.y)
        .collect();
    assert_eq!(starts, [66, 67, 68, 69, 70]);
    for (&id, start) in ids.iter().zip(starts) {
        let y = base_of(&world, id).pos.y;
        assert!((y - (f64::from(start) - GRAVITY)).abs() < 1e-9, "{y}");
    }
    outbox(&mut world);
    for _ in 0..40 {
        world.step(1);
        if falling_ids(&world).is_empty() {
            break;
        }
    }
    let placed: Vec<BlockPos> = landing_events(&mut world)
        .into_iter()
        .filter_map(|e| match e {
            EntityEvent::AddTransientBlock { pos, .. } => Some(pos),
            _ => None,
        })
        .collect();
    assert_eq!(placed, (61..=65).map(|y| p(0, y, 0)).collect::<Vec<_>>());
    for y in 61..=65 {
        assert_eq!(world.state(p(0, y, 0)), s("gravel"));
    }
}

/// D17 (S7): a block with `waterlogged` landing in a water source is waterlogged; sand
/// replaces the source; flowing water is replaced without waterlogging.
#[test]
fn waterlogged_landing() {
    let mut world = floor_world();
    let slab = sw("oak_slab", &[("type", "bottom"), ("waterlogged", "false")]);
    let wet_slab = sw("oak_slab", &[("type", "bottom"), ("waterlogged", "true")]);
    world.put(p(0, 61, 0), s("water"));
    world.put(p(3, 61, 0), s("water"));
    world.put(p(6, 61, 0), sw("water", &[("level", "3")]));
    let a = summon(&mut world, slab, p(0, 64, 0));
    let b = summon(&mut world, s("sand"), p(3, 64, 0));
    let c = summon(&mut world, slab, p(6, 64, 0));
    world.step(20);
    for id in [a, b, c] {
        assert!(gone(&world, id));
    }
    assert_eq!(world.state(p(0, 61, 0)), wet_slab);
    assert_eq!(world.state(p(3, 61, 0)), s("sand"));
    assert_eq!(world.state(p(6, 61, 0)), slab);
}

/// D17 (S7): sand falling into a torch's cell, or onto a bottom slab, breaks into its item at
/// the entity's position; the torch and the slab stay. Without `DropItem` nothing drops.
#[test]
fn torch_drops_item() {
    let mut world = floor_world();
    let torch = p(2, 61, 0);
    let slab_pos = p(5, 61, 0);
    let slab = sw("oak_slab", &[("type", "bottom"), ("waterlogged", "false")]);
    world.put(torch, s("torch"));
    world.put(slab_pos, slab);
    let a = summon(&mut world, s("sand"), p(2, 65, 0));
    let b = summon(&mut world, s("sand"), p(5, 65, 0));
    // The slab's top is half a block higher: that sand breaks first.
    step_until_gone(&mut world, b, 40);
    let dropped = items(&world);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].0, Vec3::new(5.5, 61.5, 0.5));
    assert_eq!(dropped[0].1, "minecraft:sand");
    assert!(!gone(&world, a));
    step_until_gone(&mut world, a, 40);
    let dropped = items(&world);
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    assert!(
        dropped
            .iter()
            .any(|i| i.0 == Vec3::new(2.5, 61.0, 0.5) && i.1 == "minecraft:sand"),
        "{dropped:?}"
    );
    assert_eq!(world.state(torch), s("torch"));
    assert_eq!(world.state(slab_pos), slab);

    let mut world = floor_world();
    world.put(torch, s("torch"));
    let c = summon(&mut world, s("sand"), p(2, 65, 0));
    with_falling(&mut world, c, |_, block| block.drop_item = false);
    step_until_gone(&mut world, c, 40);
    assert!(items(&world).is_empty());
    assert_eq!(world.state(torch), s("torch"));
}

/// D17 (S7): concrete powder hardens at the top layer of a pool, falling from rest or so fast
/// that it skips the top layer within one tick (the source-only ray finds it); the water
/// below stays.
#[test]
fn concrete_powder_clip() {
    for fast in [false, true] {
        let mut world = floor_world();
        for y in 61..=63 {
            world.put(p(0, y, 0), s("water"));
        }
        let id = summon(&mut world, s("white_concrete_powder"), p(0, 72, 0));
        if fast {
            // From 66.5 at 2 blocks per tick: 64.46, then 62.42 (inside the second layer).
            with_falling(&mut world, id, |base, _| {
                base.pos = Vec3::new(0.5, 66.5, 0.5);
                base.motion = Vec3::new(0.0, -2.0, 0.0);
            });
            world.context().entities.moved(id);
        }
        step_until_gone(&mut world, id, 40);
        assert_eq!(world.state(p(0, 63, 0)), s("white_concrete"), "fast {fast}");
        assert_eq!(world.state(p(0, 62, 0)), s("water"), "fast {fast}");
        assert_eq!(world.state(p(0, 61, 0)), s("water"), "fast {fast}");
        for y in 64..=72 {
            assert_eq!(world.state(p(0, y, 0)), 0, "fast {fast}, y {y}");
        }
    }
}

/// D17: a falling block in the air expires after 600 ticks with its item (Paper's
/// `Paper.AutoExpire` false keeps it); at `min_y` it expires after 100.
#[test]
fn timeouts_100_600() {
    let mut world = floor_world();
    let air = summon(&mut world, s("sand"), p(0, 100, 0));
    let kept = summon(&mut world, s("sand"), p(4, 100, 0));
    let low = summon(&mut world, s("gravel"), p(8, -64, 0));
    let quiet = summon(&mut world, s("gravel"), p(8, -64, 4));
    for id in [air, kept, low, quiet] {
        with_falling(&mut world, id, |base, _| base.no_gravity = true);
    }
    with_falling(&mut world, kept, |base, _| {
        base.unknown.insert("Paper.AutoExpire", false);
    });
    with_falling(&mut world, quiet, |_, block| block.drop_item = false);
    world.step(100);
    assert!(!gone(&world, low));
    world.step(1);
    assert!(gone(&world, low));
    assert!(gone(&world, quiet));
    let dropped = items(&world);
    assert_eq!(dropped.len(), 1, "only the dropping one: {dropped:?}");
    assert_eq!(dropped[0].1, "minecraft:gravel");
    world.step(499);
    assert_eq!(block_of(&world, air).time, 600);
    world.step(1);
    assert!(gone(&world, air));
    assert!(!gone(&world, kept));
    let names: Vec<String> = items(&world).into_iter().map(|i| i.1).collect();
    assert!(names.contains(&"minecraft:sand".to_owned()), "{names:?}");
}

/// D17 (S7 amendment): a falling anvil hurts the players in its box with
/// `min(floor(blocks × 2), 40)` (`falling_anvil` damage), sends level event 1031 when it lands, and
/// chips with `0.05 + 0.05 × blocks` on the entity random. The counted blocks of a 5-block
/// drop are pinned from the fall distance `Entity.move` accumulated.
#[test]
fn anvil_damage_and_chip() {
    let mut world = floor_world();
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.5, 61.0, 0.5)));
    world.put(p(0, 66, 0), s("anvil"));
    let id = start_falling(&mut world, s("anvil"), p(0, 66, 0)).unwrap();
    let falling = block_of(&world, id);
    assert!(falling.hurt_entities);
    assert!((falling.fall_damage_per_distance - 2.0).abs() < f32::EPSILON);
    assert_eq!(falling.fall_damage_max, 40);
    outbox(&mut world);
    step_until_gone(&mut world, id, 40);
    // The pin: the moves of a 5-block drop, summed as floats, count 4 blocks (8 damage).
    let health = world.living(1000).unwrap().health;
    let blocks = (20.0 - health) / 2.0;
    assert!((blocks - 4.0).abs() < f32::EPSILON, "health {health}");
    let landed = world.state(p(0, 61, 0));
    assert!(in_tag(landed, "minecraft:anvil"));
    let events = landing_events(&mut world);
    assert!(
        events.contains(&EntityEvent::LevelEvent {
            event: 1031,
            pos: p(0, 61, 0),
            data: 0
        }),
        "{events:?}"
    );

    // The rule per seed: chipped exactly when the entity random's next float is below the
    // chance of the counted blocks (4 for a fall distance of 5: 0.25).
    // (Spread seeds: the first float of nearby Java seeds is nearly the same.)
    let mut seeds = JavaRandom::new(42);
    let mut chipped = 0;
    for _ in 0..200 {
        let seed = seeds.next_long();
        let mut world = floor_world();
        let id = summon(&mut world, s("anvil"), p(0, 70, 0));
        with_falling(&mut world, id, |_, block| block.set_hurts_entities(2.0, 40));
        world.context().entity_random = JavaRandom::new(seed);
        cause_fall_damage(&mut world, id, 5.0);
        let expected = JavaRandom::new(seed).next_float() < chip_chance(counted_blocks(5.0));
        let state = block_of(&world, id).state;
        assert_eq!(
            state == s("chipped_anvil"),
            expected,
            "seed {seed}: {}",
            state::name(state)
        );
        chipped += i32::from(expected);
    }
    assert!((30..=70).contains(&chipped), "{chipped} of 200 at 0.25");

    // A summoned anvil (`FallHurtAmount 0`, S7) never chips and draws nothing.
    let mut world = floor_world();
    let id = summon(&mut world, s("anvil"), p(0, 70, 0));
    with_falling(&mut world, id, |_, block| block.hurt_entities = true);
    world.context().entity_random = JavaRandom::new(7);
    cause_fall_damage(&mut world, id, 30.0);
    assert_eq!(block_of(&world, id).state, s("anvil"));
    assert_eq!(
        world.context().entity_random.next_float().to_bits(),
        JavaRandom::new(7).next_float().to_bits()
    );

    // A damaged anvil that chips is cancelled: it breaks on landing (1029, no item).
    let id = summon(&mut world, s("damaged_anvil"), p(4, 70, 0));
    with_falling(&mut world, id, |_, block| block.set_hurts_entities(2.0, 40));
    let mut seeds = JavaRandom::new(42);
    let seed = std::iter::repeat_with(|| seeds.next_long())
        .take(50)
        .find(|&seed| JavaRandom::new(seed).next_float() < chip_chance(9))
        .unwrap();
    world.context().entity_random = JavaRandom::new(seed);
    cause_fall_damage(&mut world, id, 10.0);
    assert!(block_of(&world, id).cancel_drop);
    assert_eq!(block_of(&world, id).state, s("damaged_anvil"));
    outbox(&mut world);
    step_until_gone(&mut world, id, 60);
    assert_eq!(world.state(p(4, 61, 0)), 0);
    assert!(items(&world).is_empty());
    assert!(
        landing_events(&mut world).contains(&EntityEvent::LevelEvent {
            event: 1029,
            pos: p(4, 61, 0),
            data: 0
        })
    );
}

/// D17 amendment, pinned against Paper by the entity suite's anvil chip rates: the float moves
/// end a 3-block drop just above 3 and 6- and 11-block drops just below 6 and 11, so they count
/// 3, 5 and 10 blocks (read from the damage at 1 per block).
#[test]
fn anvil_drop_counted_blocks() {
    for (k, blocks) in [(3, 3.0_f32), (6, 5.0), (11, 10.0)] {
        let mut world = floor_world();
        world.add_player(PlayerFacts::standing(1000, Vec3::new(0.5, 61.0, 0.5)));
        let id = summon(&mut world, s("anvil"), p(0, 61 + k, 0));
        with_falling(&mut world, id, |_, block| block.set_hurts_entities(1.0, 40));
        step_until_gone(&mut world, id, 60);
        let health = world.living(1000).unwrap().health;
        assert!(
            ((20.0 - health) - blocks).abs() < f32::EPSILON,
            "{k}-block drop: health {health}"
        );
    }
}

/// The counted blocks and the damage formula (`Mth.ceil(d − 1)`, the floor, the cap).
#[test]
fn counted_blocks_and_damage() {
    assert_eq!(counted_blocks(0.5), 0);
    assert_eq!(counted_blocks(1.0), 0);
    assert_eq!(counted_blocks(1.01), 1);
    assert_eq!(counted_blocks(5.0), 4);
    assert_eq!(counted_blocks(5.000_000_1), 5);
    assert!((fall_damage(4, 2.0, 40) - 8.0).abs() < f32::EPSILON);
    assert!((fall_damage(3, 1.5, 40) - 4.0).abs() < f32::EPSILON);
    assert!((fall_damage(30, 2.0, 40) - 40.0).abs() < f32::EPSILON);
    assert!((chip_chance(4) - 0.25).abs() < 1e-6);
    assert_eq!(damaged_anvil(s("anvil")), Some(s("chipped_anvil")));
    assert_eq!(damaged_anvil(s("chipped_anvil")), Some(s("damaged_anvil")));
    assert_eq!(damaged_anvil(s("damaged_anvil")), None);
    let east = sw("anvil", &[("facing", "east")]);
    assert_eq!(
        state::get(damaged_anvil(east).unwrap(), "facing"),
        Some("east")
    );
}

/// D17: a stalactite column falls from the ticked block down, top first, in one go; only the
/// tip hurts (`max(1 + top − tip, 6)` per block); each breaks on the floor with 1045 and its
/// item.
#[test]
fn stalactite_column_falls() {
    let drip = |thickness: &str| {
        sw(
            "pointed_dripstone",
            &[
                ("thickness", thickness),
                ("vertical_direction", "down"),
                ("waterlogged", "false"),
            ],
        )
    };
    let mut world = floor_world();
    world.put(p(0, 71, 0), drip("base"));
    world.put(p(0, 70, 0), drip("frustum"));
    world.put(p(0, 69, 0), drip("tip"));
    let ids = spawn_falling_stalactite(&mut world, drip("base"), p(0, 71, 0));
    assert_eq!(ids.len(), 3);
    let ys: Vec<f64> = ids.iter().map(|&id| base_of(&world, id).pos.y).collect();
    assert_eq!(ys, [71.0, 70.0, 69.0]);
    for y in 69..=71 {
        assert_eq!(world.state(p(0, y, 0)), 0);
    }
    assert!(!block_of(&world, ids[0]).hurt_entities);
    assert!(!block_of(&world, ids[1]).hurt_entities);
    let tip = block_of(&world, ids[2]);
    assert!(tip.hurt_entities);
    assert!((tip.fall_damage_per_distance - 6.0).abs() < f32::EPSILON);
    outbox(&mut world);
    world.step(40);
    assert!(falling_ids(&world).is_empty());
    let breaks = landing_events(&mut world)
        .into_iter()
        .filter(|e| matches!(e, EntityEvent::LevelEvent { event: 1045, .. }))
        .count();
    assert_eq!(breaks, 3);
    // Three dripstone items (merged on the floor).
    let dropped = items(&world);
    assert!(dropped.iter().all(|i| i.1 == "minecraft:pointed_dripstone"));
    assert_eq!(dropped.iter().map(|i| i.2).sum::<i32>(), 3);
    for y in 61..=71 {
        assert_eq!(world.state(p(0, y, 0)), 0);
    }

    // A tall column: the tip's damage per block counts from the ticked block.
    let mut world = floor_world();
    for y in 70..=79 {
        let thickness = if y == 70 { "tip" } else { "middle" };
        world.put(p(4, y, 4), drip(thickness));
    }
    let ids = spawn_falling_stalactite(&mut world, drip("middle"), p(4, 79, 4));
    assert_eq!(ids.len(), 10);
    let tip = block_of(&world, ids[9]);
    assert!((tip.fall_damage_per_distance - 10.0).abs() < f32::EPSILON);
}

/// D17: a scaffolding whose distance is already 7 falls at its tick and lands on the floor,
/// where its next tick recomputes it.
#[test]
fn scaffolding_distance_7_falls() {
    let mut world = floor_world();
    let at = p(0, 66, 0);
    world.put(
        at,
        sw(
            "scaffolding",
            &[
                ("distance", "7"),
                ("bottom", "true"),
                ("waterlogged", "false"),
            ],
        ),
    );
    schedule(&mut world, at, 1);
    world.step(1);
    assert_eq!(world.state(at), 0);
    let ids = falling_ids(&world);
    assert_eq!(ids.len(), 1);
    let id = ids[0];
    assert_eq!(
        state::name(block_of(&world, id).state),
        "minecraft:scaffolding"
    );
    step_until_gone(&mut world, id, 40);
    world.step(2);
    let placed = world.state(p(0, 61, 0));
    assert_eq!(state::name(placed), "minecraft:scaffolding");
    assert_eq!(state::get_int(placed, "distance"), Some(0));
}

/// D17: suspicious sand never lands: it breaks with level event 2001 (its state) at the cell
/// of the entity's centre, and drops nothing.
#[test]
fn brushable_breaks_2001() {
    let mut world = floor_world();
    let sus = s("suspicious_sand");
    world.put(p(0, 64, 0), sus);
    let id = start_falling(&mut world, sus, p(0, 64, 0)).unwrap();
    assert!(block_of(&world, id).cancel_drop);
    outbox(&mut world);
    step_until_gone(&mut world, id, 40);
    assert_eq!(world.state(p(0, 61, 0)), 0);
    assert!(items(&world).is_empty());
    assert_eq!(
        landing_events(&mut world),
        [
            EntityEvent::Removed {
                id,
                reason: RemovalReason::Discarded,
            },
            EntityEvent::LevelEvent {
                event: 2001,
                pos: p(0, 61, 0),
                data: i32::from(sus),
            },
        ]
    );
}

/// D17, D2: `TileEntityData` merges into a landed block entity (a chest's name; the position
/// stays), except for game-master blocks (Paper's filter).
#[test]
fn game_master_data_filtered() {
    assert!(is_game_master_block(s("command_block")));
    assert!(is_game_master_block(s("structure_block")));
    assert!(is_game_master_block(s("jigsaw")));
    assert!(!is_game_master_block(s("chest")));

    let mut world = floor_world();
    let chest = summon(&mut world, s("chest"), p(0, 63, 0));
    let command = summon(&mut world, s("command_block"), p(4, 63, 0));
    let data = Compound::new()
        .with("CustomName", "\"Loot\"")
        .with("Command", "say hi")
        .with("x", 99);
    for id in [chest, command] {
        with_falling(&mut world, id, |_, block| {
            block.block_data = Some(data.clone());
        });
    }
    world.step(20);
    assert_eq!(world.state(p(0, 61, 0)), s("chest"));
    assert_eq!(world.state(p(4, 61, 0)), s("command_block"));
    let chest_nbt = &world.block_entity(p(0, 61, 0)).unwrap().nbt;
    assert_eq!(chest_nbt.string("CustomName"), Some("\"Loot\""));
    assert_eq!(chest_nbt.get("x"), Some(&Tag::Int(0)));
    // The game-master data is dropped whole: the landed block is a fresh command block
    // entity, whose Command is the empty default (and no custom name survives).
    let command_nbt = &world.block_entity(p(4, 61, 0)).unwrap().nbt;
    assert_eq!(command_nbt.string("Command"), Some(""));
    assert_eq!(command_nbt.get("CustomName"), None);
}

/// D17 (should): the dragon egg teleports on attack to an air cell within ±15 laterally and
/// ±7 vertically; walled in by stone it stays.
#[test]
fn dragon_egg_teleport() {
    let mut world = floor_world();
    let egg = p(4, 62, 4);
    world.put(egg, s("dragon_egg"));
    dragon_egg_attack(&mut world, s("dragon_egg"), egg);
    assert_eq!(world.state(egg), 0);
    let mut found = Vec::new();
    for x in -11..=19 {
        for y in 55..=69 {
            for z in -11..=19 {
                if world.state(p(x, y, z)) == s("dragon_egg") {
                    found.push(p(x, y, z));
                }
            }
        }
    }
    assert_eq!(found.len(), 1, "{found:?}");

    let mut world = MemoryWorld::new();
    for x in -16..=16 {
        for y in 50..=70 {
            for z in -16..=16 {
                world.put(p(x, y, z), s("stone"));
            }
        }
    }
    let egg = p(0, 60, 0);
    world.put(egg, s("dragon_egg"));
    dragon_egg_attack(&mut world, s("dragon_egg"), egg);
    assert_eq!(world.state(egg), s("dragon_egg"));
}

/// The drag is `getAirDrag`, the float 0.98 widened: one tick of a falling sand leaves
/// −0.04 × 0.9800000190734863 (M10 W5: the counted anvil blocks then match Paper's).
#[test]
fn drag_is_the_float_0_98() {
    let mut world = floor_world();
    let id = summon(&mut world, s("sand"), p(0, 70, 0));
    world.step(1);
    assert_eq!(base_of(&world, id).motion.y, -0.039_200_000_762_939_45);
}

/// A falling anvil that breaks on landing (on a torch) drops the stage it started the tick
/// with, even when the landing's fall damage chipped it (M10 W5, the world lab's `drop`).
#[test]
fn broken_anvil_drops_its_start_stage() {
    let mut seeds = JavaRandom::new(42);
    let seed = std::iter::repeat_with(|| seeds.next_long())
        .take(200)
        .find(|&seed| JavaRandom::new(seed).next_float() < 0.1)
        .unwrap();
    let mut world = floor_world();
    world.put(p(2, 61, 0), s("torch"));
    let id = summon(&mut world, s("anvil"), p(2, 66, 0));
    with_falling(&mut world, id, |_, block| block.set_hurts_entities(2.0, 40));
    world.context().entity_random = JavaRandom::new(seed);
    // The landing tick's move chips it (the first draw of the entity random).
    let mut chipped = false;
    for _ in 0..40 {
        world.step(1);
        if gone(&world, id) {
            break;
        }
        chipped |= block_of(&world, id).state == s("chipped_anvil");
    }
    assert!(gone(&world, id));
    assert!(!chipped, "chipped before the landing tick");
    let dropped = items(&world);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].1, "minecraft:anvil");
    assert_eq!(world.state(p(2, 61, 0)), s("torch"));
}

/// 26.4 runs the falling block's fall step in the block effects pass after the move: the
/// anvil still hurts the player in its box and sends its landing event.
#[test]
fn mv_b2_anvil_damage_in_26_4() {
    use plank_data::{GameVersion, game_data};

    game_data::with_version(GameVersion::V26_4, || {
        let mut world = floor_world();
        world.add_player(PlayerFacts::standing(1000, Vec3::new(0.5, 61.0, 0.5)));
        world.put(p(0, 66, 0), s("anvil"));
        let id = start_falling(&mut world, s("anvil"), p(0, 66, 0)).unwrap();
        outbox(&mut world);
        step_until_gone(&mut world, id, 40);
        let health = world.living(1000).unwrap().health;
        assert!(health < 20.0, "the anvil hurt the player: {health}");
        let landed = world.state(p(0, 61, 0));
        assert!(in_tag(landed, "minecraft:anvil"));
        let events = landing_events(&mut world);
        assert!(
            events.contains(&EntityEvent::LevelEvent {
                event: 1031,
                pos: p(0, 61, 0),
                data: 0
            }),
            "{events:?}"
        );
    });
}

/// The health of the stored mob `id`.
fn mob_health(world: &MemoryWorld, id: i32) -> f32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        other => panic!("not a mob: {other:?}"),
    }
}

/// `causeFallDamage` (`getEntities(this, box, NO_CREATIVE_OR_SPECTATOR and
/// LIVING_ENTITY_STILL_ALIVE)`): a cow in the falling anvil's box takes the fall damage
/// beside the survival player, a creative player and an item entity in the same box take
/// none, and the stalactite's damage type reaches the mob too.
#[test]
fn fall_damage_hurts_mobs_in_the_box() {
    let mut world = floor_world();
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.5, 70.0, 0.5)));
    let mut creative = PlayerFacts::standing(1001, Vec3::new(0.5, 70.0, 0.5));
    creative.game_mode = plank_types::GameMode::Creative;
    world.add_player(creative);
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 70.0, 0.5));
    let item = crate::entity::item::spawn(
        &mut world,
        plank_items::ItemStack::of(
            plank_items::ItemId::from_name("minecraft:stone").unwrap(),
            1,
        ),
        &crate::entity::item::SpawnSpec {
            pos: [0.5, 70.0, 0.5],
            motion: [0.0, 0.0, 0.0],
            pickup_delay: 0,
            thrower: None,
        },
    )
    .unwrap();
    let id = summon(&mut world, s("anvil"), p(0, 70, 0));
    with_falling(&mut world, id, |_, block| block.set_hurts_entities(2.0, 40));
    outbox(&mut world);
    // A fall of 5 counts 4 blocks: 4 × 2 = 8 damage, from the anvil itself.
    cause_fall_damage(&mut world, id, 5.0);
    assert_eq!(
        mob_health(&world, cow),
        2.0,
        "the cow took the anvil's damage"
    );
    let events = outbox(&mut world);
    assert!(
        events.iter().any(|e| matches!(
            e,
            EntityEvent::PlayerHurt { target: 1000, amount, source }
            if (*amount - 8.0).abs() < f32::EPSILON && source.kind == "minecraft:falling_anvil"
        )),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EntityEvent::PlayerHurt { target: 1001, .. })),
        "the creative player is spared: {events:?}"
    );
    match &world.context_ref().entities.get(item).unwrap().kind {
        EntityKind::Item(item) => assert_eq!(item.health, 5, "the item is untouched"),
        other => panic!("not an item: {other:?}"),
    }

    // The stalactite: same reach, its own damage type and 1 per block.
    let mut world = floor_world();
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 70.0, 0.5));
    let drip = sw(
        "pointed_dripstone",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    let id = summon(&mut world, drip, p(0, 70, 0));
    with_falling(&mut world, id, |_, block| block.set_hurts_entities(1.0, 40));
    cause_fall_damage(&mut world, id, 5.0);
    assert_eq!(
        mob_health(&world, cow),
        6.0,
        "the cow took the stalactite's damage"
    );
}

/// A player's hurt from a falling block is applied after the block entity is gone, so the
/// source carries the block's position (`DamageSource.getSourcePosition` reads it from the
/// entity object).
#[test]
fn a_players_hurt_carries_the_falling_blocks_position() {
    let mut world = floor_world();
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.5, 61.0, 0.5)));
    let id = summon(&mut world, s("anvil"), p(0, 61, 0));
    with_falling(&mut world, id, |_, block| block.set_hurts_entities(2.0, 40));
    let at = base_of(&world, id).pos;
    outbox(&mut world);
    cause_fall_damage(&mut world, id, 5.0);
    let positions: Vec<Option<Vec3>> = outbox(&mut world)
        .into_iter()
        .filter_map(|event| match event {
            EntityEvent::PlayerHurt { source, .. } => Some(source.position),
            _ => None,
        })
        .collect();
    assert_eq!(positions, [Some(at)]);
}

// =============================================================================================
// End portals
// =============================================================================================

/// Sand one tick above the floor, fast enough to enter the portal block and land in that same
/// tick. The portal is the cell beside it, which the box reaches: the landing cell stays air.
fn into_the_portal(open: bool, end_loaded: bool) -> (MemoryWorld, i32, bool) {
    let mut world = floor_world();
    let environment = &mut world.context().environment;
    environment
        .unsupported
        .allow_unsafe_end_portal_teleportation = open;
    environment.end_loaded = end_loaded;
    world.put(p(1, 61, 0), s("end_portal"));
    let id = summon(&mut world, s("sand"), p(0, 63, 0));
    let base = &mut world.context().entities.get_mut(id).unwrap().base;
    base.pos.x = 0.6;
    base.motion.y = -2.0;
    world.step(1);
    let travels = landing_events(&mut world)
        .iter()
        .any(|e| matches!(e, EntityEvent::Portal { id: moved, .. } if *moved == id));
    (world, id, travels)
}

#[test]
fn a_block_that_enters_an_end_portal_and_lands_travels() {
    let (world, id, travels) = into_the_portal(false, true);
    assert!(travels);
    assert!(!gone(&world, id));
    assert_eq!(world.state(p(0, 61, 0)), 0);
    assert!(items(&world).is_empty());
}

#[test]
fn open_end_portal_lands_the_block_and_sends_it_too() {
    let (world, id, travels) = into_the_portal(true, true);
    assert!(travels);
    assert_eq!(world.state(p(0, 61, 0)), s("sand"));
    assert_eq!(block_of(&world, id).state, s("sand"));
}

#[test]
fn without_an_end_the_block_just_lands() {
    for open in [false, true] {
        let (world, id, travels) = into_the_portal(open, false);
        assert!(!travels);
        assert!(gone(&world, id));
        assert_eq!(world.state(p(0, 61, 0)), s("sand"));
    }
}
