//! The projectile core (M10b design B2, B3, B10–B14; package PC): the motion helpers against
//! X1 S1's trajectories, shoot math and rotation, owners and left owners, `canHitEntity`, the
//! entity sweeps, deflections, `mayInteract`/`mayBreak` and every kind's codec.

use plank_data::blocks::default_state;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, GameMode, Vec3};

use super::deflect::{Deflection, Deflector, TRIDENT_REVERSE_POWERS, deflect, deflect_by_attack};
use super::hit::{
    AlongHit, EntityHit, entities_along, hit_entities_along, many_entity_hits, margin, search_box,
    single_entity_hit,
};
use super::motion::{
    ARROW_GRAVITY, ARROW_WATER_INERTIA, EXPERIENCE_BOTTLE_GRAVITY, FIREBALL_INERTIA,
    POTION_GRAVITY, THROWABLE_GRAVITY, TRIDENT_WATER_INERTIA, WIND_CHARGE_INERTIA, add, arrow_step,
    firework_step, hurting_step, throwable_step,
};
use super::shoot::{
    Shooter, lerp_rotation, movement_to_shoot, rotate_towards_movement, shoot, shoot_from_rotation,
    spawn_projectile, update_rotation,
};
use super::*;
use crate::entity::index::IndexEntry;
use crate::entity::nbt::{Decoded, decode as decode_entity, encode as encode_entity, state_tag};
use crate::entity::{EntityBase, add_fresh_entity, types};
use crate::interaction::rules::SpawnProtection;
use crate::util::java_random::JavaRandom;
use crate::world::PlayerFacts;
use crate::world::memory::{MemoryPlayers, MemoryWorld};

// =============================================================================================
// Helpers
// =============================================================================================

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

fn stack(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

/// A projectile of type `name` at `pos` with `motion`, added to the world.
fn projectile(world: &mut MemoryWorld, name: &str, pos: Vec3, motion: Vec3) -> i32 {
    let type_id = types::type_id(name).unwrap();
    let info = types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let mut base = EntityBase::new(
        id,
        0x7000 + u128::from(id.unsigned_abs()),
        type_id,
        pos,
        info.width,
        info.height,
    );
    base.motion = motion;
    let entity = Entity {
        base,
        kind: EntityKind::Projectile(Box::new(Projectile::for_type(name).unwrap())),
    };
    add_fresh_entity(world, entity)
}

/// Another record of type `name` at `pos`.
fn record(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
    let id = world.context().entity_ids.next();
    let uuid = 0x9000 + u128::from(id.unsigned_abs());
    let entity = match name {
        "minecraft:tnt" => Entity {
            base: EntityBase::new(id, uuid, types::type_id(name).unwrap(), pos, 0.98, 0.98),
            kind: EntityKind::PrimedTnt(crate::entity::tnt::PrimedTnt::new(
                default_state("minecraft:tnt").unwrap(),
                None,
            )),
        },
        "minecraft:falling_block" => {
            let mut entity = crate::entity::falling_block::new_entity(
                id,
                uuid,
                default_state("minecraft:sand").unwrap(),
                BlockPos::new(0, 0, 0),
            );
            entity.base.pos = pos;
            entity
        }
        "minecraft:experience_orb" => {
            crate::entity::orb::new_entity(id, uuid, pos, 3, Vec3::ZERO, 0.0)
        }
        "minecraft:item" => {
            let spawn = crate::entity::item::SpawnSpec {
                pos: [pos.x, pos.y, pos.z],
                motion: [0.0; 3],
                pickup_delay: 10,
                thrower: None,
            };
            crate::entity::item::new_entity(id, uuid, stack("minecraft:stone"), &spawn, 0.0)
        }
        "minecraft:area_effect_cloud" => Entity {
            base: EntityBase::new(id, uuid, types::type_id(name).unwrap(), pos, 6.0, 0.5),
            kind: EntityKind::AreaEffectCloud(crate::entity::cloud::AreaEffectCloud::default()),
        },
        other => panic!("no helper for {other}"),
    };
    add_fresh_entity(world, entity)
}

fn add_player(world: &mut MemoryWorld, id: i32, feet: Vec3) -> PlayerFacts {
    let facts = PlayerFacts::standing(id, feet);
    world.add_player(facts);
    facts
}

fn players(world: &MemoryWorld) -> MemoryPlayers {
    world.memory_players().clone()
}

fn base(world: &MemoryWorld, id: i32) -> &EntityBase {
    &world.context_ref().entities.get(id).unwrap().base
}

fn base_mut(world: &mut MemoryWorld, id: i32) -> &mut EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn set_owner(world: &mut MemoryWorld, id: i32, owner: Option<u128>) {
    get_mut(world, id).unwrap().common.owner = owner;
}

fn yes(_: EntityRef) -> bool {
    true
}

/// Half a primed TNT's width (`0.98f`).
fn tnt_half() -> f64 {
    f64::from(0.98_f32) / 2.0
}

fn close(a: Vec3, b: Vec3) -> bool {
    a.distance_squared(b) < 1e-18
}

// =============================================================================================
// B2: motion
// =============================================================================================

/// One fixture row: `tick x y z vx vy vz ground`.
struct Row {
    tick: i32,
    pos: Vec3,
    motion: Vec3,
    ground: bool,
}

fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let n = |i: usize| f[i].parse::<f64>().unwrap();
            Row {
                tick: f[0].parse().unwrap(),
                pos: v(n(1), n(2), n(3)),
                motion: v(n(4), n(5), n(6)),
                ground: f[7] == "1",
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Family {
    Arrow(f32),
    Throwable(f64),
    Hurting(f64, f32),
    Firework,
}

fn step(family: Family, pos: Vec3, motion: Vec3, in_water: bool) -> (Vec3, Vec3) {
    match family {
        Family::Arrow(water_inertia) => {
            arrow_step(pos, motion, in_water, water_inertia, ARROW_GRAVITY)
        }
        Family::Throwable(gravity) => throwable_step(pos, motion, in_water, gravity),
        Family::Hurting(acceleration, inertia) => hurting_step(pos, motion, acceleration, inertia),
        Family::Firework => {
            let motion = firework_step(motion, false, false);
            (add(pos, motion), motion)
        }
    }
}

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../tests/fixtures/26.3/m10b/x1/trajectory.",
            $name,
            ".txt"
        ))
    };
}

/// The ten trajectories of X1 S1 (`(name, rows, family, summoned in water)`).
fn trajectories() -> Vec<(&'static str, &'static str, Family, bool)> {
    vec![
        (
            "arrow",
            fixture!("arrow"),
            Family::Arrow(ARROW_WATER_INERTIA),
            false,
        ),
        (
            "trident",
            fixture!("trident"),
            Family::Arrow(TRIDENT_WATER_INERTIA),
            false,
        ),
        (
            "arrow_water",
            fixture!("arrow_water"),
            Family::Arrow(ARROW_WATER_INERTIA),
            true,
        ),
        (
            "snowball",
            fixture!("snowball"),
            Family::Throwable(THROWABLE_GRAVITY),
            false,
        ),
        (
            "snowball_water",
            fixture!("snowball_water"),
            Family::Throwable(THROWABLE_GRAVITY),
            true,
        ),
        (
            "experience_bottle",
            fixture!("experience_bottle"),
            Family::Throwable(EXPERIENCE_BOTTLE_GRAVITY),
            false,
        ),
        (
            "splash_potion",
            fixture!("splash_potion"),
            Family::Throwable(POTION_GRAVITY),
            false,
        ),
        (
            "small_fireball",
            fixture!("small_fireball"),
            Family::Hurting(0.05, FIREBALL_INERTIA),
            false,
        ),
        (
            "wind_charge",
            fixture!("wind_charge"),
            Family::Hurting(0.1, WIND_CHARGE_INERTIA),
            false,
        ),
        ("firework", fixture!("firework"), Family::Firework, false),
    ]
}

/// B2 (X1 S1): every flight step of the ten fixtures is replayed bit for bit (a step into the
/// landing row is a hit step, B12/B15's). A projectile summoned in water drags as in air on
/// its first tick.
#[test]
fn motion_replays_s1_trajectories() {
    for (name, text, family, water) in trajectories() {
        let rows = rows(text);
        assert!(rows.len() > 10, "{name}");
        let mut replayed = 0;
        for pair in rows.windows(2) {
            let (before, after) = (&pair[0], &pair[1]);
            if before.ground || after.ground {
                continue;
            }
            let in_water = water && after.tick >= 2;
            let (pos, motion) = step(family, before.pos, before.motion, in_water);
            assert_eq!(pos, after.pos, "{name}: position at tick {}", after.tick);
            assert_eq!(
                motion, after.motion,
                "{name}: motion at tick {}",
                after.tick
            );
            replayed += 1;
        }
        let landings = rows.iter().filter(|row| row.ground).count();
        assert!(
            replayed + landings >= rows.len() - 1,
            "{name}: {replayed} flight steps of {} rows",
            rows.len()
        );
    }
}

