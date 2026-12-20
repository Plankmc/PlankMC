//! Wind charges (M10b design B27; package PH).

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test data; X1 S1's trajectories compare bit for bit"
)]

use plank_types::{BlockPos, Vec3};

use super::super::hurting::tests::{
    accelerate, add_player, base, block, present, removed, replay, rows, spawn, take_events, world,
};
use super::*;
use crate::blocks::families::state::get_bool;
use crate::entity::events::EntityEvent;
use crate::world::explosion::ExplosionOutcome;
use crate::world::memory::MemoryWorld;

/// The explosions in `events` and the index of each.
fn explosions(events: &[EntityEvent]) -> Vec<(usize, &ExplosionOutcome)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(i, event)| match event {
            EntityEvent::Explode(outcome) => Some((i, &**outcome)),
            _ => None,
        })
        .collect()
}

fn charge(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
    spawn(world, "minecraft:wind_charge", pos, motion)
}

/// B2, B27 (X1 S1): a summoned charge (`acceleration_power` 0.1) replays the fixture through
/// the whole tick; a thrown one (0) flies straight at a constant speed (inertia 1.0).
#[test]
fn wind_charge_straight_constant_speed() {
    let fixture =
        include_str!("../../../../../../tests/fixtures/26.3/m10b/x1/trajectory.wind_charge.txt");
    let rows = rows(fixture);
    let mut world = world();
    let id = charge(&mut world, rows[0].pos, rows[0].motion);
    replay(&mut world, id, &rows);
    assert_eq!(base(&world, id).remaining_fire_ticks, 0);

    let mut world = super::super::hurting::tests::world();
    let motion = Vec3::new(0.3, -0.2, 0.1);
    let id = charge(&mut world, Vec3::new(0.5, 100.0, 0.5), motion);
    accelerate(&mut world, id, 0.0);
    world.step(10);
    assert_eq!(base(&world, id).motion, motion);
}

/// B27: an entity hit hurts the player with `wind_charge` 1 (direct the charge, causing the
/// player owner), then bursts at the charge (the hit location), then the charge is removed.
#[test]
fn wind_charge_entity_hit_1_then_burst() {
    let mut world = world();
    add_player(&mut world, 5, Vec3::new(0.5, 64.0, 0.5));
    add_player(&mut world, 7, Vec3::new(-20.5, 64.0, 0.5));
    let id = charge(
        &mut world,
        Vec3::new(-2.5, 65.0, 0.5),
        Vec3::new(1.0, 0.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    super::super::get_mut(&mut world, id).unwrap().common.owner = Some(7);
    world.step(3);
    assert!(!present(&world, id));
    let state = world.living(5).unwrap();
    assert_eq!(state.health, 19.0);
    let (source, _) = state.last_damage.clone().unwrap();
    assert_eq!(source.kind, "minecraft:wind_charge");
    assert_eq!(source.direct, Some(EntityRef::Stored(id)));
    assert_eq!(source.causing, Some(EntityRef::Player(7)));
    let events = take_events(&mut world);
    let bursts = explosions(&events);
    assert_eq!(bursts.len(), 1);
    let (at, outcome) = bursts[0];
    assert_eq!(outcome.radius, WIND_CHARGE_RADIUS_F32);
    assert!(outcome.sets_impulse);
    assert_eq!(
        outcome.visuals.sound,
        "minecraft:entity.wind_charge.wind_burst"
    );
    // The burst is at the charge, which moved to the face of the player's (inflated) box.
    assert!(outcome.center.x > 0.0 && outcome.center.x < 0.25);
    assert_eq!(outcome.center.y, 65.0);
    assert!(removed(&events[at..], id));
}

const WIND_CHARGE_RADIUS_F32: f32 = 1.2;

/// B27: a block hit bursts at the hit location plus 0.25 × the face normal.
#[test]
fn wind_charge_block_hit_offset_025() {
    let mut world = world();
    world.put(BlockPos::new(0, 64, 0), block("minecraft:stone"));
    let id = charge(
        &mut world,
        Vec3::new(0.5, 66.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(2);
    assert!(!present(&world, id));
    let events = take_events(&mut world);
    let bursts = explosions(&events);
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0].1.center, Vec3::new(0.5, 65.25, 0.5));
    assert!(removed(&events[bursts[0].0..], id));
    assert_eq!(
        block_burst_position(Vec3::new(3.0, 70.5, 1.5), crate::world::Direction::West),
        Vec3::new(2.75, 70.5, 1.5)
    );
}

/// B27: a charge whose block Y is more than 30 above the build limit bursts where it is and
/// is removed; at exactly 30 above it flies on.
#[test]
fn wind_charge_above_max_y_30() {
    let mut world = world();
    let max_y = world.min_y() + world.height() - 1;
    let limit = f64::from(max_y + ABOVE_LIMIT);
    let high = charge(
        &mut world,
        Vec3::new(0.5, limit + 1.5, 0.5),
        Vec3::new(0.1, 0.0, 0.0),
    );
    let edge = charge(
        &mut world,
        Vec3::new(8.5, limit + 0.5, 0.5),
        Vec3::new(0.1, 0.0, 0.0),
    );
    world.step(1);
    assert!(!present(&world, high));
    assert!(present(&world, edge));
    let events = take_events(&mut world);
    let bursts = explosions(&events);
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0].1.center, Vec3::new(0.5, limit + 1.5, 0.5));
    assert!(removed(&events[bursts[0].0..], high));
}

