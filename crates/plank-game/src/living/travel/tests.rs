//! Tests of the domain travel: the mob body against the oracle trace's pure-gravity ticks,
//! and the travel's pieces against hand-computed vanilla values.

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::physics::fluid::FluidHeights;
use crate::world::BlockWorld;
use crate::world::game_event::{DeliveryMode, GameEvent, ListenerEntry};
use crate::world::memory::MemoryWorld;

fn zombie_type() -> i32 {
    i32::from(plank_data::entities::entity_type_id("minecraft:zombie").unwrap())
}

/// A stone floor whose top is y = 64 around (67, 67), and a zombie standing on it.
fn zombie_on_floor() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 64..=70 {
        for z in 64..=70 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let mut entity =
        crate::entity::mob::spawn::create(&mut world, zombie_type(), Vec3::new(67.5, 64.0, 67.5));
    // The constructor drew a random spawn yaw (design D5): face +z.
    entity.base.yaw = 0.0;
    let id = entity.base.id;
    world.context().entities.add(entity);
    (world, id)
}

/// One `aiStep` travel of a mob with no input: the small-motion cut, then [`travel_stored`].
fn tick(world: &mut MemoryWorld, id: i32) -> MobTravel {
    let entity = world.context().entities.get_mut(id).unwrap();
    entity.base.motion = zero_small_motion(entity.base.motion);
    let input = TravelInput::for_mob(entity, FluidHeights::default(), Drive::default());
    travel_stored(world, id, &input).unwrap()
}

#[test]
fn mob_travel_posts_step_game_events() {
    let (mut world, id) = zombie_on_floor();
    world.context().game_events.register(ListenerEntry::entity(
        "minecraft:overworld",
        crate::entity::EntityRef::Stored(999),
        Vec3::new(67.5, 64.5, 67.5),
        64,
        DeliveryMode::Unspecified,
    ));
    world.context().entities.get_mut(id).unwrap().base.motion = Vec3::new(2.0, -0.1, 0.0);
    let _ = tick(&mut world, id);
    let events: Vec<GameEvent> = world.game_events().iter().map(|post| post.event).collect();
    assert!(events.contains(&GameEvent::STEP), "{events:?}");
    let step = world
        .game_events()
        .iter()
        .find(|post| post.event == GameEvent::STEP)
        .unwrap();
    assert_eq!(
        step.context.source,
        Some(crate::entity::EntityRef::Stored(id))
    );
}

#[test]
fn dropped_zombie_matches_the_trace_gravity_ticks() {
    // `walk_flat_open`, zombie: after ticks 0..=2 the motion is (0, bfb41205c28f5c29, 0);
    // on the ground from the second tick on; the position never changes.
    let (mut world, id) = zombie_on_floor();
    for (tick_no, ground) in [(0, false), (1, true), (2, true), (3, true)] {
        let travel = tick(&mut world, id);
        let base = &world.context_ref().entities.get(id).unwrap().base;
        assert_eq!(base.motion.x.to_bits(), 0, "tick {tick_no}");
        assert_eq!(base.motion.z.to_bits(), 0, "tick {tick_no}");
        assert_eq!(
            base.motion.y.to_bits(),
            0xbfb4_1205_c28f_5c29,
            "tick {tick_no}: {}",
            base.motion.y
        );
        assert_eq!(base.on_ground, ground, "tick {tick_no}");
        assert_eq!(travel.state.on_ground, ground, "tick {tick_no}");
        assert_eq!(base.pos, Vec3::new(67.5, 64.0, 67.5), "tick {tick_no}");
        assert!(travel.landing.is_none(), "tick {tick_no}");
        assert_eq!(base.fall_distance, 0.0, "tick {tick_no}");
    }
}

#[test]
fn mob_travel_body_puts_the_move_state_back() {
    let (mut world, id) = zombie_on_floor();
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .stuck_speed_multiplier = Vec3::new(0.25, 0.05, 0.25);
    let _ = tick(&mut world, id);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    // The stuck multiplier was consumed by the move and the state went back to the record.
    assert_eq!(base.physics.stuck_speed_multiplier, Vec3::ZERO);
}