/// B2 (X1 S1): the in-water flag a drag reads is the previous tick's: the first tick of a
/// projectile summoned in water drags 0.99f, the later ones 0.6f (arrow) or 0.8f (snowball).
#[test]
fn water_drag_from_second_tick() {
    for (name, family) in [
        ("arrow_water", Family::Arrow(ARROW_WATER_INERTIA)),
        ("snowball_water", Family::Throwable(THROWABLE_GRAVITY)),
    ] {
        let text = trajectories().into_iter().find(|t| t.0 == name).unwrap().1;
        let rows = rows(text);
        let (first, second, third) = (&rows[0], &rows[1], &rows[2]);
        assert_eq!(
            step(family, first.pos, first.motion, false).1,
            second.motion
        );
        assert_ne!(step(family, first.pos, first.motion, true).1, second.motion);
        assert_eq!(
            step(family, second.pos, second.motion, true).1,
            third.motion
        );
        assert_ne!(
            step(family, second.pos, second.motion, false).1,
            third.motion
        );
    }
}

/// B2: the drags are Java floats widened to double (0.99f is 0.9900000095367432), gravity a
/// double; hurting projectiles add the unit motion times the power before the inertia; free
/// fireworks accelerate, rockets shot at an angle and after a sideways collision do not
/// (laterally).
#[test]
fn float_drags_widened() {
    let (_, motion) = arrow_step(Vec3::ZERO, v(1.0, 0.0, 0.0), false, 0.6, 0.0);
    assert_eq!(motion.x, 0.990_000_009_536_743_2);
    assert_ne!(motion.x, 0.99);
    let (_, motion) = arrow_step(Vec3::ZERO, v(1.0, 0.0, 0.0), true, ARROW_WATER_INERTIA, 0.0);
    assert_eq!(motion.x, f64::from(0.6_f32));
    let (_, motion) = throwable_step(Vec3::ZERO, v(1.0, 0.0, 0.0), true, 0.0);
    assert_eq!(motion.x, 0.800_000_011_920_929);
    // Gravity first, then the drag, then the move by the new motion.
    let (pos, motion) = throwable_step(Vec3::ZERO, v(0.0, 0.5, 0.0), false, 0.03);
    assert_eq!(motion.y, 0.47 * f64::from(0.99_f32));
    assert_eq!(pos.y, motion.y);
    // Fireballs: (0.1 + 0.05) × 0.95f.
    let (pos, motion) = hurting_step(Vec3::ZERO, v(0.1, 0.0, 0.0), 0.05, FIREBALL_INERTIA);
    assert_eq!(motion.x, (0.1 + 0.05) * f64::from(0.95_f32));
    assert_eq!(pos.x, motion.x);
    // A motionless hurting projectile stays still (no direction to accelerate along).
    assert_eq!(
        hurting_step(Vec3::ZERO, Vec3::ZERO, 0.1, 1.0),
        (Vec3::ZERO, Vec3::ZERO)
    );
    let free = firework_step(v(0.1, 0.2, -0.1), false, false);
    assert_eq!(free, v(0.1 * 1.15, 0.2 + 0.04, -0.1 * 1.15));
    let blocked = firework_step(v(0.1, 0.2, -0.1), false, true);
    assert_eq!(blocked, v(0.1, 0.2 + 0.04, -0.1));
    assert_eq!(
        firework_step(v(0.1, 0.2, -0.1), true, false),
        v(0.1, 0.2, -0.1)
    );
}

// =============================================================================================
// B11: shoot math and rotation
// =============================================================================================

/// B11: three triangle draws (x, y, z) of ±0.0172275 × uncertainty around the unit direction,
/// times the power, from the entity random; `shoot` sets the motion, `needs_sync` and the
/// rotation (old rotation included).
#[test]
fn shoot_spread_bounds_and_rotation() {
    let mut random = JavaRandom::new(42);
    let mut replay = JavaRandom::new(42);
    for _ in 0..500 {
        let motion = movement_to_shoot(&mut random, v(3.0, 0.0, 4.0), 1.5, 1.0);
        let dx = replay.triangle(0.0, 0.017_227_5);
        let dy = replay.triangle(0.0, 0.017_227_5);
        let dz = replay.triangle(0.0, 0.017_227_5);
        assert_eq!(motion, v((0.6 + dx) * 1.5, dy * 1.5, (0.8 + dz) * 1.5));
        assert!(dx.abs() < 0.017_227_5 && dy.abs() < 0.017_227_5 && dz.abs() < 0.017_227_5);
    }
    // Uncertainty 0: no spread, the draws still happen.
    let mut random = JavaRandom::new(7);
    assert_eq!(
        movement_to_shoot(&mut random, v(0.0, 0.0, 2.0), 3.0, 0.0),
        v(0.0, 0.0, 3.0)
    );

    let mut base = EntityBase::new(1, 1, 0, Vec3::ZERO, 0.5, 0.5);
    shoot(&mut base, &mut random, v(1.0, 0.0, 0.0), 2.0, 0.0);
    assert!(base.needs_sync);
    assert_eq!(base.motion, v(2.0, 0.0, 0.0));
    assert!((base.yaw - 90.0).abs() < 1e-3, "{}", base.yaw);
    assert_eq!(base.pitch, 0.0);
    assert_eq!((base.old_yaw, base.old_pitch), (base.yaw, base.pitch));
    shoot(&mut base, &mut random, v(0.0, -1.0, -1.0), 1.0, 0.0);
    assert!((base.yaw.abs() - 180.0).abs() < 1e-3, "{}", base.yaw);
    assert!((base.pitch + 45.0).abs() < 1e-3, "{}", base.pitch);
    // Straight up: pitch 90, within the clamp.
    shoot(&mut base, &mut random, v(0.0, 1.0, 0.0), 1.0, 0.0);
    assert!((base.pitch - 90.0).abs() < 1e-3, "{}", base.pitch);
}

/// B11: `shootFromRotation` adds the shooter's known movement, its y only off the ground; a
/// non-finite movement is zeroed (Paper).
#[test]
fn shoot_from_rotation_adds_known_movement() {
    let mut shooter = Shooter {
        entity: EntityRef::Player(5),
        uuid: 5,
        eyes: v(0.5, 65.62, 0.5),
        yaw: 0.0,
        pitch: 0.0,
        known_movement: v(0.1, 0.2, 0.3),
        on_ground: true,
    };
    let mut random = JavaRandom::new(1);
    let mut base = EntityBase::new(1, 1, 0, Vec3::ZERO, 0.25, 0.25);
    // Yaw 0, pitch 0: south (+z).
    shoot_from_rotation(&mut base, &mut random, &shooter, 0.0, 0.0, 0.0, 1.0, 0.0);
    assert_eq!(base.motion, v(0.1, 0.0, 1.0 + 0.3));
    shooter.on_ground = false;
    shoot_from_rotation(&mut base, &mut random, &shooter, 0.0, 0.0, 0.0, 1.0, 0.0);
    assert_eq!(base.motion, v(0.1, 0.2, 1.0 + 0.3));
    shooter.known_movement = v(f64::NAN, 0.2, 0.3);
    shoot_from_rotation(&mut base, &mut random, &shooter, 0.0, 0.0, 0.0, 1.0, 0.0);
    assert_eq!(base.motion, v(0.0, 0.0, 1.0));
    shooter.known_movement = Vec3::ZERO;
    // Yaw −90: east (+x); the y offset tilts y only (−20° of a level shot: up).
    shoot_from_rotation(
        &mut base,
        &mut random,
        &shooter,
        0.0,
        -90.0,
        -20.0,
        1.0,
        0.0,
    );
    // Vanilla's sine table is good to about 1e-4.
    let sin20 = 20.0_f64.to_radians().sin();
    let length = (1.0 + sin20 * sin20).sqrt();
    assert!(
        (base.motion.x - 1.0 / length).abs() < 2e-4,
        "{:?}",
        base.motion
    );
    assert!(
        (base.motion.y - sin20 / length).abs() < 2e-4,
        "{:?}",
        base.motion
    );
    assert!(base.motion.z.abs() < 1e-6, "{:?}", base.motion);
}

/// B11: Paper's single wrap step brings the old rotation within half a turn before the 20 %
/// lerp, like vanilla's loops for finite input; `updateRotation` lerps from the old rotation;
/// `rotateTowardsMovement` uses its own angles and vanilla's loops.
#[test]
fn rotation_lerp_paper_wrap() {
    assert_eq!(lerp_rotation(0.0, 10.0), 2.0);
    // 170 → −170 crosses the seam: from −190, 20 % of the 20° left.
    assert_eq!(lerp_rotation(170.0, -170.0), -186.0);
    assert_eq!(lerp_rotation(-170.0, 170.0), 186.0);
    // Many turns apart: wrapped in one step.
    assert_eq!(lerp_rotation(7200.0, 10.0), 2.0);
    assert_eq!(lerp_rotation(0.0, 7200.0), 7200.0);
    // Half a turn exactly: Math.round(0.5) is 1, round(−0.5) is 0 (the loops agree).
    assert_eq!(lerp_rotation(0.0, 180.0), 360.0 + 0.2 * (180.0 - 360.0));
    assert_eq!(lerp_rotation(0.0, -180.0), 0.2 * -180.0);

    let mut base = EntityBase::new(1, 1, 0, Vec3::ZERO, 0.25, 0.25);
    base.motion = v(0.0, 0.0, 1.0);
    base.old_yaw = 350.0;
    base.yaw = 123.0;
    update_rotation(&mut base);
    // From the old yaw 350 (≡ −10) towards 0, not from the current 123.
    assert!((base.yaw + 8.0).abs() < 1e-3, "{}", base.yaw);
    assert_eq!(base.pitch, 0.0);

    // Hurting projectiles: yaw atan2(z, x) + 90, pitch atan2(lateral, y) − 90, 20 % from the
    // old rotation wrapped by the loops.
    base.motion = v(1.0, 0.0, 0.0);
    base.old_yaw = -720.0;
    base.old_pitch = 0.0;
    rotate_towards_movement(&mut base, 0.2);
    assert!((base.yaw - 90.0 * 0.2).abs() < 1e-3, "{}", base.yaw);
    assert!(base.pitch.abs() < 1e-3, "{}", base.pitch);
    assert!((base.old_yaw - 0.0).abs() < 1e-3);
    let before = (base.yaw, base.pitch);
    base.motion = Vec3::ZERO;
    rotate_towards_movement(&mut base, 0.2);
    assert_eq!((base.yaw, base.pitch), before);
}

