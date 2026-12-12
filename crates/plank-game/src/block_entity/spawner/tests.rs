use std::sync::Arc;

use plank_types::Vec3;
use plank_world::BlockEntity;

use super::*;
use crate::hooks::{GameHooks, Scope};
use crate::world::events::WorldEvent;
use crate::world::{PlayerFacts, memory::MemoryWorld};

const POS: BlockPos = BlockPos::new(0, 64, 0);

#[derive(Debug)]
struct PreHooks(PreSpawnDecision);

impl GameHooks for PreHooks {
    fn active(&self) -> bool {
        true
    }

    fn pre_entity_spawn(&self, _scope: Scope, _event: &PreEntitySpawn) -> PreSpawnDecision {
        self.0
    }
}

/// A spawner at [`POS`] with `nbt`, a stone floor at y 63 around it, a dark sky and a player
/// next to it.
#[allow(clippy::needless_pass_by_value, reason = "tests build the NBT inline")]
fn world_with(nbt: Compound) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let state = plank_data::blocks::default_state("minecraft:spawner").unwrap();
    world.put(POS, state);
    let mut entity = BlockEntity::new_at(
        plank_world::expected_block_entity(state).unwrap(),
        POS.x,
        POS.y,
        POS.z,
    )
    .unwrap();
    for (key, value) in nbt.iter() {
        entity.nbt.insert(key, value.clone());
    }
    world.put_block_entity(POS, entity);
    world.fill_sky_light(0);
    world.add_player(PlayerFacts::standing(1000, Vec3::new(8.5, 64.0, 0.5)));
    world.context().environment.difficulty = 2;
    world
}

fn zombie_data() -> Compound {
    Compound::new().with("entity", Compound::new().with("id", "minecraft:zombie"))
}

fn nbt(world: &MemoryWorld) -> &Compound {
    &world.block_entity(POS).unwrap().nbt
}

fn mobs(world: &MemoryWorld) -> usize {
    world.context_ref().entities.len()
}

fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos)> {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match *event {
            WorldEvent::LevelEvent { event, pos, .. } => Some((event, pos)),
            _ => None,
        })
        .collect()
}

#[test]
fn m11b_spawner_defaults_and_codec_round_trip() {
    let empty = Spawner::decode(&Compound::new());
    assert_eq!(empty.delay, 20);
    assert_eq!(empty.min_delay, 200);
    assert_eq!(empty.max_delay, 800);
    assert_eq!(empty.spawn_count, 4);
    assert_eq!(empty.max_nearby, 6);
    assert_eq!(empty.required_player_range, 16);
    assert_eq!(empty.spawn_range, 4);
    assert_eq!(empty.spawn_data, None);
    // A missing list is vanilla's one-entry list of an empty spawn data.
    assert_eq!(
        empty.potentials,
        vec![(1, Compound::new().with("entity", Compound::new()))]
    );
    assert_eq!(Spawner::default().delay, 20);

    let mut out = Compound::new()
        .with("Unknown", 7)
        .with("Paper.Delay", 99_999);
    let spawner = Spawner {
        delay: 12,
        min_delay: 40_000,
        max_delay: 50_000,
        spawn_data: Some(zombie_data()),
        ..Spawner::default()
    };
    spawner.encode(&mut out);
    assert_eq!(out.int("Unknown"), Some(7));
    assert_eq!(out.get("Delay"), Some(&Tag::Short(12)));
    assert_eq!(out.get("Paper.Delay"), None, "a stale override would win");
    assert_eq!(out.get("MinSpawnDelay"), Some(&Tag::Short(i16::MAX)));
    assert_eq!(out.get("Paper.MinSpawnDelay"), Some(&Tag::Int(40_000)));
    assert_eq!(out.get("Paper.MaxSpawnDelay"), Some(&Tag::Int(50_000)));
    assert_eq!(out.get("SpawnCount"), Some(&Tag::Short(4)));
    assert_eq!(out.get("SpawnPotentials"), Some(&Tag::List(Vec::new())));
    let back = Spawner::decode(&out);
    assert_eq!(back.delay, 12);
    assert_eq!(back.min_delay, 40_000);
    assert_eq!(back.max_delay, 50_000);
    assert_eq!(back.spawn_data, Some(zombie_data()));

    let long = Spawner {
        delay: 70_000,
        ..Spawner::default()
    };
    let mut out = Compound::new();
    long.encode(&mut out);
    assert_eq!(out.get("Paper.Delay"), Some(&Tag::Int(70_000)));
    assert_eq!(out.get("Delay"), Some(&Tag::Short(i16::MAX)));
    assert_eq!(Spawner::decode(&out).delay, 70_000);
}