#[test]
fn falling_mob_lands_with_a_fall() {
    let (mut world, id) = zombie_on_floor();
    {
        let base = &mut world.context().entities.get_mut(id).unwrap().base;
        base.pos = Vec3::new(67.5, 70.0, 67.5);
        base.fall_distance = 0.0;
    }
    let mut landed = None;
    for _ in 0..40 {
        let travel = tick(&mut world, id);
        if travel.landing.is_some() {
            landed = travel.landing;
            break;
        }
    }
    let landing = landed.expect("the zombie lands");
    assert_eq!(landing.pos, BlockPos::new(67, 63, 67));
    assert!(landing.damage.distance > 5.9, "{:?}", landing.damage);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.pos.y, 64.0);
    assert!(base.on_ground);
    assert_eq!(base.fall_distance, 0.0);
}

/// `LivingEntity.travelInAir` with `discardFriction` set: no horizontal or vertical
/// air drag (gravity still applies), so a long jump keeps its aimed velocity.
#[test]
fn discard_friction_keeps_the_air_motion() {
    let (mut world, id) = zombie_on_floor();
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(67.5, 70.0, 67.5);
        entity.base.motion = Vec3::new(0.5, 0.0, 0.25);
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.living.discard_friction = true;
    }
    let _ = tick(&mut world, id);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.motion.x, 0.5, "{:?}", base.motion);
    assert_eq!(base.motion.z, 0.25, "{:?}", base.motion);
    assert!((base.motion.y + 0.08).abs() < 1e-12, "{:?}", base.motion);
}

#[test]
fn walking_drive_moves_the_mob_forward() {
    let (mut world, id) = zombie_on_floor();
    // Settle on the ground first.
    let _ = tick(&mut world, id);
    let _ = tick(&mut world, id);
    let entity = world.context().entities.get_mut(id).unwrap();
    let drive = Drive {
        zza: 1.0,
        speed: 0.23,
        ..Drive::default()
    };
    let input = TravelInput::for_mob(entity, FluidHeights::default(), drive);
    let _ = travel_stored(&mut world, id, &input).unwrap();
    let base = &world.context_ref().entities.get(id).unwrap().base;
    // Yaw 0 faces +Z: the input adds speed × 0.216 / 0.6³ to Z, then moves and takes the
    // ground friction 0.6 × 0.91.
    let speed = friction_influenced_speed(true, 0.23, 0.6, 0.02);
    assert!(base.pos.z > 67.5, "{:?}", base.pos);
    assert!(
        (base.pos.z - 67.5 - f64::from(speed)).abs() < 1e-9,
        "{:?}",
        base.pos
    );
    let friction = f64::from(0.6_f32 * 0.91_f32);
    assert!((base.motion.z - f64::from(speed) * friction).abs() < 1e-8);
    assert_eq!(base.pos.x, 67.5);
}

#[test]
fn move_relative_matches_vanilla() {
    // Below 1e-7 squared: nothing.
    let m = Vec3::new(0.1, -0.2, 0.3);
    assert_eq!(move_relative(m, 1.0, Vec3::new(1.0e-4, 0.0, 0.0), 0.0), m);
    // Yaw 0: forward is +Z; the speed is a float.
    let out = move_relative(Vec3::ZERO, 0.1, Vec3::new(0.0, 0.0, 1.0), 0.0);
    assert_eq!(out, Vec3::new(0.0, 0.0, f64::from(0.1_f32)));
    // Longer than 1: normalised first.
    let out = move_relative(Vec3::ZERO, 1.0, Vec3::new(1.0, 0.0, 1.0), 0.0);
    let half = 1.0 / 2.0_f64.sqrt();
    assert_eq!(out, Vec3::new(half, 0.0, half));
    // Yaw 90: forward turns to −X (sin 90 = 1 in the table; cos is the table's value).
    let out = move_relative(Vec3::ZERO, 0.5, Vec3::new(0.0, 0.0, 1.0), 90.0);
    assert!((out.x + 0.5).abs() < 1e-6, "{out:?}");
    assert!(out.z.abs() < 1e-6, "{out:?}");
    // Strafing at yaw 0: +X stays +X.
    let out = move_relative(Vec3::ZERO, 0.5, Vec3::new(1.0, 0.0, 0.0), 0.0);
    assert_eq!(out, Vec3::new(0.5, 0.0, 0.0));
}

