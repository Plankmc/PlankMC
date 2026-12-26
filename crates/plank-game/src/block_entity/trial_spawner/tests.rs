use plank_types::{GameMode, Vec3};
use plank_world::BlockEntity;

use super::*;
use crate::entity::RemovalReason;
use crate::world::events::WorldEvent;
use crate::world::{PlayerFacts, memory::MemoryWorld};

const OMINOUS_CONSUMABLES: &str = "minecraft:spawners/ominous/trial_chamber/consumables";
const OMINOUS_KEY: &str = "minecraft:spawners/ominous/trial_chamber/key";
const POS: BlockPos = BlockPos::new(0, 64, 0);
/// A game time at which [`POS`] runs its player detection: `(asLong + t) % 20 == 0`.
const SCAN: i64 = 16;

fn zombie_at(x: f64) -> Compound {
    Compound::new().with(
        "entity",
        Compound::new().with("id", "minecraft:zombie").with(
            "Pos",
            Tag::List(vec![Tag::Double(x), Tag::Double(64.0), Tag::Double(0.5)]),
        ),
    )
}

fn potentials(data: Compound) -> Tag {
    Tag::List(vec![Tag::Compound(
        Compound::new().with("data", data).with("weight", 1),
    )])
}

/// One-mob waves of the fixed zombie at x 2.5, five ticks apart.
fn small_config() -> Compound {
    Compound::new()
        .with("total_mobs", Tag::Float(1.0))
        .with("total_mobs_added_per_player", Tag::Float(0.0))
        .with("simultaneous_mobs", Tag::Float(1.0))
        .with("simultaneous_mobs_added_per_player", Tag::Float(0.0))
        .with("ticks_between_spawn", 5)
        .with("spawn_potentials", potentials(zombie_at(2.5)))
}

/// A trial spawner at [`POS`] in `state` with `nbt`, a stone floor and a survival player at
/// x −3.5.
#[allow(clippy::needless_pass_by_value, reason = "tests build the NBT inline")]
fn world_with(trial: TrialState, ominous: bool, nbt: Compound) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let block = plank_data::blocks::default_state("minecraft:trial_spawner").unwrap();
    let block = state::with(block, "trial_spawner_state", trial.name());
    let block = state::with_bool(block, "ominous", ominous);
    world.put(POS, block);
    let mut entity = BlockEntity::new_at(
        plank_world::expected_block_entity(block).unwrap(),
        POS.x,
        POS.y,
        POS.z,
    )
    .unwrap();
    for (key, value) in nbt.iter() {
        entity.nbt.insert(key, value.clone());
    }
    world.put_block_entity(POS, entity);
    world.add_player(PlayerFacts::standing(1000, Vec3::new(-3.5, 64.0, 0.5)));
    world.context().environment.difficulty = 2;
    world
}

fn tick_at(world: &mut MemoryWorld, time: i64) -> TrialState {
    world.set_game_time(time);
    ticker(world, POS);
    TrialState::of(world.state(POS))
}

fn saved(world: &MemoryWorld) -> TrialSpawner {
    TrialSpawner::decode(&world.block_entity(POS).unwrap().nbt)
}

fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos, i32)> {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match *event {
            WorldEvent::LevelEvent {
                event, pos, data, ..
            } => Some((event, pos, data)),
            _ => None,
        })
        .collect()
}

fn mob_ids(world: &MemoryWorld) -> Vec<i32> {
    world
        .context_ref()
        .entities
        .iter()
        .map(|entity| entity.base.id)
        .collect()
}

#[test]
fn m11b_trial_spawner_defaults_and_codec_round_trip() {
    let empty = TrialSpawner::decode(&Compound::new());
    assert_eq!(empty, TrialSpawner::default());
    assert_eq!(empty.config.target_cooldown_length, 36_000);
    assert_eq!(empty.config.required_player_range, 14);
    let default = TrialConfig::default();
    assert_eq!(default.spawn_range, 4);
    assert_eq!(default.ticks_between_spawn, 40);
    assert_eq!(default.target_total_mobs(0), 6);
    assert_eq!(default.target_simultaneous_mobs(0), 2);
    // Player scaling: one additional player adds 2 to the total and 1 to the simultaneous.
    assert_eq!(default.target_total_mobs(1), 8);
    assert_eq!(default.target_simultaneous_mobs(3), 5);

    let data = TrialData {
        detected_players: vec![7, u128::MAX],
        current_mobs: vec![0x0123_4567_89ab_cdef_0011_2233_4455_6677],
        cooldown_ends_at: 99,
        next_mob_spawns_at: -5,
        total_mobs_spawned: 3,
        next_spawn_data: Some(zombie_at(1.0)),
        ejecting_loot_table: Some(KEY.to_owned()),
    };
    let mut out = Compound::new()
        .with("normal_config", "minecraft:trial_chamber/breeze/normal")
        .with("Unknown", 1);
    let spawner = TrialSpawner {
        data,
        ..TrialSpawner::decode(&out)
    };
    spawner.encode(&mut out);
    assert_eq!(
        out.get("normal_config"),
        Some(&Tag::String("minecraft:trial_chamber/breeze/normal".into())),
        "configs are kept as saved"
    );
    assert_eq!(out.int("Unknown"), Some(1));
    let back = TrialSpawner::decode(&out);
    assert_eq!(back.data, spawner.data);
    assert_eq!(back.config.normal.total_mobs, 2.0);

    // Defaults are omitted.
    let mut out = out.clone();
    TrialSpawner::default().encode(&mut out);
    for key in [
        "registered_players",
        "current_mobs",
        "cooldown_ends_at",
        "next_mob_spawns_at",
        "total_mobs_spawned",
        "spawn_data",
        "ejecting_loot_table",
    ] {
        assert!(!out.contains_key(key), "{key}");
    }
}

