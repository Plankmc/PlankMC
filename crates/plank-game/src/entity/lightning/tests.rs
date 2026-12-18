//! The bolt, thunder hits, charged creepers, the pig and Channeling (M11c1 LT).

use std::sync::Arc;

use plank_data::blocks::default_state;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::blocks::families::state::get_bool;
use crate::entity::players::NoPlayers;
use crate::entity::projectile::{Projectile, ProjectileKind};
use crate::entity::{EntityBase, add_fresh_entity};
use crate::hooks::{CreeperPower, GameHooks, Scope};
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

const FLOOR_Y: i32 = 63;
const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

/// A stone floor under a thunderstorm on normal, fire allowed everywhere.
fn storm() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    for x in -12..16 {
        for z in -8..8 {
            world.put(BlockPos::new(x, FLOOR_Y, z), s("stone"));
        }
    }
    let environment = &mut world.context().environment;
    environment.raining = true;
    environment.thundering = true;
    environment.difficulty = 2;
    world.context().rules.fire_spread_radius_around_player = -1;
    world.seed_randoms(11, 12, 13);
    world
}

fn bolt_of(world: &MemoryWorld, id: i32) -> Option<LightningBolt> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Lightning(bolt) => Some(bolt.clone()),
        _ => None,
    }
}

fn bolts(world: &MemoryWorld) -> Vec<(Vec3, LightningBolt)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Lightning(bolt) => Some((e.base.pos, bolt.clone())),
            _ => None,
        })
        .collect()
}