#[test]
fn friction_influenced_speed_matches_vanilla() {
    // In the air: the flying speed.
    assert_eq!(friction_influenced_speed(false, 0.25, 0.6, 0.02), 0.02);
    // The default friction 0.6 is above 0.6 as a double: speed × 0.21600002 / 0.6f³.
    let f = 0.6_f32;
    assert_eq!(
        friction_influenced_speed(true, 0.25, f, 0.02),
        0.25 * (0.216_000_02 / (f * f * f))
    );
    assert!((friction_influenced_speed(true, 0.25, f, 0.02) - 0.25).abs() < 1e-6);
    // Ice (0.98): much slower acceleration.
    let ice = friction_influenced_speed(true, 0.25, 0.98, 0.02);
    assert!((f64::from(ice) - 0.25 * 0.216 / (0.98_f64.powi(3))).abs() < 1e-6);
    // A friction of 0.5 does not count: the plain speed.
    assert_eq!(friction_influenced_speed(true, 0.25, 0.5, 0.02), 0.25);
}

#[test]
fn jumps_match_vanilla() {
    let m = Vec3::new(0.1, -0.0784, 0.0);
    // A ground jump: Y becomes the power (0.42 as a float).
    assert_eq!(
        jump_from_ground(m, 0.42, 0.0, false),
        Vec3::new(0.1, f64::from(0.42_f32), 0.0)
    );
    // Rising faster than the power keeps the motion.
    let up = Vec3::new(0.0, 0.9, 0.0);
    assert_eq!(jump_from_ground(up, 0.42, 0.0, false), up);
    // No jump at 1e-5 or less.
    assert_eq!(jump_from_ground(m, 1.0e-5, 0.0, false), m);
    // A sprint adds 0.2 towards the yaw (yaw 0: +Z).
    let out = jump_from_ground(Vec3::ZERO, 0.42, 0.0, true);
    assert_eq!(out, Vec3::new(0.0, f64::from(0.42_f32), 0.2));
    // Fluids: +0.04 (a float) with float navigation, +0.3 without.
    assert_eq!(
        jump_in_liquid(Vec3::ZERO, true),
        Vec3::new(0.0, f64::from(0.04_f32), 0.0)
    );
    assert_eq!(jump_in_liquid(Vec3::ZERO, false), Vec3::new(0.0, 0.3, 0.0));
    // The jump power: strength × block factor + 0.1 per boost level.
    assert_eq!(jump_power(0.42, 1.0, None), 0.42_f32);
    assert_eq!(jump_power(0.42, 0.5, None), 0.21_f32);
    assert_eq!(jump_power(0.42, 1.0, Some(1)), 0.42_f32 + 0.2);
}

#[test]
fn ai_step_pieces_match_vanilla() {
    let cut = zero_small_motion(Vec3::new(0.002, -0.0029, 0.004));
    assert_eq!(cut, Vec3::new(0.0, 0.0, 0.004));
    // Unlike a player's, the lateral cut is per axis.
    let cut = zero_small_motion(Vec3::new(0.0025, 0.5, 0.0025));
    assert_eq!(cut, Vec3::new(0.0, 0.5, 0.0));
    let mut body = MobBody {
        xxa: 1.0,
        zza: -0.5,
        yya: 0.3,
        ..MobBody::default()
    };
    apply_input_decay(&mut body);
    assert_eq!(body.xxa, 0.98);
    assert_eq!(body.zza, -0.49);
    assert_eq!(body.yya, 0.3);
}