#[test]
fn m11b_trial_spawner_registry_configs_resolve() {
    let breeze = registry_config("minecraft:trial_chamber/breeze/normal").unwrap();
    assert_eq!(breeze.total_mobs, 2.0);
    assert_eq!(breeze.simultaneous_mobs, 1.0);
    let slow = registry_config("minecraft:trial_chamber/slow_ranged/stray/ominous").unwrap();
    assert_eq!(slow.ticks_between_spawn, 160);
    assert_eq!(slow.simultaneous_mobs_added_per_player, 2.0);
    assert_eq!(
        slow.loot_tables_to_eject,
        vec![
            (3, OMINOUS_KEY.to_owned()),
            (7, OMINOUS_CONSUMABLES.to_owned())
        ]
    );
    let slime = registry_config("minecraft:trial_chamber/small_melee/slime/normal").unwrap();
    assert_eq!(slime.spawn_potentials.len(), 2);
    let mut count = 0;
    for kind in [
        "breeze",
        "melee/husk",
        "melee/spider",
        "melee/zombie",
        "ranged/poison_skeleton",
        "ranged/skeleton",
        "ranged/stray",
        "slow_ranged/poison_skeleton",
        "slow_ranged/skeleton",
        "slow_ranged/stray",
        "small_melee/baby_zombie",
        "small_melee/cave_spider",
        "small_melee/silverfish",
        "small_melee/slime",
    ] {
        for variant in ["normal", "ominous"] {
            assert!(
                registry_config(&format!("minecraft:trial_chamber/{kind}/{variant}")).is_some()
            );
            count += 1;
        }
    }
    assert_eq!(count, 28);
    for id in [
        "minecraft:spawners/trial_chamber/consumables",
        "minecraft:spawners/trial_chamber/key",
        "minecraft:spawners/ominous/trial_chamber/consumables",
        "minecraft:spawners/ominous/trial_chamber/key",
        "minecraft:spawners/trial_chamber/items_to_drop_when_ominous",
    ] {
        assert!(reward_table(id).is_some(), "{id}");
    }
}

#[test]
fn m11b_trial_spawner_malformed_nbt_is_safe() {
    // An unknown registry id or an out-of-range field makes the whole configuration default,
    // which saves as no configuration keys at all (the codec omits defaults).
    for nbt in [
        Compound::new()
            .with("normal_config", "minecraft:nope")
            .with("target_cooldown_length", 5),
        Compound::new()
            .with("normal_config", Compound::new().with("spawn_range", 0))
            .with("target_cooldown_length", 5),
        Compound::new().with("required_player_range", 500),
        Compound::new().with("ominous_config", 3),
    ] {
        let spawner = TrialSpawner::decode(&nbt);
        assert_eq!(spawner.config, FullConfig::default(), "{nbt:?}");
        let mut out = nbt.clone().with("Unknown", 1);
        spawner.encode(&mut out);
        assert_eq!(out, Compound::new().with("Unknown", 1), "{nbt:?}");
    }
    // Lenient data fields fall back one by one.
    let nbt = Compound::new()
        .with(
            "registered_players",
            Tag::List(vec![Tag::IntArray(vec![1, 2, 3])]),
        )
        .with("total_mobs_spawned", -4)
        .with("cooldown_ends_at", "later")
        .with("spawn_data", Compound::new().with("entity", 5))
        .with("next_mob_spawns_at", Tag::Int(12));
    let spawner = TrialSpawner::decode(&nbt);
    assert!(spawner.data.detected_players.is_empty());
    assert_eq!(spawner.data.total_mobs_spawned, 0);
    assert_eq!(spawner.data.cooldown_ends_at, 0);
    assert_eq!(spawner.data.next_spawn_data, None);
    assert_eq!(spawner.data.next_mob_spawns_at, 12);
    let mut out = nbt.clone();
    spawner.encode(&mut out);
    assert_eq!(
        out.compound("spawn_data"),
        Some(&Compound::new().with("entity", 5)),
        "an unreadable spawn data is kept"
    );
}

#[test]
fn m11b_trial_spawner_inactive_and_waiting_transitions() {
    // Inactive with nothing to spawn stays; with a potential it waits for players.
    let mut world = world_with(TrialState::Inactive, false, Compound::new());
    assert_eq!(tick_at(&mut world, 1), TrialState::Inactive);
    let mut world = world_with(
        TrialState::Inactive,
        false,
        Compound::new().with("normal_config", small_config()),
    );
    assert_eq!(tick_at(&mut world, 1), TrialState::WaitingForPlayers);
    assert!(saved(&world).data.next_spawn_data.is_some());

    // Waiting: peaceful resets the statistics; throttled ticks do not detect.
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new()
            .with("normal_config", small_config())
            .with("total_mobs_spawned", 2),
    );
    world.context().environment.difficulty = 0;
    assert_eq!(tick_at(&mut world, SCAN), TrialState::WaitingForPlayers);
    assert_eq!(saved(&world).data.total_mobs_spawned, 0);
    world.context().environment.difficulty = 2;
    world.context().rules.spawn_mobs = false;
    assert_eq!(tick_at(&mut world, SCAN), TrialState::WaitingForPlayers);
    world.context().rules.spawn_mobs = true;
    assert_eq!(tick_at(&mut world, SCAN + 1), TrialState::WaitingForPlayers);
    assert_eq!(tick_at(&mut world, SCAN + 20), TrialState::Active);
    let spawner = saved(&world);
    assert_eq!(spawner.data.detected_players, vec![1000]);
    assert_eq!(spawner.data.next_mob_spawns_at, SCAN + 20 + 40);
    assert!(level_events(&world).contains(&(EVENT_DETECTED, POS, 1)));

    // Without a mob to spawn → inactive.
    let mut world = world_with(TrialState::WaitingForPlayers, false, Compound::new());
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Inactive);
}

#[test]
fn m11b_trial_spawner_detection_needs_range_sight_and_survival() {
    let config = Compound::new().with("normal_config", small_config());
    // Creative and spectator players are ignored; so is one out of range.
    for player in [
        PlayerFacts {
            team: None,
            game_mode: GameMode::Creative,
            ..PlayerFacts::standing(1, Vec3::new(-3.5, 64.0, 0.5))
        },
        PlayerFacts {
            team: None,
            spectator: true,
            ..PlayerFacts::standing(1, Vec3::new(-3.5, 64.0, 0.5))
        },
        PlayerFacts::standing(1, Vec3::new(-14.5, 64.0, 0.5)),
    ] {
        let mut world = world_with(TrialState::WaitingForPlayers, false, config.clone());
        world.set_players(vec![player]);
        assert_eq!(tick_at(&mut world, SCAN), TrialState::WaitingForPlayers);
    }
    // The first players must see the spawner; later ones need not.
    let mut world = world_with(TrialState::WaitingForPlayers, false, config);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for y in 64..=67 {
        for z in -2..=2 {
            world.put(BlockPos::new(3, y, z), stone);
        }
    }
    let hidden = PlayerFacts::standing(2000, Vec3::new(5.5, 64.0, 0.5));
    world.set_players(vec![hidden]);
    assert_eq!(tick_at(&mut world, SCAN), TrialState::WaitingForPlayers);
    world.set_players(vec![
        PlayerFacts::standing(1000, Vec3::new(-3.5, 64.0, 0.5)),
        hidden,
    ]);
    assert_eq!(tick_at(&mut world, SCAN + 20), TrialState::Active);
    assert_eq!(saved(&world).data.detected_players, vec![1000]);
    assert_eq!(tick_at(&mut world, SCAN + 40), TrialState::Active);
    assert_eq!(saved(&world).data.detected_players, vec![1000, 2000]);
    assert!(level_events(&world).contains(&(EVENT_DETECTED, POS, 2)));
}