fn mob(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn fire_ticks(world: &MemoryWorld, id: i32) -> i32 {
    world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .remaining_fire_ticks
}

#[derive(Debug)]
struct Cancelling;

impl GameHooks for Cancelling {
    fn weather_lightning_strike(&self, scope: Scope, event: &LightningStrike) -> Decision {
        let _ = (scope, event);
        Decision::Cancel
    }

    fn creeper_power(&self, scope: Scope, event: &CreeperPower) -> Decision {
        let _ = (scope, event);
        Decision::Cancel
    }
}

/// The constructor's draws: the UUID, the seed, then `nextInt(3) + 1` flashes from `E`.
#[test]
fn bolt_draws_its_seed_and_flashes_from_e() {
    let mut world = storm();
    let id = strike(&mut world, AT, false, None, LightningCause::Weather).unwrap();
    let mut e = JavaRandom::new(11);
    let _ = insecure_uuid(&mut e);
    let expected = LightningBolt::new(&mut e);
    let bolt = bolt_of(&world, id).unwrap();
    assert_eq!(
        (bolt.seed, bolt.flashes, bolt.life),
        (expected.seed, expected.flashes, 2)
    );
    assert!((1..=3).contains(&bolt.flashes));
}

/// A struck mob takes 5 lightning damage and, its fire ticks reaching 0, 8 seconds of fire;
/// every later tick with life ≥ 0 hits it again (2 + 2 per flash), then the bolt leaves.
#[test]
fn bolt_hits_for_each_flash_then_leaves() {
    let mut world = storm();
    let cow = world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .remaining_fire_ticks = -1;
    let id = strike(&mut world, AT, false, None, LightningCause::Weather).unwrap();
    let flashes = bolt_of(&world, id).unwrap().flashes;
    tick(&mut world, &mut NoPlayers, id);
    assert_eq!(mob(&world, cow).living.health, 5.0);
    assert_eq!(fire_ticks(&world, cow), 160);
    assert_eq!(bolt_of(&world, id).unwrap().hit, vec![cow]);
    let mut ticks = 1;
    while bolt_of(&world, id).is_some() {
        tick(&mut world, &mut NoPlayers, id);
        ticks += 1;
        assert!(ticks < 100, "the bolt never left");
    }
    assert_eq!(fire_ticks(&world, cow) - 160 + 1, 2 + 2 * flashes);
}

/// Normal and hard set fire at the bolt's block (and up to four more); easy and peaceful do
/// not on the first tick; a visual-only bolt never does and hits nothing.
#[test]
fn first_tick_fire_by_difficulty() {
    for difficulty in 0..=3 {
        let mut world = storm();
        world.context().environment.difficulty = difficulty;
        let id = strike(&mut world, AT, false, None, LightningCause::Weather).unwrap();
        tick(&mut world, &mut NoPlayers, id);
        let lit = bolt_of(&world, id).unwrap().blocks_set_on_fire;
        let fire_here = world.state(BlockPos::new(0, 64, 0)) == s("fire");
        if difficulty >= 2 {
            assert!(
                fire_here && (1..=5).contains(&lit),
                "difficulty {difficulty}"
            );
        } else {
            assert!(!fire_here && lit == 0, "difficulty {difficulty}");
        }
    }
    let mut world = storm();
    let cow = world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    let id = strike(&mut world, AT, true, None, LightningCause::Weather).unwrap();
    tick(&mut world, &mut NoPlayers, id);
    assert_eq!(world.state(BlockPos::new(0, 64, 0)), 0);
    assert_eq!(mob(&world, cow).living.health, 10.0);
}

/// The rod under a bolt is powered; the oxidized copper under a bolt goes back to copper.
#[test]
fn bolt_powers_the_rod_and_cleans_copper() {
    let mut world = storm();
    world.put(BlockPos::new(0, 64, 0), s("lightning_rod"));
    let id = strike(
        &mut world,
        Vec3::new(0.5, 65.0, 0.5),
        false,
        None,
        LightningCause::Weather,
    )
    .unwrap();
    tick(&mut world, &mut NoPlayers, id);
    assert!(get_bool(world.state(BlockPos::new(0, 64, 0)), "powered"));

    let mut world = storm();
    world.put(BlockPos::new(0, FLOOR_Y, 0), s("oxidized_copper"));
    let id = strike(&mut world, AT, false, None, LightningCause::Weather).unwrap();
    tick(&mut world, &mut NoPlayers, id);
    assert_eq!(world.state(BlockPos::new(0, FLOOR_Y, 0)), s("copper_block"));
    assert_eq!(weathering::previous_stage(s("copper_block")), None);
    assert_eq!(
        weathering::previous_stage(s("weathered_cut_copper")),
        Some(s("exposed_cut_copper"))
    );
}

/// A cancelled `weather.lightning_strike` adds no bolt.
#[test]
fn cancelled_strike_adds_nothing() {
    let mut world = storm();
    world.context().hooks = Arc::new(Cancelling);
    assert_eq!(
        strike(&mut world, AT, false, None, LightningCause::Weather),
        None
    );
    assert!(bolts(&world).is_empty());
}

/// A struck creeper takes the base hit and is charged (its synched flag too); a cancelled
/// `entity.creeper_power` leaves it uncharged.
#[test]
fn struck_creeper_is_charged() {
    for cancel in [false, true] {
        let mut world = storm();
        if cancel {
            world.context().hooks = Arc::new(Cancelling);
        }
        let creeper = world.add_mob("minecraft:creeper", Vec3::new(1.5, 64.0, 0.5));
        let id = create(&mut world, AT);
        let id = add_fresh_entity(&mut world, id);
        tick(&mut world, &mut NoPlayers, id);
        let creeper_mob = mob(&world, creeper);
        assert_eq!(creeper_mob.living.health, 15.0);
        let crate::entity::mob::species::Species::Creeper(data) = &creeper_mob.species else {
            panic!("not a creeper");
        };
        assert_eq!(data.powered, !cancel);
    }
}

fn head_count(world: &MemoryWorld, head: &str) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|e| match &e.kind {
            EntityKind::Item(item) => item.stack().item().name() == head,
            _ => false,
        })
        .count()
}