#[test]
fn m11b_spawner_malformed_nbt_round_trips_without_corruption() {
    let potentials = Tag::List(vec![
        Tag::String("junk".into()),
        Tag::Compound(
            Compound::new()
                .with("weight", -3)
                .with("data", zombie_data()),
        ),
        Tag::Compound(
            Compound::new()
                .with("weight", 2)
                .with("data", Compound::new()),
        ),
        Tag::Compound(
            Compound::new()
                .with("weight", 5)
                .with("data", zombie_data()),
        ),
    ]);
    let nbt = Compound::new()
        .with("Delay", "soon")
        .with("SpawnData", Compound::new().with("entity", "zombie"))
        .with("SpawnPotentials", potentials.clone())
        .with("SpawnCount", Tag::Double(2.9));
    let spawner = Spawner::decode(&nbt);
    assert_eq!(spawner.delay, 20);
    assert_eq!(spawner.spawn_count, 2);
    assert_eq!(spawner.spawn_data, None);
    assert_eq!(spawner.potentials, vec![(5, zombie_data())]);
    let mut out = nbt.clone();
    spawner.encode(&mut out);
    // The unreadable spawn data stays as it was; the list is saved as read.
    assert_eq!(
        out.compound("SpawnData"),
        Some(&Compound::new().with("entity", "zombie"))
    );
    assert_eq!(
        out.get("SpawnPotentials"),
        Some(&Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("data", zombie_data())
                .with("weight", 5)
        )]))
    );

    let overflowing = Tag::List(vec![
        Tag::Compound(
            Compound::new()
                .with("weight", i32::MAX)
                .with("data", zombie_data()),
        ),
        Tag::Compound(
            Compound::new()
                .with("weight", 1)
                .with("data", zombie_data()),
        ),
    ]);
    let spawner = Spawner::decode(&Compound::new().with("SpawnPotentials", overflowing));
    assert!(spawner.potentials.is_empty());
}

#[test]
fn m11b_spawner_impossible_count_or_cap_is_a_no_op() {
    for (count, cap) in [(0, 6), (4, 0), (-1, 6), (4, -5)] {
        let mut world = world_with(
            Compound::new()
                .with("Delay", Tag::Short(0))
                .with("SpawnCount", Tag::Short(count))
                .with("MaxNearbyEntities", Tag::Short(cap))
                .with("SpawnData", zombie_data()),
        );
        let random = world.context_ref().random.clone();
        ticker(&mut world, POS);
        assert_eq!(world.context_ref().random, random, "{count} {cap}");
        assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(0)));
        assert_eq!(mobs(&world), 0);
    }
}

#[test]
fn m11b_spawner_needs_a_player_in_range_and_the_rule() {
    let mut world = world_with(Compound::new().with("Delay", Tag::Short(20)));
    world.set_players(Vec::new());
    ticker(&mut world, POS);
    assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(20)));
    let mut far = PlayerFacts::standing(1000, Vec3::new(16.5, 64.5, 0.5));
    world.set_players(vec![far]);
    ticker(&mut world, POS);
    assert_eq!(
        nbt(&world).get("Delay"),
        Some(&Tag::Short(20)),
        "range is exclusive"
    );
    far.spectator = true;
    far.feet = Vec3::new(1.5, 64.0, 0.5);
    world.set_players(vec![far]);
    ticker(&mut world, POS);
    assert_eq!(
        nbt(&world).get("Delay"),
        Some(&Tag::Short(20)),
        "spectators"
    );
    world.set_players(vec![PlayerFacts::standing(1000, Vec3::new(0.5, 64.0, 0.5))]);
    world.context().rules.spawner_blocks_work = false;
    ticker(&mut world, POS);
    assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(20)));
    world.context().rules.spawner_blocks_work = true;
    ticker(&mut world, POS);
    assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(19)));

    // A negative range reaches everywhere.
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(5))
            .with("RequiredPlayerRange", Tag::Short(-1)),
    );
    world.set_players(vec![PlayerFacts::standing(
        1000,
        Vec3::new(900.5, 64.0, 0.5),
    )]);
    ticker(&mut world, POS);
    assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(4)));
}

