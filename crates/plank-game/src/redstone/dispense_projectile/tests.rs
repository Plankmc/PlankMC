//! Dispensers shooting projectiles (M10b design B37; X1 S15; package PB): the 13 items'
//! records (type, position, motion from the entity random's spread, kind fields), Paper's
//! order (the spawn, then the item's level event, then the smoke), the fire and wind charges'
//! level-random direction draws, and a whole dispenser tick.

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::container::insert::testing::{container, summary};
use crate::entity::projectile::shoot::{SPREAD, movement_to_shoot};
use crate::loot::random::LegacyRandom;
use crate::redstone::interact::testing::sw;
use crate::world::memory::MemoryWorld;

/// A dispenser at x 0, as in X1 S15 (its centre is (0.5, −59.5, 0.5)).
const P: BlockPos = BlockPos::new(0, -60, 0);

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world.context().entity_random = JavaRandom::new(0x5EED);
    world.context().random = LegacyRandom::new(77);
    world
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

/// The only record in the store.
fn only(world: &MemoryWorld) -> &Entity {
    let mut records = world.context_ref().entities.iter();
    let record = records.next().expect("a projectile");
    assert!(records.next().is_none());
    record
}

fn projectile_of(entity: &Entity) -> &Projectile {
    match &entity.kind {
        EntityKind::Projectile(projectile) => projectile,
        other => panic!("not a projectile: {other:?}"),
    }
}