#[test]
fn m11b_trial_spawner_full_wave_rewards_and_cooldown() {
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new().with("normal_config", small_config()),
    );
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let first_spawn = SCAN + 40;
    assert_eq!(tick_at(&mut world, first_spawn - 1), TrialState::Active);
    assert!(mob_ids(&world).is_empty());
    assert_eq!(tick_at(&mut world, first_spawn), TrialState::Active);
    let ids = mob_ids(&world);
    assert_eq!(ids.len(), 1);
    let mob = world.context_ref().entities.get(ids[0]).unwrap();
    assert_eq!(mob.base.pos, Vec3::new(2.5, 64.0, 0.5));
    let EntityKind::Mob(state) = &mob.kind else {
        panic!("not a mob");
    };
    assert!(state.mob.persistence_required);
    let uuid = mob.base.uuid;
    let spawner = saved(&world);
    assert_eq!(spawner.data.current_mobs, vec![uuid]);
    assert_eq!(spawner.data.total_mobs_spawned, 1);
    assert_eq!(spawner.data.next_mob_spawns_at, first_spawn + 5);
    let events = level_events(&world);
    assert!(events.contains(&(EVENT_SPAWNED_AT_SPAWNER, POS, 0)));
    assert!(events.contains(&(EVENT_SPAWNED_AT_MOB, BlockPos::new(2, 64, 0), 0)));

    // The wave is complete but its mob lives.
    assert_eq!(tick_at(&mut world, first_spawn + 1), TrialState::Active);
    // The mob dies: it is untracked, then the wave ends.
    world
        .context()
        .entities
        .remove(ids[0], RemovalReason::Killed);
    let end = first_spawn + 2;
    assert_eq!(
        tick_at(&mut world, end),
        TrialState::WaitingForRewardEjection
    );
    let spawner = saved(&world);
    assert!(spawner.data.current_mobs.is_empty());
    assert_eq!(spawner.data.cooldown_ends_at, end + 36_000);
    assert_eq!(spawner.data.total_mobs_spawned, 0);
    assert_eq!(spawner.data.next_mob_spawns_at, 0);

    // Save and reload mid-trial: the data comes back unchanged.
    let reloaded = TrialSpawner::decode(&world.block_entity(POS).unwrap().nbt);
    assert_eq!(reloaded, spawner);

    assert_eq!(
        tick_at(&mut world, end + 39),
        TrialState::WaitingForRewardEjection
    );
    assert_eq!(tick_at(&mut world, end + 40), TrialState::EjectingReward);
    assert_eq!(tick_at(&mut world, end + 50), TrialState::EjectingReward);
    assert!(saved(&world).data.ejecting_loot_table.is_none());
    assert_eq!(tick_at(&mut world, end + 60), TrialState::EjectingReward);
    let spawner = saved(&world);
    assert!(spawner.data.detected_players.is_empty());
    let table = spawner.data.ejecting_loot_table.unwrap();
    assert!(table == CONSUMABLES || table == KEY, "{table}");
    assert!(level_events(&world).contains(&(EVENT_EJECTED, POS, 0)));
    let dropped = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| matches!(event, WorldEvent::SpawnItem { .. }))
        .count();
    assert!(dropped > 0);
    assert_eq!(tick_at(&mut world, end + 90), TrialState::Cooldown);
    assert!(saved(&world).data.ejecting_loot_table.is_none());

    // A non-ominous cooldown does not detect players again.
    assert_eq!(tick_at(&mut world, SCAN + 20 * 100), TrialState::Cooldown);
    assert_eq!(
        tick_at(&mut world, end + 36_000),
        TrialState::WaitingForPlayers
    );
    assert_eq!(
        saved(&world),
        TrialSpawner::decode(&{
            let mut nbt = Compound::new().with("normal_config", small_config());
            TrialSpawner::default().data.encode(&mut nbt);
            nbt
        })
    );
}

#[test]
fn m11b_trial_spawner_equipment_table_equips_the_mob() {
    // A spawn data carrying an equipment table equips the spawned mob and sets the table's
    // drop chances (0 for every slot here).
    let mut spawn = zombie_at(2.5);
    spawn.insert(
        "equipment",
        Compound::new()
            .with("loot_table", "minecraft:equipment/trial_chamber_melee")
            .with("slot_drop_chances", Tag::Float(0.0)),
    );
    let config = Compound::new()
        .with("total_mobs", Tag::Float(1.0))
        .with("total_mobs_added_per_player", Tag::Float(0.0))
        .with("simultaneous_mobs", Tag::Float(1.0))
        .with("simultaneous_mobs_added_per_player", Tag::Float(0.0))
        .with("ticks_between_spawn", 5)
        .with("spawn_potentials", potentials(spawn));
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new().with("normal_config", config),
    );
    let sequence = "minecraft:equipment/trial_chamber_melee";
    let before = world.context().loot_sequences.get(sequence).clone();
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    assert_eq!(tick_at(&mut world, SCAN + 40), TrialState::Active);
    let ids = mob_ids(&world);
    assert_eq!(ids.len(), 1);
    let mob = world.context_ref().entities.get(ids[0]).unwrap();
    let EntityKind::Mob(state) = &mob.kind else {
        panic!("not a mob");
    };
    // The melee table always rolls a weapon for the main hand.
    let mainhand = state.mob.equipment.get(EquipmentSlot::Mainhand);
    assert!(
        ["minecraft:iron_sword", "minecraft:diamond_sword"].contains(&mainhand.item().name()),
        "main hand {}",
        mainhand.item().name()
    );
    for slot in EquipmentSlot::ALL {
        if !state.mob.equipment.get(*slot).is_empty() {
            assert_eq!(state.mob.drop_chances.get(*slot), 0.0, "{slot:?}");
        }
    }
    // The loot sequence advanced.
    assert_ne!(world.context().loot_sequences.get(sequence).clone(), before);
}