/// A charged creeper's kill drops the victim's head once per creeper; an uncharged one none.
#[test]
fn charged_creeper_drops_one_head() {
    let mut world = storm();
    let creeper = world.add_mob("minecraft:creeper", Vec3::new(5.5, 64.0, 0.5));
    let kill = |world: &mut MemoryWorld, x: f64| {
        let zombie = world.add_mob("minecraft:zombie", Vec3::new(x, 64.0, 0.5));
        let mut source = DamageSource::of("minecraft:mob_attack");
        source.causing = Some(EntityRef::Stored(creeper));
        source.direct = Some(EntityRef::Stored(creeper));
        crate::entity::mob::death::die(world, zombie, &source);
    };
    kill(&mut world, 0.5);
    assert_eq!(head_count(&world, "minecraft:zombie_head"), 0);
    if let Some(entity) = world.context().entities.get_mut(creeper)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let crate::entity::mob::species::Species::Creeper(data) = &mut mob.species
    {
        data.powered = true;
    }
    kill(&mut world, 1.5);
    assert_eq!(head_count(&world, "minecraft:zombie_head"), 1);
    kill(&mut world, 2.5);
    assert_eq!(
        head_count(&world, "minecraft:zombie_head"),
        1,
        "one head per creeper"
    );
}

/// A struck pig outside peaceful turns into a zombified piglin with a golden weapon and
/// persistence; until zombified piglins are simulated it takes the base hit. On peaceful it
/// always takes the base hit.
#[test]
fn struck_pig_converts_outside_peaceful() {
    let piglin_type = crate::entity::types::type_id("minecraft:zombified_piglin").unwrap();
    let simulated = crate::entity::mob::species::Species::for_type(piglin_type).has_runtime_codec();
    for difficulty in [0, 2] {
        let mut world = storm();
        world.context().environment.difficulty = difficulty;
        let pig = world.add_mob("minecraft:pig", Vec3::new(1.5, 64.0, 0.5));
        let id = create(&mut world, AT);
        let id = add_fresh_entity(&mut world, id);
        tick(&mut world, &mut NoPlayers, id);
        if difficulty == 0 || !simulated {
            assert_eq!(
                mob(&world, pig).living.health,
                5.0,
                "difficulty {difficulty}"
            );
            continue;
        }
        assert!(world.context_ref().entities.get(pig).is_none());
        let piglin = world
            .context_ref()
            .entities
            .iter()
            .find(|e| e.base.type_id == piglin_type)
            .map(|e| e.base.id)
            .expect("a zombified piglin");
        let piglin_mob = mob(&world, piglin);
        assert!(piglin_mob.mob.persistence_required);
        let hand = piglin_mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand);
        assert!(matches!(
            hand.item().name(),
            "minecraft:golden_sword" | "minecraft:golden_spear"
        ));
    }
}

/// Channeling: a trident thrown by a player that hurts a mob under the open sky during a
/// thunderstorm calls a bolt on it (cause: the player); without thunder it does not.
#[test]
fn channeling_trident_calls_a_bolt() {
    for thundering in [true, false] {
        let mut world = storm();
        world.context().environment.thundering = thundering;
        // The stored entities are numbered from 1: the player needs an id of its own.
        world.add_player(PlayerFacts::standing(500, Vec3::new(-8.5, 64.0, 0.5)));
        let cow = world.add_mob("minecraft:cow", Vec3::new(6.5, 64.0, 0.5));
        assert_ne!(cow, 500);
        let type_id = crate::entity::types::type_id("minecraft:trident").unwrap();
        let info = crate::entity::types::info(type_id).unwrap();
        let tid = world.context().entity_ids.next();
        let mut base = EntityBase::new(
            tid,
            0x7000,
            type_id,
            Vec3::new(3.5, 64.4, 0.5),
            info.width,
            info.height,
        );
        base.motion = Vec3::new(1.5, 0.0, 0.0);
        base.no_gravity = true;
        let mut projectile = Projectile::for_type("minecraft:trident").unwrap();
        projectile.common.owner = Some(500);
        if let ProjectileKind::Trident(trident) = &mut projectile.kind {
            trident.arrow.item =
                crate::loot::tests::tool("minecraft:trident", &[("minecraft:channeling", 1)]);
        }
        add_fresh_entity(
            &mut world,
            Entity {
                base,
                kind: EntityKind::Projectile(Box::new(projectile)),
            },
        );
        let mut found = Vec::new();
        for _ in 0..10 {
            world.step(1);
            found = bolts(&world);
            if !found.is_empty() {
                break;
            }
        }
        if !thundering {
            assert!(found.is_empty());
            continue;
        }
        let (pos, bolt) = found.first().expect("a bolt");
        assert_eq!(bolt.cause, Some(500));
        let cow_pos = world.context_ref().entities.get(cow).map(|e| e.base.pos);
        assert!(
            (pos.x - 6.5).abs() < 1.0,
            "bolt at {pos:?}, cow at {cow_pos:?}"
        );
    }
}