fn close(a: Vec3, b: Vec3) -> bool {
    (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9 && (a.z - b.z).abs() < 1e-9
}

/// One dispensed item: the entity it makes, where, the shot's power and uncertainty.
struct Case {
    item: &'static str,
    entity: &'static str,
    pos: Vec3,
    power: f32,
    uncertainty: f32,
    event: i32,
}

const fn case(
    item: &'static str,
    entity: &'static str,
    pos: (f64, f64),
    power: f32,
    uncertainty: f32,
    event: i32,
) -> Case {
    Case {
        item,
        entity,
        pos: Vec3::new(pos.0, pos.1, 0.5),
        power,
        uncertainty,
        event,
    }
}

/// The 13 items east of the dispenser (X1 S15's positions).
const CASES: [Case; 13] = [
    case("arrow", "arrow", (1.2, -59.4), 1.1, 6.0, LAUNCH),
    case("tipped_arrow", "arrow", (1.2, -59.4), 1.1, 6.0, LAUNCH),
    case(
        "spectral_arrow",
        "spectral_arrow",
        (1.2, -59.4),
        1.1,
        6.0,
        LAUNCH,
    ),
    case("snowball", "snowball", (1.2, -59.4), 1.1, 6.0, LAUNCH),
    case("egg", "egg", (1.2, -59.4), 1.1, 6.0, LAUNCH),
    case("blue_egg", "egg", (1.2, -59.4), 1.1, 6.0, LAUNCH),
    case("brown_egg", "egg", (1.2, -59.4), 1.1, 6.0, LAUNCH),
    case(
        "experience_bottle",
        "experience_bottle",
        (1.2, -59.4),
        1.375,
        3.0,
        LAUNCH,
    ),
    case(
        "splash_potion",
        "splash_potion",
        (1.2, -59.4),
        1.375,
        3.0,
        LAUNCH,
    ),
    case(
        "lingering_potion",
        "lingering_potion",
        (1.2, -59.4),
        1.375,
        3.0,
        LAUNCH,
    ),
    case(
        "firework_rocket",
        "firework_rocket",
        (1.00001, -59.5),
        0.5,
        1.0,
        FIREWORK_LAUNCH,
    ),
    case(
        "fire_charge",
        "small_fireball",
        (1.5, -59.5),
        1.0,
        6.666_666_5,
        FIRE_CHARGE_LAUNCH,
    ),
    case(
        "wind_charge",
        "wind_charge",
        (1.5, -59.5),
        1.0,
        6.666_666_5,
        WIND_CHARGE_LAUNCH,
    ),
];

/// B37 (X1 S15): each of the 13 items spawns its entity at its position with no owner, a
/// one-item stack (arrows: pickup ALLOWED; fireworks: shot at an angle, lifetime
/// `10 × (1 + flight_duration) + nextInt(6) + nextInt(7)`, 20 + … for a plain rocket; fire charges acceleration 0.1, wind charges 0), and a
/// motion that is exactly `shoot` along the facing from the entity random (after the UUID and,
/// for fireworks, the constructor's draws), within the spread bound of its power and
/// uncertainty; the stack shrinks by one.
#[test]
fn dispense_thirteen_items_positions_powers() {
    assert_eq!(CASES.len(), PROJECTILE_ITEM_COUNT);
    for case in CASES {
        let mut world = world();
        let item = format!("minecraft:{}", case.item);
        let mut dispensed = stack(&item, 3);
        let config = config(&dispensed).unwrap();
        assert!((config.power - case.power).abs() < 1e-6, "{item}");
        assert!(
            (config.uncertainty - case.uncertainty).abs() < 1e-6,
            "{item}"
        );
        assert_eq!(config.event, Some(case.event), "{item}");
        // The entity random as the dispense will use it.
        let mut random = world.context_ref().entity_random.clone();
        let uuid = insecure_uuid(&mut random);
        let mut lifetime = None;
        if case.entity == "firework_rocket" {
            random.triangle(0.0, 0.002_297);
            random.triangle(0.0, 0.002_297);
            // The rocket item's default `fireworks` component has `flight_duration` 1.
            lifetime = Some(20 + random.next_int(6) + random.next_int(7));
        }
        let east = Vec3::new(1.0, 0.0, 0.0);
        let motion = movement_to_shoot(&mut random, east, case.power, case.uncertainty);
        assert!(dispense(&mut world, P, Direction::East, &mut dispensed));
        assert_eq!(dispensed.count(), 2, "{item}");
        let entity = only(&world);
        let base = &entity.base;
        assert_eq!(
            types::type_name(base.type_id),
            Some(format!("minecraft:{}", case.entity).as_str())
        );
        assert!(close(base.pos, case.pos), "{item}: {:?}", base.pos);
        assert_eq!(base.motion, motion, "{item}");
        assert!(base.needs_sync);
        assert_eq!(base.uuid, uuid, "{item}");
        // Within the spread bound: each axis off the unit direction by less than
        // `0.0172275 × uncertainty`, times the power.
        let bound = SPREAD * f64::from(case.uncertainty) * f64::from(case.power) + 1e-12;
        let unit = [1.0, 0.0, 0.0].map(|axis: f64| axis * f64::from(case.power));
        for (got, aim) in [base.motion.x, base.motion.y, base.motion.z]
            .into_iter()
            .zip(unit)
        {
            assert!((got - aim).abs() < bound, "{item}: {got} vs {aim}");
        }
        let projectile = projectile_of(entity);
        assert_eq!(projectile.common.owner, None, "{item}");
        match &projectile.kind {
            ProjectileKind::Arrow(arrow) | ProjectileKind::SpectralArrow(arrow) => {
                assert_eq!(arrow.pickup, Pickup::Allowed);
                assert_eq!(arrow.item, stack(&item, 1));
                assert!(!arrow.crit && arrow.weapon.is_none());
            }
            ProjectileKind::Snowball(thrown)
            | ProjectileKind::Egg(thrown)
            | ProjectileKind::ExperienceBottle(thrown)
            | ProjectileKind::SplashPotion(thrown)
            | ProjectileKind::LingeringPotion(thrown) => {
                assert_eq!(thrown.stack, stack(&item, 1));
            }
            ProjectileKind::FireworkRocket(firework) => {
                assert_eq!(firework.stack, stack(&item, 1));
                assert!(firework.shot_at_angle);
                assert_eq!(firework.life, 0);
                assert_eq!(Some(firework.lifetime), lifetime);
            }
            ProjectileKind::SmallFireball(fireball) => {
                assert_eq!(fireball.stack, stack(&item, 1));
                assert!((fireball.acceleration_power - 0.1).abs() < f64::EPSILON);
            }
            ProjectileKind::WindCharge(charge) => {
                assert!(charge.acceleration_power.abs() < f64::EPSILON);
            }
            other => panic!("{item}: {other:?}"),
        }
    }
}

/// The number of items `ProjectileDispenseBehavior` shoots.
const PROJECTILE_ITEM_COUNT: usize = 13;

/// B37 (X1 S15): Paper's order in the entity outbox: the spawn, then the item's level event
/// (data 0), then the smoke with the facing (5 for east); nothing goes to the block outbox.
/// Another item, or an empty stack, dispenses nothing.
#[test]
fn dispense_order_entity_then_events_s15() {
    for (item, event) in [
        ("arrow", LAUNCH),
        ("splash_potion", LAUNCH),
        ("firework_rocket", FIREWORK_LAUNCH),
        ("fire_charge", FIRE_CHARGE_LAUNCH),
        ("wind_charge", WIND_CHARGE_LAUNCH),
    ] {
        let mut world = world();
        let mut dispensed = stack(&format!("minecraft:{item}"), 1);
        assert!(dispense(&mut world, P, Direction::East, &mut dispensed));
        assert!(dispensed.is_empty());
        let id = only(&world).id();
        assert_eq!(
            world.context().events.entities.take(),
            [
                EntityEvent::Spawned { id },
                EntityEvent::LevelEvent {
                    event,
                    pos: P,
                    data: 0
                },
                EntityEvent::LevelEvent {
                    event: SMOKE,
                    pos: P,
                    data: 5
                },
            ],
            "{item}"
        );
        assert!(world.context_ref().events.events().is_empty(), "{item}");
    }
    let mut world = world();
    let mut dirt = stack("minecraft:dirt", 2);
    assert!(!dispense(&mut world, P, Direction::East, &mut dirt));
    assert_eq!(dirt.count(), 2);
    let mut empty = ItemStack::EMPTY;
    assert!(!dispense(&mut world, P, Direction::East, &mut empty));
    assert!(world.context_ref().entities.is_empty());
    assert!(world.context().events.entities.take().is_empty());
    // Through the dispenser's tick: the slot shrinks and the arrow leaves.
    let state = sw("dispenser", &[("facing", "up")]);
    container(
        &mut world,
        P,
        state,
        "dispenser",
        &[(4, stack("minecraft:arrow", 5))],
    );
    crate::redstone::dispenser::tick(&mut world, state, P);
    assert_eq!(summary(&mut world, P), vec![(4, "arrow".to_owned(), 4)]);
    let arrow = only(&world);
    assert!(close(arrow.base.pos, Vec3::new(0.5, -58.7, 0.5)));
    assert!(arrow.base.motion.y > 0.9);
}

/// B37: a fire charge and a wind charge first draw three `triangle(step, 0.11485)` from the
/// level random (their construction direction, which `shoot` then replaces: the motion is the
/// entity random's spread around the facing); they spawn at the next block's centre; the other
/// items leave the level random alone.
#[test]
fn fire_charge_level_random_direction() {
    for (item, draws) in [
        ("fire_charge", true),
        ("wind_charge", true),
        ("arrow", false),
        ("firework_rocket", false),
    ] {
        let mut world = world();
        let mut level = world.context_ref().random.clone();
        if draws {
            for mean in [0.0, 0.0, -1.0] {
                level.triangle(mean, CHARGE_SPREAD);
            }
        }
        let mut dispensed = stack(&format!("minecraft:{item}"), 1);
        assert!(dispense(&mut world, P, Direction::North, &mut dispensed));
        assert_eq!(world.context_ref().random, level, "{item}");
        let base = &only(&world).base;
        if draws {
            assert!(close(base.pos, Vec3::new(0.5, -59.5, -0.5)), "{item}");
            // Speed about 1 (power 1.0 with uncertainty 6.67), heading north.
            assert!(base.motion.z < -0.8, "{item}: {:?}", base.motion);
        }
    }
}

/// Both versions: for each of the 13 items the exact event list of the entity outbox and the
/// random state after the shot.
///
/// * 26.3: the spawn, the item's launch level event (data 0), the smoke (facing 5); the level
///   random only draws the fire and wind charges' construction direction.
/// * 26.4: the spawn, the smoke, then a launch sound at the dispenser's centre moved half a
///   block east, source BLOCKS, its volume and pitch sampled from the level random (constant
///   providers draw nothing; the fire charge's trapezoid draws two floats, the wind charge's
///   uniform one). The level random is replayed independently and must match.
#[test]
fn dispense_thirteen_items_events_and_random_state_both_versions() {
    use plank_data::GameVersion;
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            for case in CASES {
                let mut world = world();
                let item = format!("minecraft:{}", case.item);
                let mut dispensed = stack(&item, 1);
                let mut level = world.context_ref().random.clone();
                let mut entity = world.context_ref().entity_random.clone();
                let charge = matches!(case.item, "fire_charge" | "wind_charge");
                if charge {
                    for mean in [1.0, 0.0, 0.0] {
                        level.triangle(mean, CHARGE_SPREAD);
                    }
                }
                let mut sound = None;
                if version == GameVersion::V26_4 {
                    let (name, volume, pitch) = match case.item {
                        "fire_charge" => {
                            let f = level.next_float();
                            let g = level.next_float();
                            ("minecraft:entity.blaze.shoot", 2.0, 0.8 + f * 0.2 + g * 0.2)
                        }
                        "wind_charge" => {
                            let f = level.next_float();
                            (
                                "minecraft:entity.wind_charge.throw",
                                0.5,
                                0.333_333_34 + f * (0.5 - 0.333_333_34),
                            )
                        }
                        "firework_rocket" => ("minecraft:entity.firework_rocket.shoot", 1.0, 1.2),
                        _ => ("minecraft:block.dispenser.launch", 1.0, 1.2),
                    };
                    sound = Some((name, volume, pitch));
                }
                let uuid = insecure_uuid(&mut entity);
                if case.item == "firework_rocket" {
                    entity.triangle(0.0, 0.002_297);
                    entity.triangle(0.0, 0.002_297);
                    let _ = entity.next_int(6);
                    let _ = entity.next_int(7);
                }
                let motion = movement_to_shoot(
                    &mut entity,
                    Vec3::new(1.0, 0.0, 0.0),
                    case.power,
                    case.uncertainty,
                );
                assert!(dispense(&mut world, P, Direction::East, &mut dispensed));
                assert_eq!(world.context_ref().random, level, "{}", case.item);
                assert_eq!(world.context_ref().entity_random, entity, "{}", case.item);
                let spawned = only(&world);
                assert_eq!(spawned.base.uuid, uuid);
                assert_eq!(spawned.base.motion, motion);
                let id = spawned.id();
                let mut expected_events = vec![EntityEvent::Spawned { id }];
                match (version, sound) {
                    (GameVersion::V26_3, _) => {
                        expected_events.push(EntityEvent::LevelEvent {
                            event: case.event,
                            pos: P,
                            data: 0,
                        });
                        expected_events.push(EntityEvent::LevelEvent {
                            event: SMOKE,
                            pos: P,
                            data: 5,
                        });
                    }
                    (GameVersion::V26_4, Some((name, volume, pitch))) => {
                        expected_events.push(EntityEvent::LevelEvent {
                            event: SMOKE,
                            pos: P,
                            data: 5,
                        });
                        let sound = crate::blocks::sign::sound_id(name).unwrap();
                        expected_events.push(EntityEvent::Sound {
                            sound,
                            source: SoundSource::Blocks,
                            pos: Vec3::new(1.0, -59.5, 0.5),
                            volume,
                            pitch,
                            except: None,
                        });
                    }
                    (GameVersion::V26_4, None) => unreachable!(),
                }
                assert_eq!(
                    world.context().events.entities.take(),
                    expected_events,
                    "{}",
                    case.item
                );
                assert!(world.context_ref().events.events().is_empty());
            }
        });
    }
}