#[test]
fn m11b_trial_spawner_spawn_sight_uses_visual_shapes() {
    // The spawn is at x 2.5; a glass block at x 1 stands between it and the spawner's
    // centre. Glass has a full collision shape but an empty visual shape, so the spawn
    // succeeds; stone fails the sight and no mob appears.
    let config = Compound::new().with("normal_config", small_config());
    let mut world = world_with(TrialState::WaitingForPlayers, false, config.clone());
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let glass = plank_data::blocks::default_state("minecraft:glass").unwrap();
    world.put(BlockPos::new(1, 64, 0), glass);
    assert_eq!(tick_at(&mut world, SCAN + 40), TrialState::Active);
    assert_eq!(mob_ids(&world).len(), 1);

    let mut world = world_with(TrialState::WaitingForPlayers, false, config);
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(1, 64, 0), stone);
    assert_eq!(tick_at(&mut world, SCAN + 40), TrialState::Active);
    assert!(mob_ids(&world).is_empty());
}

#[test]
fn m11b_trial_spawner_sight_passes_blocks_without_a_visual_shape() {
    let config = Compound::new().with("normal_config", small_config());
    // A wall between the spawner and the only player.
    for (wall, expected) in [
        ("minecraft:copper_grate", TrialState::Active),
        ("minecraft:torch", TrialState::Active),
        ("minecraft:stone", TrialState::WaitingForPlayers),
    ] {
        let mut world = world_with(TrialState::WaitingForPlayers, false, config.clone());
        let block = plank_data::blocks::default_state(wall).unwrap();
        for y in 64..=67 {
            for z in -2..=2 {
                world.put(BlockPos::new(3, y, z), block);
            }
        }
        world.set_players(vec![PlayerFacts::standing(1, Vec3::new(5.5, 64.0, 0.5))]);
        assert_eq!(tick_at(&mut world, SCAN), expected, "{wall}");
    }

    // The same between the spawner and its spawn place.
    let mut world = world_with(TrialState::WaitingForPlayers, false, config);
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let grate = plank_data::blocks::default_state("minecraft:copper_grate").unwrap();
    world.put(BlockPos::new(1, 64, 0), grate);
    assert_eq!(tick_at(&mut world, SCAN + 40), TrialState::Active);
    assert_eq!(mob_ids(&world).len(), 1);
}

#[test]
fn m11b_trial_spawner_small_range_stays_next_to_the_spawner() {
    // spawn_range 1: every drawn position is within one block of the spawner (x and z in
    // [−1, 1] around its centre, y within one). The pig draws y −1..1 around the spawner;
    // only the spawner's own level (y 64) has grass below and a free box outside its block,
    // so the loop retries until a draw succeeds, as on a server.
    let pig = Compound::new().with("entity", Compound::new().with("id", "minecraft:pig"));
    let config = small_config()
        .with("spawn_range", 1)
        .with("spawn_potentials", potentials(pig));
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new().with("normal_config", config),
    );
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 63, z), grass);
        }
    }
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let mut spawned = None;
    for time in SCAN + 1..SCAN + 10_000 {
        tick_at(&mut world, time);
        if let Some(&id) = mob_ids(&world).first() {
            spawned = Some(id);
            break;
        }
    }
    let id = spawned.expect("no spawn in 10000 ticks at spawn_range 1");
    let pos = world.context_ref().entities.get(id).unwrap().base.pos;
    assert!((pos.x - 0.5).abs() <= 1.0, "{pos:?}");
    assert!((pos.z - 0.5).abs() <= 1.0, "{pos:?}");
    assert!((pos.y - 64.0).abs() <= 1.0, "{pos:?}");
}

#[test]
fn m11b_trial_spawner_blocked_position_spawns_nothing() {
    // The spawn position is inside the stone floor: the box is not free, so the attempt
    // fails every tick, nothing is tracked and the next spawn time is not moved.
    let blocked = Compound::new().with(
        "entity",
        Compound::new().with("id", "minecraft:zombie").with(
            "Pos",
            Tag::List(vec![Tag::Double(2.5), Tag::Double(63.0), Tag::Double(0.5)]),
        ),
    );
    let config = small_config().with("spawn_potentials", potentials(blocked));
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new().with("normal_config", config),
    );
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let first = SCAN + 40;
    assert_eq!(tick_at(&mut world, first), TrialState::Active);
    assert!(mob_ids(&world).is_empty());
    let spawner = saved(&world);
    assert!(spawner.data.current_mobs.is_empty());
    assert_eq!(spawner.data.total_mobs_spawned, 0);
    assert_eq!(spawner.data.next_mob_spawns_at, first);
    // A later tick retries and fails again.
    assert_eq!(tick_at(&mut world, first + 1), TrialState::Active);
    assert!(mob_ids(&world).is_empty());
    assert_eq!(saved(&world).data.next_mob_spawns_at, first);
}

#[test]
fn m11b_trial_spawner_keeps_a_tracked_mob() {
    // A tracked mob in range is kept: the list keeps its UUID and the next spawn time is
    // not pushed.
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new().with("normal_config", small_config()),
    );
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    let spawn = SCAN + 40;
    assert_eq!(tick_at(&mut world, spawn), TrialState::Active);
    let ids = mob_ids(&world);
    assert_eq!(ids.len(), 1);
    let uuid = world.context_ref().entities.get(ids[0]).unwrap().base.uuid;
    assert_eq!(saved(&world).data.current_mobs, vec![uuid]);
    assert_eq!(tick_at(&mut world, spawn + 1), TrialState::Active);
    let spawner = saved(&world);
    assert_eq!(spawner.data.current_mobs, vec![uuid]);
    assert_eq!(spawner.data.next_mob_spawns_at, spawn + 5);
}