/// B11: the spawn adds the entity, then the ammunition's and (for arrows, when it is another
/// item) the weapon's `projectile_spawned` effects: Flame ignites for 100 seconds.
#[test]
fn spawn_projectile_runs_flame() {
    let mut world = world();
    let type_id = types::type_id("minecraft:arrow").unwrap();
    let make = |world: &mut MemoryWorld| {
        let id = world.context().entity_ids.next();
        Entity {
            base: EntityBase::new(id, 1, type_id, v(0.5, 70.0, 0.5), 0.5, 0.5),
            kind: EntityKind::Projectile(Box::new(
                Projectile::for_type("minecraft:arrow").unwrap(),
            )),
        }
    };
    let bow = crate::loot::tests::tool("minecraft:bow", &[("minecraft:flame", 1)]);
    let arrow_stack = stack("minecraft:arrow");
    let entity = make(&mut world);
    let id = spawn_projectile(&mut world, entity, Some(&bow), Some(&arrow_stack));
    assert_eq!(base(&world, id).remaining_fire_ticks, 2000);
    let entity = make(&mut world);
    let plain = spawn_projectile(
        &mut world,
        entity,
        Some(&stack("minecraft:bow")),
        Some(&arrow_stack),
    );
    assert_eq!(base(&world, plain).remaining_fire_ticks, 0);
    assert!(world.context_ref().entities.get(plain).is_some());
}

// =============================================================================================
// B10: owners and the shared rules
// =============================================================================================

/// B10: the owner is a UUID resolved every time: a player by the port's UUID, then a record of
/// the store; a missing owner reads as none.
#[test]
fn owner_resolved_by_uuid() {
    let mut world = world();
    add_player(&mut world, 500, v(0.5, 64.0, 0.5));
    let tnt = record(&mut world, "minecraft:tnt", v(5.5, 64.0, 0.5));
    let tnt_uuid = base(&world, tnt).uuid;
    let arrow = projectile(&mut world, "minecraft:arrow", v(0.5, 70.0, 0.5), Vec3::ZERO);
    let players = players(&world);
    assert_eq!(owner(&world, &players, arrow), None);
    set_owner(&mut world, arrow, Some(500));
    assert_eq!(owner(&world, &players, arrow), Some(EntityRef::Player(500)));
    set_owner(&mut world, arrow, Some(tnt_uuid));
    assert_eq!(owner(&world, &players, arrow), Some(EntityRef::Stored(tnt)));
    set_owner(&mut world, arrow, Some(0xdead));
    assert_eq!(owner(&world, &players, arrow), None);
    // A player who left reads as no owner.
    set_owner(&mut world, arrow, Some(500));
    assert_eq!(
        owner(&world, &MemoryPlayers::new(), arrow),
        None,
        "not in the port"
    );
    assert_eq!(
        resolve_uuid(&world, &players, 500),
        Some(EntityRef::Player(500))
    );
}

/// B10 (X1 B3): without an owner the left-owner latch sets on the first check; with an owner
/// inside the stretched and inflated box it waits, then latches once the owner is clear; the
/// check runs once per tick.
#[test]
fn left_owner_latch_first_tick() {
    let mut world = world();
    add_player(&mut world, 500, v(0.5, 64.0, 0.5));
    let players = players(&world);
    let free = projectile(
        &mut world,
        "minecraft:snowball",
        v(0.5, 70.0, 0.5),
        Vec3::ZERO,
    );
    begin_tick(&mut world, &players, free);
    let common = &get(&world, free).unwrap().common;
    assert!(common.left_owner && common.has_been_shot);

    // Thrown from the eyes: the owner's box is in reach.
    let thrown = projectile(
        &mut world,
        "minecraft:snowball",
        v(0.5, 65.52, 0.5),
        v(1.5, 0.0, 0.0),
    );
    set_owner(&mut world, thrown, Some(500));
    begin_tick(&mut world, &players, thrown);
    assert!(!get(&world, thrown).unwrap().common.left_owner);
    assert!(get(&world, thrown).unwrap().common.left_owner_checked);
    // Moved away within the same tick: no second check.
    base_mut(&mut world, thrown).pos = v(10.5, 65.52, 0.5);
    check_left_owner(&mut world, &players, thrown);
    assert!(!get(&world, thrown).unwrap().common.left_owner);
    end_tick(&mut world, thrown);
    begin_tick(&mut world, &players, thrown);
    assert!(get(&world, thrown).unwrap().common.left_owner);
    // Latched for good: back at the owner, it stays left.
    end_tick(&mut world, thrown);
    base_mut(&mut world, thrown).pos = v(0.5, 65.52, 0.5);
    begin_tick(&mut world, &players, thrown);
    assert!(get(&world, thrown).unwrap().common.left_owner);
    // The box reaches 1 block (plus the motion) around the projectile: a still projectile
    // whose inflated box just overlaps the owner's (x 0.8) has not left; just clear, it has.
    let near = projectile(
        &mut world,
        "minecraft:snowball",
        v(1.69, 65.0, 0.5),
        Vec3::ZERO,
    );
    set_owner(&mut world, near, Some(500));
    begin_tick(&mut world, &players, near);
    assert!(!get(&world, near).unwrap().common.left_owner);
    let clear = projectile(
        &mut world,
        "minecraft:snowball",
        v(2.05, 65.0, 0.5),
        Vec3::ZERO,
    );
    set_owner(&mut world, clear, Some(500));
    begin_tick(&mut world, &players, clear);
    assert!(get(&world, clear).unwrap().common.left_owner);
}

/// `getSelfAndPassengers` has no depth bound: a rider 70 levels up the stack still counts.
#[test]
fn the_owner_stack_walk_has_no_depth_limit() {
    let mut world = world();
    let players = MemoryPlayers::new();
    let root = record(&mut world, "minecraft:tnt", v(0.5, 64.0, 0.5));
    let mut last = root;
    for level in 0..70 {
        let rider = record(
            &mut world,
            "minecraft:tnt",
            v(100.5 + f64::from(level), 64.0, 0.5),
        );
        base_mut(&mut world, last).passenger_ids.push(rider);
        last = rider;
    }
    // Only the deepest rider's box is in the area.
    let area: Aabb = [169.4, 64.0, 0.0, 170.6, 65.0, 1.0];
    assert!(
        stack_touches(&world, &players, root, &area),
        "the rider 70 levels up is reached"
    );
}

/// A cow at `feet` with the riders 500 and 501 on it, `up` blocks above its feet.
fn ridden_cow(world: &mut MemoryWorld, feet: Vec3, up: f64) -> i32 {
    let cow =
        crate::entity::mob::spawn::create(world, types::type_id("minecraft:cow").unwrap(), feet);
    let cow = add_fresh_entity(world, cow);
    for rider in [500, 501] {
        add_player(world, rider, v(feet.x, feet.y + up, feet.z));
        world.memory_players_mut().set_vehicle(rider, Some(cow));
        base_mut(world, cow).passenger_ids.push(rider);
    }
    cow
}

/// Until a projectile has left its owner it hits nothing that has the owner's root vehicle
/// (`isPassengerOfSameVehicle`); it leaves the owner when it is clear of the whole stack
/// (`isOutsideOwnerCollisionRange`), and may hit the mount from then on.
#[test]
fn a_rider_does_not_hit_the_own_mount() {
    let mut world = world();
    // The riders are out of the arrow's reach, the mount is not.
    let cow = ridden_cow(&mut world, v(0.5, 64.0, 0.5), 6.0);
    let arrow = projectile(&mut world, "minecraft:arrow", v(0.5, 65.5, 0.5), Vec3::ZERO);
    set_owner(&mut world, arrow, Some(500));
    let players = players(&world);
    let hits = |world: &MemoryWorld| {
        [EntityRef::Stored(cow), EntityRef::Player(501)]
            .map(|target| can_hit_entity(world, &players, arrow, target))
    };
    let left = |world: &MemoryWorld| get(world, arrow).unwrap().common.left_owner;

    let before = hits(&world);
    begin_tick(&mut world, &players, arrow);
    assert_eq!(
        (before, left(&world)),
        ([false, false], false),
        "(hits the mount and the other rider, has left)"
    );
    end_tick(&mut world, arrow);
    base_mut(&mut world, arrow).pos = v(10.5, 65.5, 0.5);
    begin_tick(&mut world, &players, arrow);
    assert_eq!((left(&world), hits(&world)), (true, [true, true]));

    // An owner that does not ride protects only itself.
    let other = projectile(&mut world, "minecraft:arrow", v(0.5, 65.5, 0.5), Vec3::ZERO);
    add_player(&mut world, 502, v(0.5, 64.0, 0.5));
    set_owner(&mut world, other, Some(502));
    let players = world.memory_players().clone();
    assert!(can_hit_entity(
        &world,
        &players,
        other,
        EntityRef::Stored(cow)
    ));
    assert!(!can_hit_entity(
        &world,
        &players,
        other,
        EntityRef::Player(502)
    ));
}