#[test]
fn m11b_spawner_delay_selection_and_weighted_potential() {
    // Below −1 the delay resets first (`min + nextInt(max − min)`, then one potential), then
    // counts down in the same tick.
    let potentials = Tag::List(vec![
        Tag::Compound(Compound::new().with("weight", 1).with(
            "data",
            Compound::new().with("entity", Compound::new().with("id", "minecraft:husk")),
        )),
        Tag::Compound(
            Compound::new()
                .with("weight", 3)
                .with("data", zombie_data()),
        ),
    ]);
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(-2))
            .with("MinSpawnDelay", Tag::Short(40))
            .with("MaxSpawnDelay", Tag::Short(60))
            .with("Unknown", 7)
            .with("SpawnPotentials", potentials),
    );
    let mut l = world.context_ref().random.clone();
    let expected_delay = 40 + l.next_int_bounded(20) - 1;
    let pick = l.next_int_bounded(4);
    ticker(&mut world, POS);
    let saved = nbt(&world);
    assert_eq!(saved.short("Delay").map(i32::from), Some(expected_delay));
    assert_eq!(saved.int("Unknown"), Some(7));
    let expected = if pick < 1 {
        "minecraft:husk"
    } else {
        "minecraft:zombie"
    };
    assert_eq!(
        saved
            .compound("SpawnData")
            .and_then(|data| data.compound("entity"))
            .and_then(|data| data.string("id")),
        Some(expected)
    );
    assert_eq!(world.context_ref().random, l);
    assert_eq!(world.context_ref().block_events.len(), 1);
    assert!(world.changed().contains(&POS), "the new spawn data is sent");

    // max <= min: the minimum, no draw; −1 in Paper is a spawning delay, not a reset.
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(-1))
            .with("MinSpawnDelay", Tag::Short(30))
            .with("MaxSpawnDelay", Tag::Short(10))
            .with("SpawnPotentials", Tag::List(Vec::new()))
            .with(
                "SpawnData",
                Compound::new().with("entity", Compound::new().with("id", "minecraft:nope")),
            ),
    );
    let random = world.context_ref().random.clone();
    ticker(&mut world, POS);
    assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(30)));
    assert_eq!(
        world.context_ref().random,
        random,
        "no type: reset without draws"
    );
}

#[test]
fn m11b_spawner_draws_five_position_values_per_member() {
    // Every candidate is inside stone: each member draws its five values and is skipped; no
    // member is marked, so the delay stays and nothing else draws.
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(0))
            .with("SpawnPotentials", Tag::List(Vec::new()))
            .with("SpawnData", zombie_data()),
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -6..=6 {
        for y in 62..=66 {
            for z in -6..=6 {
                if BlockPos::new(x, y, z) != POS {
                    world.put(BlockPos::new(x, y, z), stone);
                }
            }
        }
    }
    let mut l = world.context_ref().random.clone();
    let first = random_pos(POS, 4, &mut l);
    for _ in 1..4 {
        random_pos(POS, 4, &mut l);
    }
    // The draw order itself: x from two doubles, y from nextInt(3), z from two doubles.
    let mut check = world.context_ref().random.clone();
    let (x1, x2) = (check.next_double(), check.next_double());
    let dy = check.next_int_bounded(3);
    let (z1, z2) = (check.next_double(), check.next_double());
    assert_eq!(
        first,
        Vec3::new(
            (x1 - x2) * 4.0 + 0.5,
            f64::from(64 + dy - 1),
            (z1 - z2) * 4.0 + 0.5
        )
    );
    ticker(&mut world, POS);
    assert_eq!(world.context_ref().random, l);
    assert_eq!(nbt(&world).get("Delay"), Some(&Tag::Short(0)));
    assert_eq!(mobs(&world), 0);
}