#[test]
fn m11b_trial_spawner_keeps_a_tracked_player() {
    // Players live outside the entity index; a tracked player UUID is still found kept
    // (vanilla's `level.getEntity` returns players).
    let mut world = world_with(
        TrialState::Active,
        false,
        Compound::new()
            .with("normal_config", small_config())
            .with("registered_players", Tag::List(vec![uuid_tag(1000)])),
    );
    let mut nbt = world.block_entity(POS).unwrap().nbt.clone();
    nbt.insert("current_mobs", Tag::List(vec![uuid_tag(1000)]));
    world.block_entity_mut(POS).unwrap().nbt = nbt;
    assert_eq!(tick_at(&mut world, 3), TrialState::Active);
    let spawner = saved(&world);
    assert_eq!(spawner.data.current_mobs, vec![1000]);
    assert_eq!(spawner.data.next_mob_spawns_at, 0);
}

#[test]
fn m11b_trial_spawner_untracks_mobs_beyond_47_blocks() {
    let mut world = world_with(
        TrialState::Active,
        false,
        Compound::new()
            .with("normal_config", small_config())
            .with("registered_players", Tag::List(vec![uuid_tag(1000)])),
    );
    let near = world.add_mob("minecraft:zombie", Vec3::new(47.5, 64.0, 0.5));
    let far = world.add_mob("minecraft:zombie", Vec3::new(48.5, 64.0, 0.5));
    let uuid = |world: &MemoryWorld, id| world.context_ref().entities.get(id).unwrap().base.uuid;
    let (near_uuid, far_uuid) = (uuid(&world, near), uuid(&world, far));
    let mut nbt = world.block_entity(POS).unwrap().nbt.clone();
    nbt.insert(
        "current_mobs",
        Tag::List(vec![uuid_tag(near_uuid), uuid_tag(far_uuid), uuid_tag(42)]),
    );
    nbt.insert("total_mobs_spawned", 1);
    world.block_entity_mut(POS).unwrap().nbt = nbt;
    assert_eq!(tick_at(&mut world, 3), TrialState::Active);
    let spawner = saved(&world);
    assert_eq!(spawner.data.current_mobs, vec![near_uuid]);
    assert_eq!(spawner.data.next_mob_spawns_at, 3 + 5);
}

#[test]
fn m11b_trial_spawner_ominous_block_uses_the_ominous_config() {
    let husk = Compound::new().with(
        "entity",
        Compound::new().with("id", "minecraft:husk").with(
            "Pos",
            Tag::List(vec![Tag::Double(2.5), Tag::Double(64.0), Tag::Double(0.5)]),
        ),
    );
    let ominous = small_config().with("spawn_potentials", potentials(husk));
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        true,
        Compound::new()
            .with("normal_config", small_config())
            .with("ominous_config", ominous),
    );
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    assert!(level_events(&world).contains(&(EVENT_DETECTED_OMINOUS, POS, 1)));
    assert_eq!(tick_at(&mut world, SCAN + 40), TrialState::Active);
    let ids = mob_ids(&world);
    assert_eq!(ids.len(), 1);
    let husk = crate::entity::types::type_id("minecraft:husk").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(ids[0])
            .unwrap()
            .base
            .type_id,
        husk
    );
    assert!(level_events(&world).contains(&(EVENT_SPAWNED_AT_SPAWNER, POS, 1)));

    // The end of an ominous cooldown clears `ominous`.
    let mut world = world_with(
        TrialState::Cooldown,
        true,
        Compound::new().with("cooldown_ends_at", Tag::Long(10)),
    );
    assert_eq!(tick_at(&mut world, 10), TrialState::WaitingForPlayers);
    assert!(!state::get_bool(world.state(POS), "ominous"));
}

#[test]
fn m11b_trial_spawner_unsupported_type_fails_without_corruption() {
    // A kind without a runtime codec yet (its species stays a stored compound). Packages land
    // one by one, so the first candidate still without one covers the fallback (none left
    // ends the check).
    let Some(unsupported_name) = ["minecraft:villager", "minecraft:wandering_trader"]
        .into_iter()
        .find(|name| {
            crate::entity::types::type_id(name).is_some_and(|id| {
                !crate::entity::mob::species::Species::for_type(id).has_runtime_codec()
            })
        })
    else {
        return;
    };
    let unsupported = Compound::new().with(
        "entity",
        Compound::new().with("id", unsupported_name).with(
            "Pos",
            Tag::List(vec![Tag::Double(2.5), Tag::Double(64.0), Tag::Double(0.5)]),
        ),
    );
    let config = small_config().with("spawn_potentials", potentials(unsupported.clone()));
    let mut world = world_with(
        TrialState::Active,
        false,
        Compound::new()
            .with("normal_config", config.clone())
            .with("registered_players", Tag::List(vec![uuid_tag(1000)])),
    );
    assert_eq!(tick_at(&mut world, 3), TrialState::Active);
    assert!(mob_ids(&world).is_empty());
    let nbt = &world.block_entity(POS).unwrap().nbt;
    assert_eq!(nbt.compound("normal_config"), Some(&config));
    assert_eq!(nbt.compound("spawn_data"), Some(&unsupported));
    assert_eq!(saved(&world).data.total_mobs_spawned, 0);
}

#[test]
fn m11b_spawn_egg_overrides_a_trial_spawner() {
    let mut world = world_with(
        TrialState::Active,
        false,
        Compound::new()
            .with("normal_config", "minecraft:trial_chamber/breeze/normal")
            .with("ominous_config", "minecraft:trial_chamber/breeze/ominous")
            .with("registered_players", Tag::List(vec![uuid_tag(1000)]))
            .with("total_mobs_spawned", 1),
    );
    let pig = crate::entity::types::type_id("minecraft:pig").unwrap();
    assert_eq!(
        super::super::spawner::configure_entity(&mut world, POS, pig, None),
        super::super::spawner::EggOnSpawner::Configured
    );
    assert_eq!(TrialState::of(world.state(POS)), TrialState::Inactive);
    let spawner = saved(&world);
    assert_eq!(spawner.data, TrialData::default());
    let only_pig = vec![(
        1,
        Compound::new().with("entity", Compound::new().with("id", "minecraft:pig")),
    )];
    assert_eq!(spawner.config.normal.spawn_potentials, only_pig);
    assert_eq!(spawner.config.ominous.spawn_potentials, only_pig);
    // The rest of the breeze configs stays.
    assert_eq!(spawner.config.normal.total_mobs, 2.0);
    assert_eq!(spawner.config.ominous.total_mobs, 4.0);
    assert!(world.changed().contains(&POS));
}