/// The same for a stored owner, two vehicles up the stack.
#[test]
fn a_mob_rider_does_not_hit_the_own_stack() {
    let mut world = world();
    let [bottom, middle, top] = ["cow", "pig", "skeleton"].map(|name| {
        let type_id = types::type_id(&format!("minecraft:{name}")).unwrap();
        let mob = crate::entity::mob::spawn::create(&mut world, type_id, v(0.5, 64.0, 0.5));
        add_fresh_entity(&mut world, mob)
    });
    for (rider, vehicle) in [(middle, bottom), (top, middle)] {
        base_mut(&mut world, rider).vehicle = Some(vehicle);
        base_mut(&mut world, vehicle).passenger_ids.push(rider);
    }
    base_mut(&mut world, middle).pos = v(0.5, 80.0, 0.5);
    base_mut(&mut world, top).pos = v(0.5, 90.0, 0.5);
    let arrow = projectile(&mut world, "minecraft:arrow", v(0.5, 65.5, 0.5), Vec3::ZERO);
    let uuid = base(&world, top).uuid;
    set_owner(&mut world, arrow, Some(uuid));
    let players = players(&world);
    for target in [bottom, middle, top] {
        let hits = can_hit_entity(&world, &players, arrow, EntityRef::Stored(target));
        assert!(!hits, "entity {target}");
    }
    // Only the bottom of the stack is near.
    begin_tick(&mut world, &players, arrow);
    assert!(!get(&world, arrow).unwrap().common.left_owner);
}

/// `canHitEntity`'s owner check: 26.3 compares root vehicles, so a dragon's arrow may hit
/// one of its parts (a part is its own root); 26.4 compares entity graphs
/// (`isPartOfSameEntityGraph`), and a part's graph root is its parent's, so it may not.
#[test]
fn a_dragon_does_not_hit_its_own_parts_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut world = world();
        let dragon = world.add_mob("minecraft:ender_dragon", v(0.5, 64.0, 0.5));
        assert!(crate::entity::mob::kinds::ender_dragon::parts::ensure(
            &mut world, dragon
        ));
        let list = match &world.context_ref().entities.get(dragon).unwrap().kind {
            EntityKind::Mob(mob) => mob.mob.parts.clone().unwrap(),
            _ => panic!("not a mob"),
        };
        let part = list.ids().next().unwrap();
        world.context().entities.sync_parts(dragon, &list);
        let arrow = projectile(&mut world, "minecraft:arrow", v(0.5, 65.5, 0.5), Vec3::ZERO);
        let uuid = base(&world, dragon).uuid;
        set_owner(&mut world, arrow, Some(uuid));
        let players = players(&world);
        (
            can_hit_entity(&world, &players, arrow, EntityRef::Stored(part)),
            can_hit_entity(&world, &players, arrow, EntityRef::Stored(dragon)),
        )
    };
    assert_eq!(run(), (true, false), "26.3: a part is its own root vehicle");
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(
            run(),
            (false, false),
            "26.4: a part shares the dragon's graph"
        );
    });
}

/// Gates audit: 26.3 looks only at the pickable entities of the owner's stack to see whether a
/// projectile has left it; 26.4 looks at all of them, a spectator too.
#[test]
fn gates_a_spectating_owner_is_not_left_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let left = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            let mut world = world();
            let mut owner = PlayerFacts::standing(500, v(0.5, 64.0, 0.5));
            owner.spectator = true;
            owner.game_mode = GameMode::Spectator;
            world.add_player(owner);
            let players = players(&world);
            let ball = projectile(
                &mut world,
                "minecraft:snowball",
                v(0.5, 65.5, 0.5),
                Vec3::ZERO,
            );
            set_owner(&mut world, ball, Some(500));
            begin_tick(&mut world, &players, ball);
            get(&world, ball).unwrap().common.left_owner
        })
    });
    assert_eq!(left, [true, false], "has left the owner (26.3, 26.4)");
}

/// B10: pickable targets are players not spectating, primed TNT, falling blocks and
/// redirectable projectiles (large fireballs, wind charges); never items, orbs, arrows,
/// other projectiles, clouds, the projectile itself, an unleft owner or a pierced entity.
#[test]
fn can_hit_entity_kinds() {
    let mut world = world();
    add_player(&mut world, 500, v(0.5, 64.0, 0.5));
    let mut spectator = PlayerFacts::standing(501, v(3.5, 64.0, 0.5));
    spectator.spectator = true;
    spectator.game_mode = GameMode::Spectator;
    world.add_player(spectator);
    let mut dead = PlayerFacts::standing(502, v(6.5, 64.0, 0.5));
    dead.alive = false;
    world.add_player(dead);
    let tnt = record(&mut world, "minecraft:tnt", v(0.5, 64.0, 3.5));
    let falling = record(&mut world, "minecraft:falling_block", v(0.5, 64.0, 6.5));
    let orb = record(&mut world, "minecraft:experience_orb", v(0.5, 64.0, 9.5));
    let item = record(&mut world, "minecraft:item", v(0.5, 64.0, 12.5));
    let cloud = record(
        &mut world,
        "minecraft:area_effect_cloud",
        v(0.5, 64.0, 15.5),
    );
    let other =
        |world: &mut MemoryWorld, name| projectile(world, name, v(9.5, 64.0, 9.5), Vec3::ZERO);
    let wind = other(&mut world, "minecraft:wind_charge");
    let large = other(&mut world, "minecraft:fireball");
    let small = other(&mut world, "minecraft:small_fireball");
    let arrow = other(&mut world, "minecraft:arrow");
    let snowball = other(&mut world, "minecraft:snowball");
    let me = projectile(&mut world, "minecraft:arrow", v(0.5, 80.0, 0.5), Vec3::ZERO);
    let players = players(&world);
    let can = |world: &MemoryWorld, target| can_hit_entity(world, &players, me, target);

    assert!(can(&world, EntityRef::Player(500)));
    assert!(!can(&world, EntityRef::Player(501)), "spectator");
    assert!(!can(&world, EntityRef::Player(502)), "dead");
    assert!(!can(&world, EntityRef::Player(503)), "missing");
    for (id, expected, what) in [
        (tnt, true, "tnt"),
        (falling, true, "falling block"),
        (wind, true, "wind charge"),
        (large, true, "large fireball"),
        (small, false, "small fireball"),
        (arrow, false, "arrow"),
        (snowball, false, "snowball"),
        (orb, false, "orb"),
        (item, false, "item"),
        (cloud, false, "cloud"),
        (me, false, "itself"),
    ] {
        assert_eq!(can(&world, EntityRef::Stored(id)), expected, "{what}");
    }

    // The owner, until left; pierced entities.
    set_owner(&mut world, me, Some(500));
    assert!(!can(&world, EntityRef::Player(500)));
    get_mut(&mut world, me).unwrap().common.left_owner = true;
    assert!(can(&world, EntityRef::Player(500)));
    get_mut(&mut world, me)
        .unwrap()
        .kind
        .arrow_mut()
        .unwrap()
        .pierced
        .push(tnt);
    assert!(!can(&world, EntityRef::Stored(tnt)));
    // A removed falling block is not pickable.
    crate::entity::remove_entity(&mut world, falling, crate::entity::RemovalReason::Discarded);
    assert!(!can(&world, EntityRef::Stored(falling)));
}

/// B10: `mayInteract`: no owner always; a player owner where their spawn protection and the
/// world border allow; another owner by `mob_griefing`.
#[test]
fn may_interact_spawn_protection_border() {
    let mut world = world();
    let pos = BlockPos::new(3, 64, 3);
    assert!(may_interact(&world, None, None, pos));
    let player = Some(EntityRef::Player(500));
    assert!(may_interact(&world, player, None, pos));
    let protection = SpawnProtection {
        spawn: BlockPos::new(0, 64, 0),
        radius: 16,
        any_ops: true,
        is_op: false,
        in_spawn_dimension: true,
    };
    assert!(!may_interact(&world, player, Some(&protection), pos));
    assert!(may_interact(
        &world,
        player,
        Some(&protection),
        BlockPos::new(17, 64, 0)
    ));
    let op = SpawnProtection {
        is_op: true,
        ..protection
    };
    assert!(may_interact(&world, player, Some(&op), pos));
    assert!(!may_interact(
        &world,
        player,
        None,
        BlockPos::new(29_999_984, 64, 0)
    ));
    let mob = Some(EntityRef::Stored(7));
    assert!(may_interact(&world, mob, None, pos));
    world.context().rules.mob_griefing = false;
    assert!(!may_interact(&world, mob, None, pos));
    assert!(may_interact(&world, None, None, pos));
}