/// The ominous item spawner's launch: 26.3 sends the item's override dispense level event at
/// the block (firework 1004, fire charge 1018, wind charge 1051; an arrow sends none); 26.4
/// sends no level event and plays only an explicitly configured sound at the exact position
/// with source NEUTRAL, sampling volume then pitch from the entity random before the
/// projectile's own draws.
#[test]
#[allow(clippy::too_many_lines, reason = "one table row per item and version")]
fn ominous_spawner_launch_sound_both_versions() {
    use plank_data::GameVersion;
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            for (item, event, sound) in [
                ("arrow", None, None),
                (
                    "firework_rocket",
                    Some(FIREWORK_LAUNCH),
                    Some(("minecraft:entity.firework_rocket.shoot", 1.0)),
                ),
                (
                    "fire_charge",
                    Some(FIRE_CHARGE_LAUNCH),
                    Some(("minecraft:entity.blaze.shoot", 2.0)),
                ),
                (
                    "wind_charge",
                    Some(WIND_CHARGE_LAUNCH),
                    Some(("minecraft:entity.wind_charge.throw", 0.5)),
                ),
            ] {
                let mut world = world();
                let position = Vec3::new(0.5, 64.0, 0.5);
                let stack = stack(&format!("minecraft:{item}"), 1);
                let config = config(&stack).unwrap();
                let mut level = world.context_ref().random.clone();
                let mut entity = world.context_ref().entity_random.clone();
                if matches!(item, "fire_charge" | "wind_charge") {
                    for _ in 0..3 {
                        level.triangle(0.0, CHARGE_SPREAD);
                    }
                }
                let expected_sound = if version == GameVersion::V26_4 {
                    sound.map(|(name, volume)| {
                        let pitch = match item {
                            "fire_charge" => {
                                let f = entity.next_float();
                                let g = entity.next_float();
                                0.8 + f * 0.2 + g * 0.2
                            }
                            "wind_charge" => {
                                let f = entity.next_float();
                                0.333_333_34 + f * (0.5 - 0.333_333_34)
                            }
                            _ => 1.2,
                        };
                        (name, volume, pitch)
                    })
                } else {
                    None
                };
                let _ = insecure_uuid(&mut entity);
                if item == "firework_rocket" {
                    entity.triangle(0.0, 0.002_297);
                    entity.triangle(0.0, 0.002_297);
                    let _ = entity.next_int(6);
                    let _ = entity.next_int(7);
                }
                let _ = movement_to_shoot(
                    &mut entity,
                    Vec3::new(0.0, -1.0, 0.0),
                    config.power,
                    config.uncertainty,
                );
                assert!(
                    shoot_ominous(&mut world, position, &stack, 7).is_some(),
                    "{item}"
                );
                assert_eq!(world.context_ref().random, level, "{item}");
                assert_eq!(world.context_ref().entity_random, entity, "{item}");
                let events = world.context().events.entities.take();
                let level_event = events.iter().find_map(|event| match event {
                    EntityEvent::LevelEvent { event, pos, data } => Some((*event, *pos, *data)),
                    _ => None,
                });
                let expected_event = if version == GameVersion::V26_3 {
                    event
                } else {
                    None
                };
                assert_eq!(
                    level_event,
                    expected_event.map(|event| (event, BlockPos::new(0, 64, 0), 0)),
                    "{item}"
                );
                let heard = events.iter().find_map(|event| match event {
                    EntityEvent::Sound {
                        sound,
                        source,
                        pos,
                        volume,
                        pitch,
                        ..
                    } => Some((*sound, *source, *pos, *volume, *pitch)),
                    _ => None,
                });
                match expected_sound {
                    Some((name, volume, pitch)) => {
                        assert_eq!(
                            heard,
                            Some((
                                crate::blocks::sign::sound_id(name).unwrap(),
                                SoundSource::Neutral,
                                position,
                                volume,
                                pitch,
                            )),
                            "{item}"
                        );
                    }
                    None => assert_eq!(heard, None, "{item}"),
                }
            }
        });
    }
}