/// `FullConfig.MAP_CODEC` and the inline config codec omit fields equal to their defaults:
/// a trial spawner set with `required_player_range` 14 and `simultaneous_mobs` 2 saves neither.
#[test]
fn m11b_trial_spawner_saves_without_default_valued_fields() {
    let config = Compound::new()
        .with("spawn_range", 3)
        .with("simultaneous_mobs", Tag::Float(2.0))
        .with("ticks_between_spawn", 20);
    let mut nbt = Compound::new()
        .with("required_player_range", 14)
        .with("target_cooldown_length", 36000)
        .with("normal_config", config)
        .with("ominous_config", Compound::new());
    TrialSpawner::decode(&nbt.clone()).encode(&mut nbt);
    assert_eq!(
        nbt,
        Compound::new().with(
            "normal_config",
            Compound::new()
                .with("spawn_range", 3)
                .with("ticks_between_spawn", 20)
        )
    );
}

// --- M11 omens ------------------------------------------------------------------------------

/// The trial omen a bad omen becomes: 15 minutes per level.
#[test]
fn m11_trial_omen_duration_is_15_minutes_per_bad_omen_level() {
    assert_eq!(trial_omen_duration(0), 18_000);
    assert_eq!(trial_omen_duration(1), 36_000);
    assert_eq!(trial_omen_duration(4), 90_000);
}

/// `findPlayerWithOminousEffect`: the first detected player with trial omen, else the last
/// with bad omen.
#[test]
fn m11_find_ominous_player_prefers_trial_then_the_last_bad_omen() {
    let facts = |id: i32, bad: Option<i32>, trial: Option<i32>| {
        let mut facts = PlayerFacts::standing(id, Vec3::new(0.5, 64.0, 0.5));
        facts.bad_omen = bad;
        facts.trial_omen = trial;
        facts
    };
    let players = [
        facts(1, None, None),
        facts(2, Some(0), None),
        facts(3, Some(2), None),
    ];
    let detected = [1_u128, 2, 3];
    assert_eq!(
        find_ominous_player(&detected, &players),
        Some((3, OminousEffect::BadOmen)),
        "the last bad omen"
    );
    let players = [
        facts(1, Some(0), None),
        facts(2, Some(0), Some(18_000)),
        facts(3, Some(2), None),
    ];
    assert_eq!(
        find_ominous_player(&detected, &players),
        Some((2, OminousEffect::TrialOmen)),
        "trial omen wins over any bad omen"
    );
    assert_eq!(
        find_ominous_player(&detected, &players[..1]),
        Some((1, OminousEffect::BadOmen))
    );
    assert_eq!(find_ominous_player(&detected, &players[..0]), None);
}

/// A player the spawner sees with bad omen turns it into trial omen and makes the spawner
/// ominous: the block state, both 3020 level events, the ominous config's timings, and the
/// conversion queued for the application.
#[test]
fn m11_bad_omen_turns_the_trial_spawner_ominous() {
    let mut config = Compound::new().with("normal_config", small_config());
    config.insert(
        "ominous_config",
        Compound::new()
            .with("ticks_between_spawn", 7)
            .with("total_mobs", Tag::Float(2.0))
            .with("spawn_potentials", potentials(zombie_at(2.5))),
    );
    let mut world = world_with(TrialState::WaitingForPlayers, false, config);
    let mut player = PlayerFacts::standing(1000, Vec3::new(-3.5, 64.0, 0.5));
    player.bad_omen = Some(2);
    world.set_players(vec![player]);
    assert_eq!(tick_at(&mut world, SCAN), TrialState::Active);
    assert!(state::get_bool(world.state(POS), "ominous"));
    assert_eq!(
        world.context_ref().omen_updates,
        [crate::world::OmenUpdate {
            player: 1000,
            remove_bad_omen: true,
            trial_omen: 54_000,
        }]
    );
    let events = level_events(&world);
    assert!(
        events.contains(&(EVENT_OMEN, POS, 1)),
        "at the spawner: {events:?}"
    );
    assert!(
        events.contains(&(EVENT_OMEN, BlockPos::new(-4, 65, 0), 0)),
        "at the player's eyes: {events:?}"
    );
    let saved = saved(&world);
    assert_eq!(
        saved.data.next_mob_spawns_at,
        SCAN + DETECT_PLAYER_SPAWN_BUFFER,
        "the detection buffer after the ominous config's tick"
    );
    assert_eq!(
        saved.data.cooldown_ends_at,
        SCAN + TICKS_BETWEEN_ITEM_SPAWNERS
    );
    assert_eq!(saved.data.total_mobs_spawned, 0);
}

/// A player with trial omen makes the spawner ominous without a conversion.
#[test]
fn m11_trial_omen_turns_the_trial_spawner_ominous() {
    let mut world = world_with(
        TrialState::WaitingForPlayers,
        false,
        Compound::new().with("normal_config", small_config()),
    );
    let mut player = PlayerFacts::standing(1000, Vec3::new(-3.5, 64.0, 0.5));
    player.trial_omen = Some(18_000);
    world.set_players(vec![player]);
    tick_at(&mut world, SCAN);
    assert!(state::get_bool(world.state(POS), "ominous"));
    assert!(world.context_ref().omen_updates.is_empty());
}

/// The conversion discards the wave: the tracked mobs, the total and the next spawn data are
/// reset, and the ominous potentials replace the normal one.
#[test]
fn m11_becoming_ominous_resets_the_wave() {
    let mut config = Compound::new().with("normal_config", small_config());
    config.insert(
        "ominous_config",
        Compound::new()
            .with("ticks_between_spawn", 7)
            .with("spawn_potentials", potentials(zombie_at(3.5))),
    );
    let next = Compound::new().with("entity", Compound::new().with("id", "minecraft:zombie"));
    let mut world = world_with(
        TrialState::Active,
        false,
        config
            .with("current_mobs", Tag::List(vec![uuid_tag(77)]))
            .with("total_mobs_spawned", 2)
            .with("spawn_data", next),
    );
    let mut player = PlayerFacts::standing(1000, Vec3::new(-3.5, 64.0, 0.5));
    player.bad_omen = Some(0);
    world.set_players(vec![player]);
    tick_at(&mut world, SCAN);
    let saved = saved(&world);
    assert!(saved.data.current_mobs.is_empty());
    assert_eq!(saved.data.total_mobs_spawned, 0);
    assert_eq!(
        saved.data.next_spawn_data, None,
        "the ominous potentials win"
    );
    assert_eq!(
        saved.data.next_mob_spawns_at,
        SCAN + DETECT_PLAYER_SPAWN_BUFFER
    );
}