#[test]
fn living_move_facts() {
    let (world, id) = zombie_on_floor();
    let entity = world.context_ref().entities.get(id).unwrap();
    let facts = MoveFacts::of(entity);
    assert_eq!(facts.gravity, 0.08);
    assert_eq!(facts.max_up_step, 0.6);
    assert!((facts.air_drag - 0.98).abs() < 1e-6);
    assert!(facts.living);
    assert!(!facts.suppresses_bounce);
}

/// Gates audit: a mob pushed against a wall in a fluid climbs out in 26.3; in 26.4 only while
/// it jumps, swims or has a controlling passenger (`LivingEntity.jumpOutOfFluid`).
#[test]
fn gates_only_a_jumping_mob_climbs_out_of_water_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let climbs = |version, drive: Drive| {
        game_data::with_version(version, || {
            let (mut world, id) = zombie_on_floor();
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            world.put(BlockPos::new(68, 64, 67), stone);
            let entity = world.context().entities.get_mut(id).unwrap();
            entity.base.pos = Vec3::new(67.5, 64.6, 67.5);
            entity.base.motion = Vec3::new(0.4, 0.0, 0.0);
            let fluids = FluidHeights {
                in_water: true,
                water: 0.4,
                ..FluidHeights::default()
            };
            let input = TravelInput::for_mob(entity, fluids, drive);
            let travel = travel_stored(&mut world, id, &input).unwrap();
            travel.state.motion.y == f64::from(0.3_f32)
        })
    };
    let seen = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        [
            climbs(version, Drive::default()),
            climbs(
                version,
                Drive {
                    jumping: true,
                    ..Drive::default()
                },
            ),
            climbs(
                version,
                Drive {
                    swimming: true,
                    ..Drive::default()
                },
            ),
            climbs(
                version,
                Drive {
                    mob_ridden: true,
                    ..Drive::default()
                },
            ),
            climbs(
                version,
                Drive {
                    player_ridden: true,
                    ..Drive::default()
                },
            ),
        ]
    });
    assert_eq!(
        seen,
        [[true; 5], [false, true, true, true, true]],
        "climbs (plain, jumping, swimming, mob-ridden, player-ridden) in 26.3 and 26.4"
    );
}