fn fixed_zombie(x: f64) -> Compound {
    Compound::new().with(
        "entity",
        Compound::new()
            .with("id", "minecraft:zombie")
            .with("CustomName", "Guard")
            .with(
                "Pos",
                Tag::List(vec![Tag::Double(x), Tag::Double(64.0), Tag::Double(0.5)]),
            ),
    )
}

#[test]
fn m11b_spawner_successful_spawn_keeps_fields_and_resets() {
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(0))
            .with("SpawnCount", Tag::Short(1))
            .with("SpawnData", fixed_zombie(2.5)),
    );
    world.context().environment.difficulty = 0;
    ticker(&mut world, POS);
    assert_eq!(mobs(&world), 0, "no monster on peaceful");

    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(0))
            .with("SpawnCount", Tag::Short(1))
            .with("SpawnData", fixed_zombie(2.5)),
    );
    ticker(&mut world, POS);
    let entity = world.context_ref().entities.iter().next().expect("spawned");
    assert_eq!(entity.base.pos, Vec3::new(2.5, 64.0, 0.5));
    assert_eq!(entity.base.custom_name, Some(Tag::String("Guard".into())));
    let delay = nbt(&world).short("Delay").unwrap();
    assert!((200..800).contains(&delay), "{delay}");
    assert!(level_events(&world).contains(&(LEVEL_EVENT_SPAWNED, POS)));
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .contains(&EntityEvent::EntityEvent {
                id: entity.base.id,
                event: ENTITY_EVENT_SPAWN_ANIM
            })
    );
    // The configured entity is untouched.
    assert_eq!(nbt(&world).compound("SpawnData"), Some(&fixed_zombie(2.5)),);
}

#[test]
fn m11b_spawner_nearby_cap_resets_and_ends_the_batch() {
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(0))
            .with("MaxNearbyEntities", Tag::Short(2))
            .with("SpawnData", fixed_zombie(2.5)),
    );
    world.add_mob("minecraft:zombie", Vec3::new(-2.5, 64.0, -2.5));
    world.add_mob("minecraft:zombie", Vec3::new(-2.5, 64.0, 2.5));
    // Another type does not count.
    world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, -3.5));
    ticker(&mut world, POS);
    assert_eq!(mobs(&world), 3);
    let delay = nbt(&world).short("Delay").unwrap();
    assert!((200..800).contains(&delay), "{delay}");
}

#[test]
fn m11b_spawner_pre_hook_cancel_and_abort() {
    for (decision, expected) in [(PreSpawnDecision::Cancel, 0), (PreSpawnDecision::Abort, 0)] {
        let mut world = world_with(
            Compound::new()
                .with("Delay", Tag::Short(0))
                .with("SpawnData", fixed_zombie(2.5)),
        );
        world.context().hooks = Arc::new(PreHooks(decision));
        ticker(&mut world, POS);
        assert_eq!(mobs(&world), expected);
        let delay = nbt(&world).short("Delay").unwrap();
        assert!(
            (200..800).contains(&delay),
            "{decision:?} marks the batch: {delay}"
        );
    }
    // Allow: four fixed members, the first fills the spot, the others are obstructed.
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(0))
            .with("SpawnData", fixed_zombie(2.5)),
    );
    world.context().hooks = Arc::new(PreHooks(PreSpawnDecision::Allow));
    ticker(&mut world, POS);
    assert_eq!(mobs(&world), 1);
}

#[test]
fn m11b_spawner_unsupported_type_stays_saved_and_resets() {
    // An entity type with no species implementation (the wandering trader is not an
    // M11d kind): its SpawnData is kept and the delay reset.
    let unsupported = Compound::new().with(
        "entity",
        Compound::new()
            .with("id", "minecraft:wandering_trader")
            .with(
                "Pos",
                Tag::List(vec![Tag::Double(2.5), Tag::Double(64.0), Tag::Double(0.5)]),
            ),
    );
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(0))
            .with("SpawnData", unsupported.clone()),
    );
    ticker(&mut world, POS);
    assert_eq!(mobs(&world), 0);
    let delay = nbt(&world).short("Delay").unwrap();
    assert!((200..800).contains(&delay), "{delay}");
    assert_eq!(nbt(&world).compound("SpawnData"), Some(&unsupported));
}