#[test]
fn m11b_ominous_item_spawner_is_placed_above_a_mob_in_open_air() {
    // A clip that misses (open air above) still places the item spawner: vanilla uses the
    // block at the end of the segment, as `BlockHitResult.miss` carries it.
    let config = Compound::new()
        .with("total_mobs", Tag::Float(0.0))
        .with("simultaneous_mobs", Tag::Float(0.0))
        .with(
            "items_to_drop_when_ominous",
            "minecraft:spawners/trial_chamber/key",
        )
        .with("spawn_potentials", potentials(zombie_at(2.5)));
    let mut world = world_with(
        TrialState::Active,
        true,
        Compound::new().with("ominous_config", config),
    );
    let id = world.add_mob("minecraft:zombie", Vec3::new(-3.5, 64.0, 0.5));
    let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
    let mut nbt = world.block_entity(POS).unwrap().nbt.clone();
    nbt.insert("current_mobs", Tag::List(vec![uuid_tag(uuid)]));
    nbt.insert("registered_players", Tag::List(vec![uuid_tag(1000)]));
    world.block_entity_mut(POS).unwrap().nbt = nbt;
    assert_eq!(tick_at(&mut world, 3), TrialState::Active);
    let spawner = world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::OminousItemSpawner(spawner) => {
                Some((entity.base.pos, spawner.item.clone()))
            }
            _ => None,
        })
        .expect("no ominous item spawner was placed in open air");
    let (pos, item) = spawner;
    assert_eq!((pos.x, pos.z), (-3.5, 0.5), "{pos:?}");
    assert!([66.5, 67.5, 68.5, 69.5].contains(&pos.y), "{pos:?}");
    assert_eq!(item.item().name(), "minecraft:trial_key");
}

#[test]
fn m11b_ominous_item_spawner_holds_and_shoots_its_item() {
    use crate::entity::ominous_item_spawner::{self, OminousItemSpawner};
    use plank_items::{ItemId, ItemStack};

    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 63, 0), stone);
    let arrow = ItemStack::of(ItemId::from_name("minecraft:arrow").unwrap(), 1);
    let id = ominous_item_spawner::spawn(&mut world, Vec3::new(0.5, 64.0, 0.5), arrow).unwrap();
    let (uuid, after) = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::OminousItemSpawner(OminousItemSpawner {
            spawn_item_after_ticks,
            ..
        }) => (
            world.context_ref().entities.get(id).unwrap().base.uuid,
            *spawn_item_after_ticks,
        ),
        other => panic!("not an ominous item spawner: {other:?}"),
    };
    assert!((60..=120).contains(&after), "{after}");
    // The item is the synched DATA_ITEM value.
    let index = crate::entity::data::index(
        world.context_ref().entities.get(id).unwrap().base.type_id,
        "DATA_ITEM",
    )
    .unwrap();
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(index)
            .is_some()
    );
    for _ in 0..after {
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .tick_count += 1;
        ominous_item_spawner::tick(&mut world, id);
    }
    assert!(world.context_ref().entities.get(id).is_none());
    let projectile = world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::Projectile(projectile) => Some(projectile),
            _ => None,
        })
        .expect("the arrow was shot");
    assert!(projectile.kind.is_arrow());
    assert_eq!(projectile.common.owner, Some(uuid));
}

#[test]
fn m11b_ominous_item_spawner_drops_a_plain_item() {
    use crate::entity::ominous_item_spawner;
    use plank_items::{ItemId, ItemStack};

    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 63, 0), stone);
    let diamond = ItemStack::of(ItemId::from_name("minecraft:diamond").unwrap(), 2);
    let id = ominous_item_spawner::spawn(&mut world, Vec3::new(0.5, 64.0, 0.5), diamond).unwrap();
    let after = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::OminousItemSpawner(spawner) => spawner.spawn_item_after_ticks,
        other => panic!("not an ominous item spawner: {other:?}"),
    };
    for _ in 0..after {
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .tick_count += 1;
        ominous_item_spawner::tick(&mut world, id);
    }
    let item = world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item),
            _ => None,
        })
        .expect("the diamond was dropped");
    assert_eq!(
        item.stack().item(),
        ItemId::from_name("minecraft:diamond").unwrap()
    );
    assert_eq!(item.stack().count(), 2);
}

/// A world with an ominous item spawner holding `item` that goes after `after` ticks, and a
/// game event listener beside it. Returns the world and the entity id.
fn ominous_spawner_world(item: plank_items::ItemStack, after: i64) -> (MemoryWorld, i32) {
    use crate::entity::ominous_item_spawner;

    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 63, 0), stone);
    world.listen(BlockPos::new(2, 64, 0), 16);
    let id = ominous_item_spawner::spawn(&mut world, Vec3::new(0.5, 64.0, 0.5), item).unwrap();
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::OminousItemSpawner(spawner) => spawner.spawn_item_after_ticks = after,
        other => panic!("not an ominous item spawner: {other:?}"),
    }
    world.context().events.entities.take();
    world.context().events.drain().for_each(drop);
    world.take_game_events();
    (world, id)
}

/// One server tick of the spawner: the age goes up, then the entity ticks.
fn tick_ominous_spawner(world: &mut MemoryWorld, id: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count += 1;
    crate::entity::ominous_item_spawner::tick(world, id);
}

fn about_to_spawn_sounds(world: &mut MemoryWorld) -> usize {
    use crate::world::events::WorldEvent;
    let wanted =
        crate::entity::mob::sounds::sound_id("minecraft:block.trial_spawner.about_to_spawn_item");
    let count = world
        .context()
        .events
        .events()
        .iter()
        .filter(|event| matches!(event, WorldEvent::Sound { sound, .. } if Some(*sound) == wanted))
        .count();
    world.context().events.drain().for_each(drop);
    count
}