/// The official `floatInLiquidWhileRidden`: a mount carrying a passenger, of a type in
/// `minecraft:can_float_while_ridden`, gains exactly 0.04 up when the `entity_floatable`
/// (water) is deeper than its fluid jump threshold.
#[test]
fn a_ridden_floatable_mount_gains_the_upward_push() {
    let travel_y = |kind: &str, rider: bool, water: f64| {
        let type_id = i32::from(plank_data::entities::entity_type_id(kind).unwrap());
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in 64..=70 {
            for z in 64..=70 {
                world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        let mut entity =
            crate::entity::mob::spawn::create(&mut world, type_id, Vec3::new(67.5, 64.0, 67.5));
        entity.base.yaw = 0.0;
        if rider {
            entity.base.passenger_ids.push(999);
        }
        let id = entity.base.id;
        world.context().entities.add(entity);
        let fluids = FluidHeights {
            in_water: true,
            water,
            ..FluidHeights::default()
        };
        let entity = world.context_ref().entities.get(id).unwrap();
        let input = TravelInput::for_mob(entity, fluids, Drive::default());
        travel_stored(&mut world, id, &input)
            .unwrap()
            .state
            .motion
            .y
    };
    // Deep enough: the rider adds exactly the 0.04 push to the same water travel.
    assert_eq!(
        travel_y("minecraft:horse", true, 0.5) - travel_y("minecraft:horse", false, 0.5),
        f64::from(0.04_f32)
    );
    // At the threshold (not deeper): no push.
    assert_eq!(
        travel_y("minecraft:horse", true, 0.4),
        travel_y("minecraft:horse", false, 0.4)
    );
    // A ridden type outside the tag gets none either.
    assert_eq!(
        travel_y("minecraft:zombie", true, 0.5),
        travel_y("minecraft:zombie", false, 0.5)
    );
}

/// The production source of `Drive::mob_ridden`: a controlling mob passenger, and none for a
/// `NoAI` mount.
#[test]
fn a_controlling_mob_rider_and_no_ai() {
    use crate::entity::mount::controlling_passenger;

    let (mut world, id) = zombie_on_floor();
    let rider = world.add_mob("minecraft:skeleton", Vec3::new(67.5, 64.0, 67.5));
    world
        .context()
        .entities
        .get_mut(rider)
        .unwrap()
        .base
        .vehicle = Some(id);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .passenger_ids
        .push(rider);
    assert_eq!(controlling_passenger(&world, id), Some(rider));
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(id).unwrap().kind
    {
        mob.mob.no_ai = true;
    }
    assert_eq!(controlling_passenger(&world, id), None, "NoAI");
}

/// The swimming flag is the drowned's only: a zombie with the same target in water is not
/// swimming, so 26.4 does not let it climb out.
#[test]
fn only_a_drowned_swims() {
    let mut world = MemoryWorld::new();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for x in 0..4 {
        for z in 0..4 {
            for y in [64, 65] {
                world.put(BlockPos::new(x, y, z), water);
            }
        }
    }
    let target = world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 1.5));
    // The fluid pass sets the target's in-water flag, as the server does.
    crate::entity::physics::fluid::update_fluid_state(
        &mut world,
        crate::entity::EntityRef::Stored(target),
    );
    let drowned = world.add_mob("minecraft:drowned", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    for id in [drowned, zombie] {
        if let crate::entity::EntityKind::Mob(mob) =
            &mut world.context().entities.get_mut(id).unwrap().kind
        {
            mob.mob.target = Some(crate::entity::EntityRef::Stored(target));
        }
    }
    assert!(crate::entity::mob::kinds::drowned::swims(&world, drowned));
    assert!(!crate::entity::mob::kinds::drowned::swims(&world, zombie));
}

/// `PowderSnowBlock.canEntityWalkOnPowderSnow`: a mob of `#powder_snow_walkable_mobs` (a
/// fox) or one in leather boots stands on powder snow; an untagged, bare-footed mob sinks
/// into it.
#[test]
fn powder_snow_holds_tagged_mobs_and_leather_boots() {
    use plank_items::components::equippable::EquipmentSlot;

    fn over_powder_snow(mob: &str) -> (MemoryWorld, i32) {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
        for x in 64..=70 {
            for z in 64..=70 {
                world.put(BlockPos::new(x, 63, z), stone);
                world.put(BlockPos::new(x, 64, z), snow);
            }
        }
        let type_id = i32::from(plank_data::entities::entity_type_id(mob).unwrap());
        let mut entity =
            crate::entity::mob::spawn::create(&mut world, type_id, Vec3::new(67.5, 65.5, 67.5));
        entity.base.motion = Vec3::ZERO;
        let id = entity.base.id;
        world.context().entities.add(entity);
        (world, id)
    }

    fn settle(world: &mut MemoryWorld, id: i32) {
        for _ in 0..40 {
            let _ = tick(world, id);
            if world.context_ref().entities.get(id).unwrap().base.on_ground {
                break;
            }
        }
    }

    // A fox walks on top of the powder snow.
    let (mut world, fox) = over_powder_snow("minecraft:fox");
    settle(&mut world, fox);
    assert_eq!(
        world.context_ref().entities.get(fox).unwrap().base.pos.y,
        65.0
    );

    // A zombie sinks in...
    let (mut world, zombie) = over_powder_snow("minecraft:zombie");
    settle(&mut world, zombie);
    assert_eq!(
        world.context_ref().entities.get(zombie).unwrap().base.pos.y,
        64.0
    );
    // ... unless it wears leather boots.
    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut world, zombie) = over_powder_snow("minecraft:zombie");
    let boots = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:leather_boots").unwrap(),
        1,
    );
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(zombie).unwrap().kind
    {
        mob.mob.equipment.set(EquipmentSlot::Feet, boots);
    }
    settle(&mut world, zombie);
    assert_eq!(
        world.context_ref().entities.get(zombie).unwrap().base.pos.y,
        65.0
    );
}