/// B10: `mayBreak`: the type is in `#impact_projectiles`, `projectiles_can_break_blocks` is
/// on, and the adventure check passes (its `can_break` predicate for adventure owners, and
/// without an owner on an adventure server).
#[test]
fn may_break_tag_rule_can_break() {
    let mut world = world();
    let stone = BlockPos::new(0, 64, 0);
    let dirt = BlockPos::new(1, 64, 0);
    world.put(stone, default_state("minecraft:stone").unwrap());
    world.put(dirt, default_state("minecraft:dirt").unwrap());
    add_player(&mut world, 500, v(5.5, 64.0, 0.5));
    let mut adventurer = PlayerFacts::standing(501, v(8.5, 64.0, 0.5));
    adventurer.game_mode = GameMode::Adventure;
    world.add_player(adventurer);
    let arrow = projectile(&mut world, "minecraft:arrow", v(0.5, 70.0, 0.5), Vec3::ZERO);
    let potion = projectile(
        &mut world,
        "minecraft:splash_potion",
        v(0.5, 70.0, 0.5),
        Vec3::ZERO,
    );
    let players = players(&world);
    let survival = GameMode::Survival;
    assert!(may_break(&world, &players, arrow, survival, stone));
    assert!(
        !may_break(&world, &players, potion, survival, stone),
        "not an impact projectile"
    );
    // No owner on an adventure server: only with a matching predicate.
    assert!(!may_break(
        &world,
        &players,
        arrow,
        GameMode::Adventure,
        stone
    ));
    get_mut(&mut world, arrow).unwrap().common.can_break =
        Some(Tag::Compound(Compound::new().with(
            "blocks",
            Tag::List(vec![Tag::String("minecraft:stone".to_owned())]),
        )));
    assert!(may_break(
        &world,
        &players,
        arrow,
        GameMode::Adventure,
        stone
    ));
    assert!(!may_break(
        &world,
        &players,
        arrow,
        GameMode::Adventure,
        dirt
    ));
    // A survival owner breaks anything; an adventure owner needs the predicate.
    set_owner(&mut world, arrow, Some(500));
    assert!(may_break(
        &world,
        &players,
        arrow,
        GameMode::Adventure,
        dirt
    ));
    set_owner(&mut world, arrow, Some(501));
    assert!(may_break(&world, &players, arrow, survival, stone));
    assert!(!may_break(&world, &players, arrow, survival, dirt));
    // The game rule.
    set_owner(&mut world, arrow, None);
    world.context().rules.projectiles_can_break_blocks = false;
    assert!(!may_break(&world, &players, arrow, survival, stone));
}

/// MV-B2: 26.4's `ownerCanBreakBlock` checks the stored predicate first, then the owner's
/// rule: a mob obeys `mob_griefing`, where 26.3 always required the predicate of a mob.
#[test]
fn mv_b2_may_break_owner_rule_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let mut world = world();
    let stone = BlockPos::new(0, 64, 0);
    world.put(stone, default_state("minecraft:stone").unwrap());
    let arrow = projectile(&mut world, "minecraft:arrow", v(0.5, 70.0, 0.5), Vec3::ZERO);
    let mob = world.add_mob("minecraft:cow", v(0.5, 64.0, 0.5));
    let mob_uuid = world.context_ref().entities.get(mob).unwrap().base.uuid;
    set_owner(&mut world, arrow, Some(mob_uuid));
    let players = players(&world);
    let survival = GameMode::Survival;
    // 26.3: a mob owner always needs the predicate.
    assert!(!may_break(&world, &players, arrow, survival, stone));
    game_data::with_version(GameVersion::V26_4, || {
        assert!(
            may_break(&world, &players, arrow, survival, stone),
            "griefing on"
        );
        world.context().rules.mob_griefing = false;
        assert!(
            !may_break(&world, &players, arrow, survival, stone),
            "griefing off"
        );
        // The predicate wins over the rule.
        get_mut(&mut world, arrow).unwrap().common.can_break =
            Some(Tag::Compound(Compound::new().with(
                "blocks",
                Tag::List(vec![Tag::String("minecraft:stone".to_owned())]),
            )));
        assert!(may_break(&world, &players, arrow, survival, stone));
    });
}

// =============================================================================================
// B3, B12: hits
// =============================================================================================

/// B3: the margin grows by 0.05 a tick from the third tick and stops at 0.3 (floats).
#[test]
fn margin_by_tick_count() {
    assert_eq!(margin(0), 0.0);
    assert_eq!(margin(2), 0.0);
    assert_eq!(margin(3), f64::from(0.05_f32));
    assert_eq!(margin(5), f64::from(3.0_f32 / 20.0));
    assert_eq!(margin(8), f64::from(0.3_f32));
    assert_eq!(margin(500), f64::from(0.3_f32));
    let area = search_box(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0], v(2.0, -1.0, 0.0));
    assert_eq!(area, [-1.0, -2.0, -1.0, 4.0, 2.0, 2.0]);
}

/// B3: the single sweep takes the strictly nearest entry point; a tie keeps the earlier
/// candidate in query order; a segment starting inside a box misses it; the predicate filters.
#[test]
fn single_hit_strictly_nearest() {
    let mut world = world();
    let far = record(&mut world, "minecraft:tnt", v(6.5, 64.0, 0.5));
    let near = record(&mut world, "minecraft:tnt", v(3.5, 64.0, 0.5));
    let (from, to) = (v(0.5, 64.5, 0.5), v(9.5, 64.5, 0.5));
    let search = search_box(
        &[0.375, 64.375, 0.375, 0.625, 64.625, 0.625],
        v(9.0, 0.0, 0.0),
    );
    let hit = single_entity_hit(&world, from, to, &search, 0.0, &yes).unwrap();
    assert_eq!(hit.entity, EntityRef::Stored(near));
    assert!(
        close(hit.location, v(3.5 - tnt_half(), 64.5, 0.5)),
        "{hit:?}"
    );
    // With a margin the box grows.
    let hit = single_entity_hit(&world, from, to, &search, 0.3, &yes).unwrap();
    assert!(
        close(hit.location, v(3.5 - tnt_half() - 0.3, 64.5, 0.5)),
        "{hit:?}"
    );
    // The predicate drops the nearer one.
    let not_near = |e: EntityRef| e != EntityRef::Stored(near);
    let hit = single_entity_hit(&world, from, to, &search, 0.0, &not_near).unwrap();
    assert_eq!(hit.entity, EntityRef::Stored(far));
    // Starting inside the nearer box: it is not entered.
    let inside = v(3.5, 64.5, 0.5);
    let hit = single_entity_hit(&world, inside, to, &search, 0.0, &yes).unwrap();
    assert_eq!(hit.entity, EntityRef::Stored(far));

    // A tie: two boxes entered at the same x; the first in query order wins.
    let mut world = self::world();
    let a = record(&mut world, "minecraft:tnt", v(3.5, 64.0, 0.3));
    let b = record(&mut world, "minecraft:tnt", v(3.5, 64.0, 0.7));
    let order: Vec<i32> = world
        .context_ref()
        .entities
        .query(&search, |_| true)
        .into_iter()
        .map(IndexEntry::id)
        .collect();
    let hit = single_entity_hit(&world, from, to, &search, 0.0, &yes).unwrap();
    assert_eq!(hit.entity, EntityRef::Stored(order[0]));
    assert!(order == [a, b] || order == [b, a]);
    // Players are candidates too.
    let mut world = self::world();
    add_player(&mut world, 500, v(4.5, 64.0, 0.5));
    let hit = single_entity_hit(&world, from, to, &search, 0.0, &yes).unwrap();
    assert_eq!(hit.entity, EntityRef::Player(500));
    assert!(close(hit.location, v(4.2, 64.5, 0.5)), "{hit:?}");
}

/// B3: the arrows' sweep returns every entity on the segment sorted by the distance to the
/// entities' positions, ties in query order.
#[test]
fn many_hits_sorted_by_position_stable() {
    let mut world = world();
    let far = record(&mut world, "minecraft:tnt", v(6.5, 64.0, 0.5));
    let near = record(&mut world, "minecraft:tnt", v(3.5, 64.0, 0.5));
    let tie_a = record(&mut world, "minecraft:tnt", v(9.5, 64.0, 0.25));
    let tie_b = record(&mut world, "minecraft:tnt", v(9.5, 64.0, 0.75));
    let (from, to) = (v(0.5, 64.5, 0.5), v(12.5, 64.5, 0.5));
    let search = search_box(&[0.25, 64.25, 0.25, 0.75, 64.75, 0.75], v(12.0, 0.0, 0.0));
    let hits = many_entity_hits(&world, from, to, &search, 0.0, &yes);
    let ids: Vec<i32> = hits.iter().map(|h| h.entity.id()).collect();
    let query: Vec<i32> = world
        .context_ref()
        .entities
        .query(&search, |_| true)
        .into_iter()
        .map(IndexEntry::id)
        .filter(|id| *id == tie_a || *id == tie_b)
        .collect();
    assert_eq!(ids[..2], [near, far]);
    assert_eq!(ids[2..], query[..]);
    assert!(close(hits[0].location, v(3.5 - tnt_half(), 64.5, 0.5)));
    // Pierced entities filtered by the predicate are gone.
    let skip = |e: EntityRef| e != EntityRef::Stored(near);
    let hits = many_entity_hits(&world, from, to, &search, 0.0, &skip);
    assert_eq!(hits[0].entity, EntityRef::Stored(far));
}