/// 26.4: the above-limit burst comes from `killFromHeight` inside the hurting flight, with
/// the same burst where the charge is.
#[test]
fn wind_charge_above_max_y_30_in_26_4() {
    use plank_data::{GameVersion, game_data};

    game_data::with_version(GameVersion::V26_4, || {
        let mut world = world();
        let max_y = world.min_y() + world.height() - 1;
        let limit = f64::from(max_y + ABOVE_LIMIT);
        let high = charge(
            &mut world,
            Vec3::new(0.5, limit + 1.5, 0.5),
            Vec3::new(0.1, 0.0, 0.0),
        );
        let edge = charge(
            &mut world,
            Vec3::new(8.5, limit + 0.5, 0.5),
            Vec3::new(0.1, 0.0, 0.0),
        );
        world.step(1);
        assert!(!present(&world, high));
        assert!(present(&world, edge));
        let events = take_events(&mut world);
        let bursts = explosions(&events);
        assert_eq!(bursts.len(), 1);
        assert_eq!(bursts[0].1.center, Vec3::new(0.5, limit + 1.5, 0.5));
    });
}

/// B27, B28 (X1 S7): a charge bursting by a wooden trapdoor opens it (TRIGGER) inside its own
/// tick; the burst's `explode` precedes the charge's removal, and the block change is queued
/// for the broadcast.
#[test]
fn wind_charge_order_s7() {
    let mut world = world();
    world.put(BlockPos::new(0, 64, 0), block("minecraft:stone"));
    let trapdoor = BlockPos::new(1, 65, 0);
    world.put(trapdoor, block("minecraft:oak_trapdoor"));
    let id = charge(
        &mut world,
        Vec3::new(0.5, 66.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(2);
    assert!(get_bool(world.state(trapdoor), "open"));
    assert!(world.changed().contains(&trapdoor));
    let events = take_events(&mut world);
    let explode = events
        .iter()
        .position(|event| matches!(event, EntityEvent::Explode(_)))
        .unwrap();
    let remove = events
        .iter()
        .position(|event| matches!(event, EntityEvent::Removed { id: gone, .. } if *gone == id))
        .unwrap();
    assert!(explode < remove);
}

/// One charge owned by a breeze hitting the chest cow: the cow's chestplate damage
/// and the breeze's health afterwards.
fn charge_hit(seed: i64, thorns: bool) -> (i32, f32) {
    let mut world = world();
    world.seed_randoms(0, seed, 0);
    let breeze = world.add_mob("minecraft:breeze", Vec3::new(-10.5, 64.0, 0.5));
    let owner_uuid = world.context_ref().entities.get(breeze).unwrap().base.uuid;
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
    let chest = if thorns {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[("thorns", 3)])
    } else {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[])
    };
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => {
            mob.mob.equipment.set(
                plank_items::components::equippable::EquipmentSlot::Chest,
                chest,
            );
        }
        _ => unreachable!(),
    }
    let id = charge(
        &mut world,
        Vec3::new(-2.5, 65.0, 0.5),
        Vec3::new(1.0, 0.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    super::super::get_mut(&mut world, id).unwrap().common.owner = Some(owner_uuid);
    let hit = MoveHit::Entity(crate::entity::projectile::hit::EntityHit {
        entity: EntityRef::Stored(cow),
        location: Vec3::new(0.0, 65.0, 0.5),
    });
    let mut players = crate::entity::players::NoPlayers;
    on_hit(&mut world, &mut players, id, &hit, true);
    let wear = match &world.context_ref().entities.get(cow).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Chest)
            .damage(),
        _ => unreachable!(),
    };
    let health = match &world.context_ref().entities.get(breeze).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    };
    (wear, health)
}

/// `AbstractWindCharge.onHitEntity` runs the victim's post-attack effects: Thorns
/// wears the cow's chestplate by 2 more and damages the owning breeze.
#[test]
fn wind_charge_hit_triggers_thorns() {
    let mut triggered = false;
    for i in 0..200 {
        let seed = i * 7_919 + 3;
        let (thorns_wear, thorns_owner) = charge_hit(seed, true);
        let (plain_wear, plain_owner) = charge_hit(seed, false);
        if thorns_wear > plain_wear {
            assert_eq!(thorns_wear - plain_wear, 2, "seed {seed}");
            assert!(thorns_owner < plain_owner, "Thorns damages the breeze");
            triggered = true;
            break;
        }
    }
    assert!(triggered, "Thorns triggers within 200 seeds");
}