#[test]
fn close_fixes_empty_ominous_item_spawner_with_no_delay_is_killed_on_its_first_tick() {
    use crate::entity::RemovalReason;
    use crate::entity::events::EntityEvent;
    use crate::world::game_event::GameEvent;

    let (mut world, id) = ominous_spawner_world(plank_items::ItemStack::EMPTY, 0);
    tick_ominous_spawner(&mut world, id);
    assert!(world.context_ref().entities.get(id).is_none());
    // The sound plays at `after - 36`, which a delay of 0 never reaches.
    assert_eq!(about_to_spawn_sounds(&mut world), 0);
    let events = world.context().events.entities.take();
    assert_eq!(
        events,
        vec![EntityEvent::Removed {
            id,
            reason: RemovalReason::Killed
        }]
    );
    let posted = world.take_game_events();
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(posted[0].event, GameEvent::ENTITY_DIE);
    assert_eq!(posted[0].origin, Vec3::new(0.5, 64.0, 0.5));
    assert_eq!(
        posted[0].context.source,
        Some(crate::entity::EntityRef::Stored(id))
    );
}

#[test]
fn close_fixes_empty_ominous_item_spawner_plays_its_sound_and_is_killed_at_the_delay() {
    use crate::world::game_event::GameEvent;

    let (mut world, id) = ominous_spawner_world(plank_items::ItemStack::EMPTY, 50);
    let mut sounds = 0;
    for age in 1..50 {
        tick_ominous_spawner(&mut world, id);
        let heard = about_to_spawn_sounds(&mut world);
        // 50 - 36 = 14: the sound plays at that age whatever the item is.
        assert_eq!(heard, usize::from(age == 14), "age {age}");
        sounds += heard;
        assert!(world.context_ref().entities.get(id).is_some(), "age {age}");
    }
    assert_eq!(sounds, 1);
    tick_ominous_spawner(&mut world, id);
    assert!(world.context_ref().entities.get(id).is_none());
    let posted = world.take_game_events();
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(posted[0].event, GameEvent::ENTITY_DIE);
}

/// The order after the spawn of `item`: level event 3021, `ENTITY_PLACE`, removal as killed,
/// `ENTITY_DIE` with the spawner as its source.
fn check_ominous_spawn_order(item: plank_items::ItemStack, projectile: bool) {
    use crate::entity::events::EntityEvent;
    use crate::entity::{EntityRef, RemovalReason};
    use crate::world::game_event::GameEvent;

    let (mut world, id) = ominous_spawner_world(item, 40);
    for _ in 0..40 {
        tick_ominous_spawner(&mut world, id);
    }
    assert!(world.context_ref().entities.get(id).is_none());
    assert_eq!(about_to_spawn_sounds(&mut world), 1);
    let events = world.context().events.entities.take();
    let level = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EntityEvent::LevelEvent {
                    event: 3021,
                    data: 1,
                    ..
                }
            )
        })
        .expect("level event 3021");
    let removed = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Removed { id: gone, reason: RemovalReason::Killed } if *gone == id))
        .expect("removed as killed");
    assert!(level < removed, "{events:?}");
    assert!(events.iter().all(|e| !matches!(
        e,
        EntityEvent::Removed {
            reason: RemovalReason::Discarded,
            ..
        }
    )));
    let posted = world.take_game_events();
    let kinds: Vec<_> = posted.iter().map(|p| p.event).collect();
    assert_eq!(kinds, vec![GameEvent::ENTITY_PLACE, GameEvent::ENTITY_DIE]);
    assert_eq!(posted[1].context.source, Some(EntityRef::Stored(id)));
    assert_eq!(posted[1].origin, Vec3::new(0.5, 64.0, 0.5));
    let placed = posted[0].context.source.expect("the spawned entity");
    assert_ne!(placed, EntityRef::Stored(id));
    let spawned = world.context_ref().entities.iter().any(|e| {
        matches!(e.kind, EntityKind::Projectile(_)) == projectile
            && Some(EntityRef::Stored(e.base.id)) == Some(placed)
    });
    assert!(spawned);
}

#[test]
fn close_fixes_ominous_item_spawner_orders_the_events_after_a_plain_item() {
    use plank_items::{ItemId, ItemStack};
    plank_mojang::testing::install_registries().expect("official server jar");
    check_ominous_spawn_order(
        ItemStack::of(ItemId::from_name("minecraft:diamond").unwrap(), 1),
        false,
    );
}

#[test]
fn close_fixes_ominous_item_spawner_orders_the_events_after_a_projectile() {
    use plank_items::{ItemId, ItemStack};
    plank_mojang::testing::install_registries().expect("official server jar");
    check_ominous_spawn_order(
        ItemStack::of(ItemId::from_name("minecraft:arrow").unwrap(), 1),
        true,
    );
}

/// `getDispensingItems` passes `world seed + low resolution position` as the table seed,
/// and a zero seed is no seed (`LootContext.Builder.withOptionalRandomSeed`): the roll
/// then draws from the table's own random sequence.
#[test]
fn a_zero_item_seed_draws_from_the_table_sequence() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let pos = BlockPos::new(45, 25, -10);
    let seed = -low_resolution_pos(pos);
    let mut world = MemoryWorld::new();
    world.context().loot_sequences = crate::loot::random::RandomSequences::new(seed);
    let config = TrialConfig::default();
    assert!(!dispensing_items(&mut world, &config, pos).is_empty());
    let id = &config.items_to_drop_when_ominous;
    let after =
        crate::loot::random::RandomSource::next_long(world.context().loot_sequences.get(id));
    let mut fresh = crate::loot::random::sequence(seed, id);
    assert_ne!(
        after,
        crate::loot::random::RandomSource::next_long(&mut fresh),
        "the sequence moved"
    );
}

#[test]
fn equipment_slot_resolution_never_falls_back_for_an_equippable() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let item =
        |name: &str| plank_items::ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), 1);
    let helmet = item("minecraft:diamond_helmet");
    let stick = item("minecraft:stick");
    let slot = |stack, taken: &[EquipmentSlot]| resolve_equipment_slot(stack, taken);
    let empty = plank_items::ItemStack::EMPTY;
    assert_eq!(slot(&empty, &[]), None);
    assert_eq!(slot(&helmet, &[]), Some(EquipmentSlot::Head));
    // Its own slot is taken: the free main hand is not a second choice.
    assert_eq!(slot(&helmet, &[EquipmentSlot::Head]), None);
    assert_eq!(
        slot(&stick, &[EquipmentSlot::Head]),
        Some(EquipmentSlot::Mainhand)
    );
    assert_eq!(slot(&stick, &[EquipmentSlot::Mainhand]), None);
}