/// B3: an entity only the inflated box reaches counts when a second collider clip from the
/// outside point towards its centre still enters its real box; the hit is located at the
/// outside point. A block between stops it; without a margin it is never reached.
#[test]
fn outside_point_second_clip() {
    let mut world = world();
    let side = record(&mut world, "minecraft:tnt", v(3.5, 64.0, 1.2));
    let (from, to) = (v(0.5, 64.5, 0.5), v(6.5, 64.5, 0.5));
    let search = search_box(&[0.25, 64.25, 0.25, 0.75, 64.75, 0.75], v(6.0, 0.0, 0.0));
    assert!(many_entity_hits(&world, from, to, &search, 0.0, &yes).is_empty());
    let hits = many_entity_hits(&world, from, to, &search, 0.3, &yes);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entity, EntityRef::Stored(side));
    assert!(
        close(hits[0].location, v(3.5 - tnt_half() - 0.3, 64.5, 0.5)),
        "{hits:?}"
    );
    // A stone where the second clip crosses into the entity's block.
    world.put(
        BlockPos::new(3, 64, 0),
        default_state("minecraft:stone").unwrap(),
    );
    assert!(many_entity_hits(&world, from, to, &search, 0.3, &yes).is_empty());
}

/// B12 (B45): the spear's sweep: every entity whose box inflated by the margin the ray
/// crosses, located on the real box, in query order; an entity around the start is hit at the
/// start; the eye clip stops the ray at a block.
#[test]
fn entities_along_margin() {
    let mut world = world();
    let grazed = record(&mut world, "minecraft:tnt", v(4.5, 64.0, 1.05));
    let missed = record(&mut world, "minecraft:tnt", v(6.5, 64.0, 1.2));
    let around = record(&mut world, "minecraft:tnt", v(2.5, 64.0, 0.5));
    let (from, to) = (v(2.5, 64.5, 0.5), v(8.5, 64.5, 0.5));
    let hits = entities_along(&world, from, to, 0.125, &yes);
    let found: Vec<EntityRef> = hits.iter().map(|h| h.entity).collect();
    assert!(found.contains(&EntityRef::Stored(grazed)));
    assert!(!found.contains(&EntityRef::Stored(missed)));
    let start = hits
        .iter()
        .find(|h| h.entity == EntityRef::Stored(around))
        .unwrap();
    assert_eq!(start.location, from);
    let graze = hits
        .iter()
        .find(|h| h.entity == EntityRef::Stored(grazed))
        .unwrap();
    // Projected onto the real box: where the second segment enters it (its west face).
    assert!(
        (graze.location.x - (4.5 - tnt_half())).abs() < 1e-9,
        "{graze:?}"
    );
    assert!(graze.location.z > 1.05 - tnt_half(), "{graze:?}");
    // Query order, not distance order.
    let query: Vec<EntityRef> = world
        .context_ref()
        .entities
        .query(
            &search_box(
                &[2.4375, 64.4375, 0.4375, 2.5625, 64.5625, 0.5625],
                v(6.0, 0.0, 0.0),
            ),
            |_| true,
        )
        .into_iter()
        .map(|e| EntityRef::Stored(e.id()))
        .filter(|e| found.contains(e))
        .collect();
    assert_eq!(found, query);

    // From the eyes: a block nearer than the start ends the ray; one beyond it shortens it.
    let eye = v(0.5, 64.5, 0.5);
    world.put(
        BlockPos::new(1, 64, 0),
        default_state("minecraft:stone").unwrap(),
    );
    assert!(matches!(
        hit_entities_along(&world, eye, from, to, 0.125, &yes),
        AlongHit::Block(Some(_))
    ));
    world.put(BlockPos::new(1, 64, 0), 0);
    world.put(
        BlockPos::new(4, 64, 0),
        default_state("minecraft:stone").unwrap(),
    );
    let AlongHit::Entities(hits) = hit_entities_along(&world, eye, from, to, 0.125, &yes) else {
        panic!("the entity at the start is hit");
    };
    let ids: Vec<EntityRef> = hits.iter().map(|h: &EntityHit| h.entity).collect();
    assert_eq!(ids, [EntityRef::Stored(around)]);
}

// =============================================================================================
// B13: deflections
// =============================================================================================

/// B13: REVERSE multiplies the motion by −0.5 × the power per axis and turns the yaw (old
/// yaw too) by 170 + nextFloat × 20 from the entity random; the trident's powers are
/// (0.02, 0.2, 0.02); the owner stays.
#[test]
fn reverse_and_per_axis_powers() {
    let mut world = world();
    let arrow = projectile(
        &mut world,
        "minecraft:arrow",
        v(0.5, 70.0, 0.5),
        v(1.0, 0.5, -0.5),
    );
    set_owner(&mut world, arrow, Some(500));
    base_mut(&mut world, arrow).yaw = 10.0;
    base_mut(&mut world, arrow).old_yaw = 12.0;
    let mut replay = world.context_ref().entity_random.clone();
    let offset = 170.0 + replay.next_float() * 20.0;
    let deflector = Deflector {
        entity: EntityRef::Player(501),
        uuid: 501,
        look: v(0.0, 0.0, 1.0),
        motion: Vec3::ZERO,
    };
    assert!(deflect(
        &mut world,
        arrow,
        Deflection::reverse(0.2),
        Some(&deflector),
        false
    ));
    let b = base(&world, arrow);
    assert_eq!(b.motion, v(1.0 * -0.1, 0.5 * -0.1, -0.5 * -0.1));
    assert_eq!((b.yaw, b.old_yaw), (10.0 + offset, 12.0 + offset));
    assert!(b.needs_sync);
    assert_eq!(get(&world, arrow).unwrap().common.owner, Some(500));

    let trident = projectile(
        &mut world,
        "minecraft:trident",
        v(0.5, 70.0, 0.5),
        v(2.0, 1.0, 2.0),
    );
    let powers = Deflection::Reverse {
        powers: TRIDENT_REVERSE_POWERS,
    };
    assert!(deflect(&mut world, trident, powers, None, false));
    assert_eq!(
        base(&world, trident).motion,
        v(2.0 * -0.01, 1.0 * -0.1, 2.0 * -0.01)
    );
}

/// B13, B48: `AIM_DEFLECT` sets the motion to the deflector's look, `MOMENTUM_DEFLECT` to its
/// normalised motion; by an attack the deflector becomes the owner and a hurting projectile's
/// acceleration goes back to 0.1, otherwise it halves; no deflector moves nothing.
#[test]
fn aim_and_momentum_deflection() {
    let mut world = world();
    let fireball = projectile(
        &mut world,
        "minecraft:fireball",
        v(0.5, 70.0, 0.5),
        v(0.3, 0.0, 0.0),
    );
    if let ProjectileKind::LargeFireball(f) = &mut get_mut(&mut world, fireball).unwrap().kind {
        f.acceleration_power = 0.04;
    }
    let attacker = Deflector {
        entity: EntityRef::Player(500),
        uuid: 500,
        look: v(0.0, -0.6, 0.8),
        motion: v(0.0, 0.0, 3.0),
    };
    let acceleration = |world: &MemoryWorld| match &get(world, fireball).unwrap().kind {
        ProjectileKind::LargeFireball(f) => f.acceleration_power,
        _ => unreachable!(),
    };
    assert!(deflect_by_attack(&mut world, fireball, &attacker));
    assert_eq!(base(&world, fireball).motion, v(0.0, -0.6, 0.8));
    assert_eq!(get(&world, fireball).unwrap().common.owner, Some(500));
    assert_eq!(acceleration(&world), 0.1);

    // Not by an attack: the owner stays, the acceleration halves.
    let other = Deflector {
        uuid: 600,
        ..attacker
    };
    assert!(deflect(
        &mut world,
        fireball,
        Deflection::Momentum,
        Some(&other),
        false
    ));
    assert_eq!(base(&world, fireball).motion, v(0.0, 0.0, 1.0));
    assert_eq!(get(&world, fireball).unwrap().common.owner, Some(500));
    assert_eq!(acceleration(&world), 0.05);
    // No deflector: the motion stays; by an attack the owner is cleared.
    assert!(deflect(&mut world, fireball, Deflection::Aim, None, true));
    assert_eq!(base(&world, fireball).motion, v(0.0, 0.0, 1.0));
    assert_eq!(get(&world, fireball).unwrap().common.owner, None);
    // Not a projectile.
    let tnt = record(&mut world, "minecraft:tnt", v(5.5, 64.0, 0.5));
    assert!(!deflect_by_attack(&mut world, tnt, &attacker));
}

/// B13: a wind charge refuses every deflection during its first 5 ticks (no draw, no change).
#[test]
fn wind_charge_no_deflect_5_ticks() {
    let mut world = world();
    let charge = projectile(
        &mut world,
        "minecraft:wind_charge",
        v(0.5, 70.0, 0.5),
        v(1.0, 0.0, 0.0),
    );
    let attacker = Deflector {
        entity: EntityRef::Player(500),
        uuid: 500,
        look: v(0.0, 0.0, 1.0),
        motion: Vec3::ZERO,
    };
    for tick in 0..5 {
        base_mut(&mut world, charge).tick_count = tick;
        let random = world.context_ref().entity_random.clone();
        assert!(
            !deflect_by_attack(&mut world, charge, &attacker),
            "tick {tick}"
        );
        assert!(!deflect(
            &mut world,
            charge,
            Deflection::reverse(0.2),
            None,
            false
        ));
        assert_eq!(base(&world, charge).motion, v(1.0, 0.0, 0.0));
        let mut after = world.context_ref().entity_random.clone();
        let mut before = random;
        assert_eq!(after.next_int_unbounded(), before.next_int_unbounded());
    }
    base_mut(&mut world, charge).tick_count = 5;
    assert!(deflect_by_attack(&mut world, charge, &attacker));
    assert_eq!(base(&world, charge).motion, v(0.0, 0.0, 1.0));
}