/// Channeling: when the bolt it called strikes, the thrower gets `channeled_lightning`
/// with the struck entities as victims.
#[test]
fn channeling_awards_its_trigger_on_the_struck_mob() {
    let mut world = storm();
    world.context().environment.thundering = true;
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    world.add_player(PlayerFacts::standing(500, Vec3::new(-8.5, 64.0, 0.5)));
    let cow = world.add_mob("minecraft:cow", Vec3::new(6.5, 64.0, 0.5));
    let type_id = crate::entity::types::type_id("minecraft:trident").unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let tid = world.context().entity_ids.next();
    let mut base = EntityBase::new(
        tid,
        0x7000,
        type_id,
        Vec3::new(3.5, 64.4, 0.5),
        info.width,
        info.height,
    );
    base.motion = Vec3::new(1.5, 0.0, 0.0);
    base.no_gravity = true;
    let mut projectile = Projectile::for_type("minecraft:trident").unwrap();
    projectile.common.owner = Some(500);
    if let ProjectileKind::Trident(trident) = &mut projectile.kind {
        trident.arrow.item =
            crate::loot::tests::tool("minecraft:trident", &[("minecraft:channeling", 1)]);
    }
    add_fresh_entity(
        &mut world,
        Entity {
            base,
            kind: EntityKind::Projectile(Box::new(projectile)),
        },
    );
    for _ in 0..30 {
        world.step(1);
        if awards
            .facts
            .lock()
            .unwrap()
            .iter()
            .any(|(_, trigger, _)| *trigger == "minecraft:channeled_lightning")
        {
            break;
        }
    }
    let recorded = awards.facts.lock().unwrap().clone();
    let recorded: Vec<_> = recorded
        .into_iter()
        .filter(|(_, trigger, _)| *trigger == "minecraft:channeled_lightning")
        .collect();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let (player, trigger, facts) = &recorded[0];
    assert_eq!((*player, *trigger), (500, "minecraft:channeled_lightning"));
    assert!(
        facts
            .victims
            .iter()
            .any(|victim| victim.entity_type == "minecraft:cow"),
        "the cow is a victim: {facts:?}"
    );
    let _ = cow;
}

/// When a bolt finishes, nearby players get `lightning_strike` with the bolt and the
/// alive entities around it that it did not hit.
#[test]
fn a_finished_bolt_awards_lightning_strike_to_nearby_players() {
    let mut world = storm();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    world.add_player(PlayerFacts::standing(500, Vec3::new(2.5, 64.0, 0.5)));
    let villager = world.add_mob("minecraft:villager", Vec3::new(10.5, 64.0, 0.5));
    strike(&mut world, AT, false, None, LightningCause::Weather).unwrap();
    for _ in 0..300 {
        world.step(1);
        if bolts(&world).is_empty() {
            break;
        }
    }
    assert!(bolts(&world).is_empty(), "the bolt finished");
    let recorded = awards.facts.lock().unwrap().clone();
    let strikes: Vec<_> = recorded
        .into_iter()
        .filter(|(_, trigger, _)| *trigger == "minecraft:lightning_strike")
        .collect();
    assert_eq!(strikes.len(), 1, "{strikes:?}");
    let (player, _, facts) = &strikes[0];
    assert_eq!(*player, 500);
    let lightning = facts.lightning.as_ref().expect("the lightning fact");
    assert_eq!(lightning.entity_type, "minecraft:lightning_bolt");
    assert!(
        facts
            .victims
            .iter()
            .any(|victim| victim.entity_type == "minecraft:villager"),
        "the villager watched the strike: {facts:?}"
    );
    let _ = villager;
}