#[test]
fn m11b_spawn_egg_configures_a_normal_spawner() {
    let mut world = world_with(
        Compound::new()
            .with("Delay", Tag::Short(77))
            .with("SpawnData", fixed_zombie(2.5))
            .with(
                "SpawnPotentials",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("weight", 1)
                        .with("data", zombie_data()),
                )]),
            ),
    );
    let cow = type_id("minecraft:cow").unwrap();
    world.context().rules.spawner_blocks_work = false;
    assert_eq!(
        configure_entity(&mut world, POS, cow, None),
        EggOnSpawner::Disabled
    );
    world.context().rules.spawner_blocks_work = true;
    assert_eq!(
        configure_entity(&mut world, POS, cow, None),
        EggOnSpawner::Configured
    );
    let saved = nbt(&world);
    let entity = saved
        .compound("SpawnData")
        .and_then(|d| d.compound("entity"))
        .unwrap();
    assert_eq!(entity.string("id"), Some("minecraft:cow"));
    assert_eq!(
        entity.string("CustomName"),
        Some("Guard"),
        "Paper keeps the other keys"
    );
    assert_eq!(saved.get("SpawnPotentials"), Some(&Tag::List(Vec::new())));
    assert_eq!(saved.get("Delay"), Some(&Tag::Short(77)));
    assert!(world.changed().contains(&POS));
    assert_eq!(
        configure_entity(&mut world, BlockPos::new(5, 64, 5), cow, None),
        EggOnSpawner::NotASpawner
    );
}

/// `BaseSpawner.save` always writes `SpawnPotentials`: a spawner set with `SpawnData` only
/// saves the one-entry list it was read with. An operator's egg (`setEntityData`) writes into
/// the spawn data, which is that entry, so the list follows the egg.
#[test]
fn m11b_spawner_saves_its_potentials_and_an_operator_egg_updates_them() {
    let pig = || Compound::new().with("entity", Compound::new().with("id", "minecraft:pig"));
    let mut world = world_with(Compound::new().with("SpawnData", pig()));
    let cow = type_id("minecraft:cow").unwrap();
    let one = |data: Compound| {
        Tag::List(vec![Tag::Compound(
            Compound::new().with("data", data).with("weight", 1),
        )])
    };
    {
        let nbt = &mut world.block_entity_mut(POS).unwrap().nbt;
        Spawner::decode(&nbt.clone()).encode(nbt);
    }
    assert_eq!(nbt(&world).get("SpawnPotentials"), Some(&one(pig())));
    assert_eq!(
        configure_entity(&mut world, POS, cow, Some(&Compound::new())),
        EggOnSpawner::Configured
    );
    let cow_data = Compound::new().with("entity", Compound::new().with("id", "minecraft:cow"));
    assert_eq!(nbt(&world).compound("SpawnData"), Some(&cow_data));
    assert_eq!(nbt(&world).get("SpawnPotentials"), Some(&one(cow_data)));
    // Without data (`setEntityId`), CraftBukkit clears the list.
    assert_eq!(
        configure_entity(&mut world, POS, cow, None),
        EggOnSpawner::Configured
    );
    assert_eq!(
        nbt(&world).get("SpawnPotentials"),
        Some(&Tag::List(Vec::new()))
    );
}

/// M11b: a spawner's collision test is `EntityType.getSpawnAABB`, the slime's box scaled by 4
/// (2.08 blocks), whatever size the slime would have: a two-block-high room refuses it, a
/// three-block-high one takes it, and a zombie (scale 1) fits both.
#[test]
fn m11b_spawner_spawn_box_scales_cube_mobs() {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let slime = type_id("minecraft:slime").unwrap();
    let zombie = type_id("minecraft:zombie").unwrap();
    for (gap, slime_fits) in [(2, false), (3, true)] {
        let mut world = MemoryWorld::new();
        for x in -4..=4 {
            for z in -4..=4 {
                world.put(BlockPos::new(x, 63, z), stone);
                world.put(BlockPos::new(x, 64 + gap, z), stone);
            }
        }
        let at = Vec3::new(0.5, 64.0, 0.5);
        assert_eq!(
            spawn_box_free(&world, slime, at),
            slime_fits,
            "slime, gap {gap}"
        );
        assert!(spawn_box_free(&world, zombie, at), "zombie, gap {gap}");
    }
}