// =============================================================================================
// B14: codecs
// =============================================================================================

fn stack_tag(name: &str) -> Tag {
    Tag::Compound(stack(name).to_nbt().unwrap())
}

/// The common keys `crate::entity::nbt` writes, in its order.
fn common(name: &str) -> Compound {
    let doubles =
        |a: f64, b: f64, c: f64| Tag::List(vec![Tag::Double(a), Tag::Double(b), Tag::Double(c)]);
    Compound::new()
        .with("id", name)
        .with("Pos", doubles(1.5, 70.25, -3.5))
        .with("Motion", doubles(0.25, -0.5, 0.125))
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(12.5), Tag::Float(-30.0)]),
        )
        .with("fall_distance", 0.0)
        .with("Fire", 0_i16)
        .with("Air", 300_i16)
        .with("OnGround", false)
        .with("Invulnerable", false)
        .with("PortalCooldown", 0)
        .with("UUID", crate::entity::item::uuid_tag(0x1234_5678_9abc))
        .with("Owner", crate::entity::item::uuid_tag(0x77))
        .with("LeftOwner", true)
        .with("HasBeenShot", true)
        .with(
            "can_break",
            Tag::Compound(Compound::new().with("blocks", "minecraft:stone")),
        )
}

fn arrow_keys(out: Compound, item: &str, sound: &str) -> Compound {
    out.with("life", 12_i16)
        .with(
            "inBlockState",
            state_tag(default_state("minecraft:stone").unwrap()),
        )
        .with("shake", 3_i8)
        .with("inGround", true)
        .with("pickup", 1_i8)
        .with("damage", 2.5)
        .with("crit", true)
        .with("PierceLevel", 2_i8)
        .with("SoundEvent", sound)
        .with("item", stack_tag(item))
        .with("weapon", stack_tag("minecraft:crossbow"))
}

/// Every kind's stored compound with every key set, in vanilla's order, then a Paper key.
fn stored(name: &str) -> Compound {
    let out = common(name);
    let out = match name {
        "minecraft:arrow" => {
            arrow_keys(out, "minecraft:tipped_arrow", "minecraft:item.crossbow.hit")
        }
        "minecraft:spectral_arrow" => arrow_keys(
            out,
            "minecraft:spectral_arrow",
            "minecraft:entity.arrow.hit",
        )
        .with("Duration", 150),
        "minecraft:trident" => arrow_keys(
            out,
            "minecraft:trident",
            "minecraft:item.trident.hit_ground",
        )
        .with("DealtDamage", true),
        "minecraft:snowball" => out.with("Item", stack_tag("minecraft:snowball")),
        "minecraft:ice_ball" => out.with("Item", stack_tag("minecraft:ice_ball")),
        "minecraft:egg" => out.with("Item", stack_tag("minecraft:brown_egg")),
        "minecraft:ender_pearl" => out.with("Item", stack_tag("minecraft:ender_pearl")),
        "minecraft:experience_bottle" => out.with("Item", stack_tag("minecraft:experience_bottle")),
        "minecraft:splash_potion" => out.with("Item", stack_tag("minecraft:splash_potion")),
        "minecraft:lingering_potion" => out.with("Item", stack_tag("minecraft:lingering_potion")),
        // The eye is no projectile in vanilla: its saved data is the entity's common
        // keys plus `Item` only (no `Owner`/`HasBeenShot`/`can_break`).
        "minecraft:eye_of_ender" => {
            let mut bare = out;
            for key in ["Owner", "LeftOwner", "HasBeenShot", "can_break"] {
                bare.remove(key);
            }
            bare.with("Item", stack_tag("minecraft:ender_eye"))
        }
        "minecraft:small_fireball" => out
            .with("acceleration_power", 0.05)
            .with("Item", stack_tag("minecraft:fire_charge")),
        "minecraft:fireball" => out
            .with("acceleration_power", 0.05)
            .with("Item", stack_tag("minecraft:fire_charge"))
            .with("ExplosionPower", 3_i8),
        "minecraft:dragon_fireball" => out.with("acceleration_power", 0.1),
        "minecraft:wind_charge" => out.with("acceleration_power", 0.0),
        "minecraft:llama_spit" => out,
        "minecraft:firework_rocket" => out
            .with("Life", 3)
            .with("LifeTime", 25)
            .with("FireworksItem", stack_tag("minecraft:firework_rocket"))
            .with("ShotAtAngle", true)
            .with("SpawningEntity", crate::entity::item::uuid_tag(0x55)),
        other => panic!("{other}"),
    };
    out.with(
        "Paper.Origin",
        Tag::List(vec![Tag::Double(1.0), Tag::Double(2.0), Tag::Double(3.0)]),
    )
    .with("Paper.SpawnReason", "DEFAULT")
}

fn decode_record(stored: &Compound) -> Box<Entity> {
    match decode_entity(stored) {
        Decoded::Record(record) => record,
        Decoded::Opaque(_) => panic!("{:?} stays opaque", stored.string("id")),
    }
}

/// B14: every kind decodes its keys and writes them back in vanilla's order after the common
/// keys, Paper's keys kept after them.
#[test]
fn nbt_round_trip_every_kind() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // `minecraft:ice_ball` is 26.4-only, so the whole list decodes in a 26.4 session.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        nbt_round_trip_every_kind_in_26_4();
    });
}

fn nbt_round_trip_every_kind_in_26_4() {
    for name in PROJECTILE_TYPES {
        let stored = stored(name);
        let record = decode_record(&stored);
        let EntityKind::Projectile(projectile) = &record.kind else {
            panic!("{name} is a projectile");
        };
        if name == "minecraft:eye_of_ender" {
            // Not a projectile officially: no projectile common fields are read.
            assert_eq!(projectile.common.owner, None, "{name}");
            assert!(
                !projectile.common.left_owner
                    && !projectile.common.has_been_shot
                    && projectile.common.can_break.is_none(),
                "{name}"
            );
        } else {
            assert_eq!(projectile.common.owner, Some(0x77), "{name}");
            assert!(
                projectile.common.left_owner && projectile.common.has_been_shot,
                "{name}"
            );
        }
        assert_eq!(
            record.base.unknown.len(),
            2,
            "{name}: only Paper's keys are unknown"
        );
        let encoded = encode_entity(&record).unwrap();
        let keys = |c: &Compound| c.iter().map(|(k, _)| k.to_owned()).collect::<Vec<_>>();
        assert_eq!(keys(&encoded), keys(&stored), "{name}: key order");
        if name == "minecraft:eye_of_ender" {
            // The official key set: nothing of `Projectile`'s codec is written.
            for key in ["Owner", "LeftOwner", "HasBeenShot", "can_break"] {
                assert!(!encoded.contains_key(key), "{name}: {key} written");
            }
        }
        for (key, value) in stored.iter() {
            assert_eq!(encoded.get(key), Some(value), "{name}: {key}");
        }
    }
    // A few decoded fields.
    let record = decode_record(&stored("minecraft:arrow"));
    let EntityKind::Projectile(projectile) = &record.kind else {
        unreachable!()
    };
    let arrow = projectile.kind.arrow().unwrap();
    assert_eq!(
        (arrow.life, arrow.shake, arrow.in_ground, arrow.pickup),
        (12, 3, true, Pickup::Allowed)
    );
    assert_eq!(
        (arrow.base_damage, arrow.crit, arrow.pierce_level),
        (2.5, true, 2)
    );
    assert_eq!(arrow.in_block_state, default_state("minecraft:stone"));
    assert_eq!(arrow.item, stack("minecraft:tipped_arrow"));
    assert_eq!(arrow.weapon, Some(stack("minecraft:crossbow")));
    let record = decode_record(&stored("minecraft:firework_rocket"));
    let EntityKind::Projectile(projectile) = &record.kind else {
        unreachable!()
    };
    let ProjectileKind::FireworkRocket(firework) = &projectile.kind else {
        unreachable!()
    };
    assert_eq!(
        (
            firework.life,
            firework.lifetime,
            firework.shot_at_angle,
            firework.spawning_entity
        ),
        (3, 25, true, Some(0x55))
    );

    // A bare compound: vanilla's defaults, and only the keys vanilla writes.
    let bare = Compound::new().with("id", "minecraft:arrow").with(
        "Pos",
        Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
    );
    let record = decode_record(&bare);
    let encoded = encode_entity(&record).unwrap();
    assert!(!encoded.contains_key("Owner") && !encoded.contains_key("LeftOwner"));
    assert!(!encoded.contains_key("inBlockState") && !encoded.contains_key("weapon"));
    assert_eq!(encoded.get("HasBeenShot"), Some(&Tag::from(false)));
    assert_eq!(
        encoded.get("SoundEvent"),
        Some(&Tag::from("minecraft:entity.arrow.hit"))
    );
    assert_eq!(encoded.get("item"), Some(&stack_tag("minecraft:arrow")));
    assert_eq!(encoded.get("pickup"), Some(&Tag::Byte(0)));
    let bare_charge = bare.clone().with("id", "minecraft:wind_charge");
    let record = decode_record(&bare_charge);
    assert_eq!(
        encode_entity(&record).unwrap().get("acceleration_power"),
        Some(&Tag::Double(0.1))
    );
}

/// B14 (Paper): a trident's `damage` defaults to 8.0, an arrow's to 2.0; a trident's default
/// hit-ground sound is written when none is stored.
#[test]
fn trident_damage_default_8() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let bare = |id: &str| {
        Compound::new().with("id", id).with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        )
    };
    let damage = |id: &str| {
        let record = decode_record(&bare(id));
        let EntityKind::Projectile(projectile) = &record.kind else {
            unreachable!()
        };
        let encoded = encode_entity(&record).unwrap();
        assert_eq!(
            encoded.get("damage"),
            Some(&Tag::Double(projectile.kind.arrow().unwrap().base_damage))
        );
        (projectile.kind.arrow().unwrap().base_damage, encoded)
    };
    let (trident, encoded) = damage("minecraft:trident");
    assert_eq!(trident, 8.0);
    assert_eq!(
        encoded.get("SoundEvent"),
        Some(&Tag::from("minecraft:item.trident.hit_ground"))
    );
    assert_eq!(encoded.get("item"), Some(&stack_tag("minecraft:trident")));
    assert_eq!(damage("minecraft:arrow").0, 2.0);
    assert_eq!(damage("minecraft:spectral_arrow").0, 2.0);
    let fresh = Projectile::for_type("minecraft:trident").unwrap();
    assert_eq!(fresh.kind.arrow().unwrap().base_damage, TRIDENT_DAMAGE);
}

/// `EyeOfEnder.signalTo`: a far feature becomes a waypoint 12 blocks toward it and 8 up;
/// a near one is the target itself; life resets and the survive roll is the random's
/// first `nextInt(5) > 0` draw.
#[test]
fn eye_signal_to_waypoint_and_near_target() {
    let mut state = EyeOfEnderState::new(stack("minecraft:ender_eye"));
    state.life = 50;
    let mut random = JavaRandom::new(42);
    state.signal_to(v(0.5, 64.9, 0.5), v(100.0, 40.0, -50.0), &mut random);
    let (dx, dz) = (99.5_f64, -50.5_f64);
    let hd = (dx * dx + dz * dz).sqrt();
    let target = state.target.expect("a target");
    assert!(
        (target.x - (0.5 + dx / hd * 12.0)).abs() < 1e-12,
        "{target:?}"
    );
    assert_eq!(target.y, 72.9);
    assert!(
        (target.z - (0.5 + dz / hd * 12.0)).abs() < 1e-12,
        "{target:?}"
    );
    assert_eq!(state.life, 0);
    assert_eq!(
        state.survive_after_death,
        JavaRandom::new(42).next_int(5) > 0
    );
    state.signal_to(v(0.5, 64.9, 0.5), v(5.5, 60.0, 0.5), &mut random);
    assert_eq!(state.target, Some(v(5.5, 60.0, 0.5)));
}

/// The eye's own state of record `id`.
fn eye_state(world: &mut MemoryWorld, id: i32) -> &mut EyeOfEnderState {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Projectile(projectile) => match &mut projectile.kind {
            ProjectileKind::EyeOfEnder(state) => state,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// `EyeOfEnder.tick` steering (`updateDeltaMovement`): the first tick moves by the old
/// (zero) motion and steers toward the waypoint; the speed lerps 0.25% of the way to the
/// remaining horizontal distance each tick and the vertical speed 1.5% toward ±1.
#[test]
fn eye_tick_steers_toward_its_target() {
    let mut world = world();
    let id = projectile(
        &mut world,
        "minecraft:eye_of_ender",
        v(0.0, 64.0, 0.0),
        Vec3::ZERO,
    );
    eye_state(&mut world, id).target = Some(v(12.0, 72.0, 0.0));
    let mut players = MemoryPlayers::new();
    tick(&mut world, &mut players, id);
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(entity.base.pos, v(0.0, 64.0, 0.0));
    assert!(
        (entity.base.motion.x - 0.03).abs() < 1e-12,
        "{:?}",
        entity.base.motion
    );
    assert!(
        (entity.base.motion.y - 0.015).abs() < 1e-12,
        "{:?}",
        entity.base.motion
    );
    tick(&mut world, &mut players, id);
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(entity.base.pos, v(0.03, 64.015, 0.0));
    let wanted = 0.03 + 0.0025 * (11.97 - 0.03);
    assert!(
        (entity.base.motion.x - wanted).abs() < 1e-12,
        "{:?}",
        entity.base.motion
    );
    assert!(
        (entity.base.motion.y - 0.029_775).abs() < 1e-12,
        "{:?}",
        entity.base.motion
    );
    assert_eq!(eye_state(&mut world, id).life, 2);
}

/// A summoned eye (no target) flies straight by its motion and counts its life.
#[test]
fn eye_without_a_target_flies_straight() {
    let mut world = world();
    let id = projectile(
        &mut world,
        "minecraft:eye_of_ender",
        v(0.0, 64.0, 0.0),
        v(0.1, 0.2, 0.0),
    );
    let mut players = MemoryPlayers::new();
    tick(&mut world, &mut players, id);
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(entity.base.pos, v(0.1, 64.2, 0.0));
    assert_eq!(entity.base.motion, v(0.1, 0.2, 0.0));
    assert_eq!(eye_state(&mut world, id).life, 1);
}

/// `EyeOfEnder.tick` at life 81: the death sound plays, the eye is discarded, and it
/// either drops its item or shatters (level event 2003 at its block position).
#[test]
fn eye_death_drops_or_shatters() {
    for survive in [true, false] {
        let mut world = world();
        let id = projectile(
            &mut world,
            "minecraft:eye_of_ender",
            v(0.5, 64.0, 0.5),
            Vec3::ZERO,
        );
        {
            let state = eye_state(&mut world, id);
            state.life = 80;
            state.survive_after_death = survive;
            state.stack = stack("minecraft:ender_eye");
        }
        let _ = world.context().events.entities.take();
        let mut players = MemoryPlayers::new();
        tick(&mut world, &mut players, id);
        assert!(
            world.context_ref().entities.get(id).is_none(),
            "survive={survive}"
        );
        let events = world.context().events.entities.take();
        let death = crate::blocks::sign::sound_id("minecraft:entity.ender_eye.death").unwrap();
        assert!(
            events.iter().any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::Sound { sound, .. } if *sound == death
            )),
            "survive={survive}: {events:?}"
        );
        let items: Vec<_> = world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(item) => Some(item.stack().clone()),
                _ => None,
            })
            .collect();
        if survive {
            assert_eq!(items, [stack("minecraft:ender_eye")]);
        } else {
            assert!(items.is_empty(), "survive={survive}");
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    crate::entity::events::EntityEvent::LevelEvent { event: 2003, pos, data: 0 }
                    if *pos == BlockPos::new(0, 64, 0)
                )),
                "{events:?}"
            );
        }
    }
}

/// A player's arrow or trident passes through a player its owner may not harm, the owner
/// itself included (`AbstractArrow.canHitEntity`); other projectiles and a mob's arrow do not
/// ask.
#[test]
fn a_players_arrow_passes_through_a_player_it_may_not_harm() {
    use crate::combat::harm::settings::{SETTINGS, Teams, arrange};

    for setting in SETTINGS {
        for name in [
            "minecraft:arrow",
            "minecraft:spectral_arrow",
            "minecraft:trident",
        ] {
            let mut world = world();
            let (own, other) = arrange(&mut world, setting);
            let mut owner = PlayerFacts::standing(500, v(0.5, 64.0, 0.5));
            owner.team = own;
            let mut victim = PlayerFacts::standing(501, v(3.5, 64.0, 0.5));
            victim.team = other;
            world.add_player(owner);
            world.add_player(victim);
            let shot = projectile(&mut world, name, v(1.5, 80.0, 0.5), Vec3::ZERO);
            set_owner(&mut world, shot, Some(500));
            get_mut(&mut world, shot).unwrap().common.left_owner = true;
            let ball = projectile(
                &mut world,
                "minecraft:snowball",
                v(1.5, 80.0, 0.5),
                Vec3::ZERO,
            );
            set_owner(&mut world, ball, Some(500));
            let stray = projectile(&mut world, name, v(1.5, 80.0, 0.5), Vec3::ZERO);
            let players = players(&world);
            let hits = |id, target| can_hit_entity(&world, &players, id, EntityRef::Player(target));
            let what = format!("{name}, {}", setting.name);
            assert_eq!(hits(shot, 501), setting.allowed, "{what}");
            // Its own owner: one team with itself.
            let itself = setting.pvp && !matches!(setting.teams, Teams::Same(false) | Teams::Other);
            assert_eq!(hits(shot, 500), itself, "{what}: the owner");
            assert!(hits(ball, 501), "{what}: a snowball");
            assert!(hits(stray, 501), "{what}: no owner");
        }
    }
}
