//! Tests of the contact blocks (M10 design D11, D24 block side; S12).

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::physics::inside::{ContactBody, apply_effects_to_body};
use crate::entity::physics::movement::Movement;
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

fn st(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(properties)
        .unwrap()
}

fn type_id(name: &str) -> i32 {
    i32::from(plank_data::entities::entity_type_id(name).unwrap())
}

fn player_at(pos: Vec3) -> ContactBody {
    ContactBody {
        entity: EntityRef::Player(1),
        type_id: type_id("minecraft:player"),
        pos,
        old_pos: pos,
        width: 0.6,
        height: 1.8,
        eye_height: 1.62,
        living: true,
        remaining_fire_ticks: -20,
        ..ContactBody::default()
    }
}

/// A stored `minecraft:item` record (an orb record) at `pos` in `host`'s world, as a body.
fn item_at(host: &mut Host, pos: Vec3) -> ContactBody {
    let world = &mut host.world;
    let id = world.context().entity_ids.next();
    let base = crate::entity::EntityBase::new(id, 0, type_id("minecraft:item"), pos, 0.25, 0.25);
    world.context().entities.add(crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::ExperienceOrb(crate::entity::orb::ExperienceOrb::new(1)),
    });
    ContactBody::of_stored(world, id).unwrap()
}

struct Host {
    world: MemoryWorld,
    hurts: Vec<(String, f32)>,
}

impl Host {
    fn new(world: MemoryWorld) -> Self {
        Self {
            world,
            hurts: Vec::new(),
        }
    }
}

impl ContactHost for Host {
    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut self.world
    }

    fn hurt(&mut self, _: &mut ContactBody, source: &DamageSource, amount: f32) -> bool {
        self.hurts.push((source.kind.clone(), amount));
        true
    }

    fn is_invulnerable_to(&mut self, _: &ContactBody, _: &DamageSource) -> bool {
        false
    }
}

/// One contact pass of `body` standing still in `host`'s world.
fn tick(host: &mut Host, body: &mut ContactBody) {
    let still = [Movement {
        from: body.pos,
        to: body.pos,
        delta: None,
    }];
    apply_effects_to_body(host, body, &still, true);
}

/// A world with `state` at the origin.
fn world_with(state: u16) -> Host {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), state);
    Host::new(world)
}

#[test]
fn berry_bush_moving_only() {
    let bush = |age: i32| state_with("minecraft:sweet_berry_bush", &[("age", &age.to_string())]);
    let slowed = Vec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32));
    // Standing still (S12): slowed, never hurt.
    let mut host = world_with(bush(3));
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.fall_distance = 1.5;
    tick(&mut host, &mut body);
    assert!(host.hurts.is_empty());
    assert_eq!(body.stuck_speed_multiplier, slowed);
    assert_eq!(body.fall_distance, 0.0);
    // Moving 0.05 sideways (the client's known movement): hurt.
    body.known_movement = Some(Vec3::new(0.05, 0.0, 0.0));
    tick(&mut host, &mut body);
    assert_eq!(host.hurts, [("minecraft:sweet_berry_bush".to_owned(), 1.0)]);
    // Below 0.003 on both axes: not; vertical movement alone: not.
    for moved in [Vec3::new(0.002, 0.0, 0.002), Vec3::new(0.0, -0.5, 0.0)] {
        let mut host = world_with(bush(3));
        let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
        body.known_movement = Some(moved);
        tick(&mut host, &mut body);
        assert!(host.hurts.is_empty(), "{moved:?}");
    }
    // A stored living entity's movement is old − new position; age 0 never hurts.
    let mut host = world_with(bush(1));
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.known_movement = None;
    body.old_pos = Vec3::new(0.45, 0.0, 0.5);
    tick(&mut host, &mut body);
    assert_eq!(host.hurts.len(), 1);
    let mut host = world_with(bush(0));
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.known_movement = Some(Vec3::new(0.2, 0.0, 0.0));
    tick(&mut host, &mut body);
    assert!(host.hurts.is_empty());
    assert_eq!(body.stuck_speed_multiplier, slowed);
    // Items and foxes are not touched.
    let mut host = world_with(bush(3));
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.0, 0.5));
    tick(&mut host, &mut item);
    assert_eq!(item.stuck_speed_multiplier, Vec3::ZERO);
    let mut fox = player_at(Vec3::new(0.5, 0.0, 0.5));
    fox.type_id = type_id("minecraft:fox");
    fox.known_movement = Some(Vec3::new(0.2, 0.0, 0.0));
    tick(&mut host, &mut fox);
    assert!(host.hurts.is_empty());
    assert_eq!(fox.stuck_speed_multiplier, Vec3::ZERO);
}

#[test]
fn magma_not_sneaking() {
    let on_magma = |sneaking: bool, living: bool| {
        let mut host = world_with(st("minecraft:magma_block"));
        let mut body = player_at(Vec3::new(0.5, 1.0, 0.5));
        body.on_ground = true;
        body.sneaking = sneaking;
        body.living = living;
        tick(&mut host, &mut body);
        host.hurts
    };
    // Standing still on it, not sneaking: `hot_floor` 1.0 (S12).
    assert_eq!(
        on_magma(false, true),
        [("minecraft:hot_floor".to_owned(), 1.0)]
    );
    // Sneaking: nothing; a non-living entity: nothing.
    assert!(on_magma(true, true).is_empty());
    assert!(on_magma(false, false).is_empty());
    // Off the ground: no step.
    let mut host = world_with(st("minecraft:magma_block"));
    let mut body = player_at(Vec3::new(0.5, 1.0, 0.5));
    tick(&mut host, &mut body);
    assert!(host.hurts.is_empty());
    // The hook outside the pass reaches a player through the entity outbox.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:magma_block"));
    world.add_player(crate::world::PlayerFacts::standing(
        4,
        Vec3::new(0.5, 1.0, 0.5),
    ));
    let magma = st("minecraft:magma_block");
    step_on(
        &mut world,
        magma,
        BlockPos::new(0, 0, 0),
        EntityRef::Player(4),
    );
    let events = world.context().events.entities.take();
    assert!(matches!(
        events.as_slice(),
        [EntityEvent::PlayerHurt { target: 4, source, .. }] if source.kind == "minecraft:hot_floor"
    ));
}

#[test]
fn slime_step_on_slows_slow_vertical_motion() {
    let mut host = world_with(st("minecraft:slime_block"));
    let mut body = item_at(&mut host, Vec3::new(0.5, 1.0, 0.5));
    body.on_ground = true;
    body.motion = Vec3::new(0.3, -0.04, 0.1);
    tick(&mut host, &mut body);
    let e = 0.4 + 0.04 * 0.2;
    assert_eq!(body.motion, Vec3::new(0.3 * e, -0.04, 0.1 * e));
    // Fast vertical motion is left alone.
    body.motion = Vec3::new(0.3, -0.2, 0.0);
    tick(&mut host, &mut body);
    assert_eq!(body.motion, Vec3::new(0.3, -0.2, 0.0));
}

#[test]
fn campfire_lit_only() {
    let campfire = |name: &str, lit: bool| state_with(name, &[("lit", &lit.to_string())]);
    for (name, lit, living, expected) in [
        ("minecraft:campfire", true, true, Some(1.0)),
        ("minecraft:soul_campfire", true, true, Some(2.0)),
        ("minecraft:campfire", false, true, None),
        ("minecraft:campfire", true, false, None),
    ] {
        let mut host = world_with(campfire(name, lit));
        // Standing on it (7/16 up, inside its cell), still (S12).
        let mut body = player_at(Vec3::new(0.5, 7.0 / 16.0, 0.5));
        body.living = living;
        tick(&mut host, &mut body);
        let expected: Vec<(String, f32)> = expected
            .map(|amount| ("minecraft:campfire".to_owned(), amount))
            .into_iter()
            .collect();
        assert_eq!(host.hurts, expected, "{name} {lit} {living}");
    }
}

#[test]
fn powder_snow_stuck_and_freeze() {
    let snow = st("minecraft:powder_snow");
    let stuck = Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32));
    // Feet in it: stuck and freezing (+1 per tick, to 140).
    let mut host = world_with(snow);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    tick(&mut host, &mut body);
    assert_eq!(body.stuck_speed_multiplier, stuck);
    assert!(body.in_powder_snow);
    assert_eq!(body.ticks_frozen, 1);
    body.ticks_frozen = 139;
    tick(&mut host, &mut body);
    tick(&mut host, &mut body);
    assert_eq!(body.ticks_frozen, 140);
    // Leather boots (cannot freeze): in powder snow, no frozen ticks.
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.can_freeze = false;
    tick(&mut host, &mut body);
    assert!(body.in_powder_snow);
    assert_eq!(body.ticks_frozen, 0);
    // Only the head in it (feet in the air below): freezing, not stuck.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 1, 0), snow);
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    tick(&mut host, &mut body);
    assert_eq!(body.stuck_speed_multiplier, Vec3::ZERO);
    assert_eq!(body.ticks_frozen, 1);
    // A non-living entity anywhere in it: stuck.
    let mut host = world_with(snow);
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.6, 0.5));
    tick(&mut host, &mut item);
    assert_eq!(item.stuck_speed_multiplier, stuck);
    // A burning player melts it (before the extinguish) and is put out.
    let mut host = world_with(snow);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.remaining_fire_ticks = 50;
    tick(&mut host, &mut body);
    assert_eq!(host.world.state(BlockPos::new(0, 0, 0)), 0);
    assert_eq!(body.remaining_fire_ticks, -20);
    // A burning item melts it only with `mob_griefing`.
    let mut host = world_with(snow);
    host.world.context().rules.mob_griefing = false;
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.6, 0.5));
    item.remaining_fire_ticks = 50;
    tick(&mut host, &mut item);
    assert_eq!(host.world.state(BlockPos::new(0, 0, 0)), snow);
    assert_eq!(item.remaining_fire_ticks, 0);
}

#[test]
fn cobweb_stuck() {
    let mut host = world_with(st("minecraft:cobweb"));
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.2, 0.5));
    item.fall_distance = 4.0;
    tick(&mut host, &mut item);
    assert_eq!(
        item.stuck_speed_multiplier,
        Vec3::new(0.25, f64::from(0.05_f32), 0.25)
    );
    assert_eq!(item.fall_distance, 0.0);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.weaving = true;
    tick(&mut host, &mut body);
    assert_eq!(body.stuck_speed_multiplier, Vec3::new(0.5, 0.25, 0.5));
    // Through the store: the stored entity's move state keeps it for MV's next move.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:cobweb"));
    let id = world.context().entity_ids.next();
    let base = crate::entity::EntityBase::new(
        id,
        0,
        type_id("minecraft:item"),
        Vec3::new(0.5, 0.2, 0.5),
        0.25,
        0.25,
    );
    world.context().entities.add(crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::ExperienceOrb(crate::entity::orb::ExperienceOrb::new(1)),
    });
    crate::entity::physics::inside::apply_recorded_effects(&mut world, id);
    let state = &world.context_ref().entities.get(id).unwrap().base.physics;
    assert_eq!(
        state.stuck_speed_multiplier,
        Vec3::new(0.25, f64::from(0.05_f32), 0.25)
    );
}

/// A player sliding down a honey block side fires `slide_down_block` with the block's
/// state (at game time 0, like every twentieth tick).
#[test]
fn honey_slide_awards_the_slide_trigger() {
    let awards = crate::award::RecordingAwards::default();
    let mut host = world_with(st("minecraft:honey_block"));
    host.world.context().award = Box::new(awards.clone());
    let mut body = player_at(Vec3::new(1.24, 0.5, 0.5));
    body.motion = Vec3::new(0.1, -0.2, 0.02);
    tick(&mut host, &mut body);
    let recorded = awards.facts.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let (player, trigger, facts) = &recorded[0];
    assert_eq!((*player, *trigger), (1, "minecraft:slide_down_block"));
    assert_eq!(facts.block_state, Some(st("minecraft:honey_block")));
}

#[test]
fn honey_slide() {
    let honey = st("minecraft:honey_block");
    // Falling past the block's east side (0.74 from its centre > 0.4375 + 0.3), below its
    // top: the slide. Faster than 0.13: lateral scaled by −0.05 / vy.
    let mut host = world_with(honey);
    host.world.context().entity_random = JavaRandom::new(5);
    let mut body = player_at(Vec3::new(1.24, 0.5, 0.5));
    body.motion = Vec3::new(0.1, -0.2, 0.02);
    body.fall_distance = 3.0;
    tick(&mut host, &mut body);
    let k = -0.05 / -0.2;
    assert_eq!(body.motion, Vec3::new(0.1 * k, -0.05, 0.02 * k));
    assert_eq!(body.fall_distance, 0.0);
    // The two one-in-five draws on the entity random (sound, event 53).
    let mut random = JavaRandom::new(5);
    let (sound, event) = (random.next_int(5) == 0, random.next_int(5) == 0);
    let events = host.world.context().events.entities.take();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, EntityEvent::Sound { .. }))
            .count(),
        usize::from(sound)
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, EntityEvent::EntityEvent { event: 53, .. }))
            .count(),
        usize::from(event)
    );
    assert_eq!(
        host.world.context().entity_random.next_long(),
        random.next_long()
    );
    // Slower than 0.13: only Y changes.
    let mut body = player_at(Vec3::new(1.24, 0.5, 0.5));
    body.motion = Vec3::new(0.1, -0.1, 0.0);
    tick(&mut host, &mut body);
    assert_eq!(body.motion, Vec3::new(0.1, -0.05, 0.0));
    // Not past the side, falling slowly, on the ground or above the top: nothing.
    for (x, y, vy, ground) in [
        (1.2, 0.5, -0.2, false),
        (1.24, 0.5, -0.05, false),
        (1.24, 0.5, -0.2, true),
        (1.24, 0.95, -0.2, false),
    ] {
        let mut host = world_with(honey);
        let mut body = player_at(Vec3::new(x, y, 0.5));
        body.motion = Vec3::new(0.1, vy, 0.0);
        body.on_ground = ground;
        tick(&mut host, &mut body);
        assert_eq!(
            body.motion,
            Vec3::new(0.1, vy, 0.0),
            "{x} {y} {vy} {ground}"
        );
    }
}

/// Adds a stored boat at `pos` and returns its contact body.
fn boat_at(host: &mut Host, pos: Vec3) -> ContactBody {
    use crate::entity::vehicle::{BoatData, BoatWood, Vehicle, VehicleData, VehicleKind};
    let world = &mut host.world;
    let id = world.context().entity_ids.next();
    let base =
        crate::entity::EntityBase::new(id, 0, type_id("minecraft:oak_boat"), pos, 1.375, 0.5625);
    world.context().entities.add(crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::Vehicle(Vehicle {
            kind: VehicleKind::Boat {
                wood: BoatWood::Oak,
                chest: false,
            },
            damage: 0.0,
            hurt_time: 0,
            hurt_dir: 1,
            data: VehicleData::Boat(BoatData::default()),
            leash: None,
            raw: plank_nbt::Compound::new(),
        }),
    });
    ContactBody::of_stored(world, id).unwrap()
}

#[test]
fn a_boat_above_a_bubble_column_gets_no_immediate_push() {
    let column = state_with("minecraft:bubble_column", &[("drag", "false")]);
    // Above the exposed top: the boat's own handler starts the countdown, no push.
    let mut host = world_with(column);
    let mut boat = boat_at(&mut host, Vec3::new(0.5, 0.2, 0.5));
    tick(&mut host, &mut boat);
    assert_eq!(boat.motion, Vec3::ZERO);
    // An item in the same spot still gets the generic top push.
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.2, 0.5));
    tick(&mut host, &mut item);
    assert_eq!(item.motion.y, 0.1);
    // Inside the column (water above) the boat keeps the generic push.
    host.world
        .put(BlockPos::new(0, 1, 0), st("minecraft:water"));
    let mut boat = boat_at(&mut host, Vec3::new(0.5, 0.2, 0.5));
    tick(&mut host, &mut boat);
    assert_eq!(boat.motion.y, 0.06);
}

#[test]
fn bubble_column_numbers() {
    let column = |drag: bool| state_with("minecraft:bubble_column", &[("drag", &drag.to_string())]);
    let water = st("minecraft:water");
    let run = |drag: bool, top: bool, vy: f64| {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), column(drag));
        if !top {
            world.put(BlockPos::new(0, 1, 0), water);
        }
        let mut host = Host::new(world);
        let mut item = item_at(&mut host, Vec3::new(0.5, 0.2, 0.5));
        item.motion = Vec3::new(0.0, vy, 0.0);
        item.fall_distance = 2.0;
        tick(&mut host, &mut item);
        (item.motion.y, item.fall_distance)
    };
    // Inside (water above): up 0.06 to 0.7, down 0.03 to −0.3; the fall distance resets.
    assert_eq!(run(false, false, 0.0), (0.06, 0.0));
    assert_eq!(run(false, false, 0.68), (0.7, 0.0));
    assert_eq!(run(true, false, 0.0), (-0.03, 0.0));
    assert_eq!(run(true, false, -0.29), (-0.3, 0.0));
    // At the top (air above): up 0.1 to 1.8, down 0.03 to −0.9; the fall distance kept.
    assert_eq!(run(false, true, 0.0), (0.1, 2.0));
    assert_eq!(run(false, true, 1.75), (1.8, 2.0));
    assert_eq!(run(true, true, 0.0), (-0.03, 2.0));
    assert_eq!(run(true, true, -0.89), (-0.9, 2.0));
    // Not precise (a long move into it): nothing.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), column(false));
    world.put(BlockPos::new(0, 1, 0), water);
    let mut host = Host::new(world);
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.2, 0.5));
    let long = [Movement {
        from: Vec3::new(0.5, 3.2, 0.5),
        to: item.pos,
        delta: None,
    }];
    apply_effects_to_body(&mut host, &mut item, &long, true);
    assert_eq!(item.motion, Vec3::ZERO);
}

/// `Entity.canUsePortal(false)` and its overrides (official 26.3 `Entity.java:3325`,
/// `LivingEntity.java:3776`, `WitherBoss.java:553`, `EnderDragon.java:853`,
/// `Creaking.java:349`, `ThrowableProjectile.java:39`, `FishingHook.java:546`; the same
/// lines in 26.4): a wither and the dragon never, a heart-bound creaking not, a sleeping
/// living entity not, a passenger not, a fishing bobber not; an unbound creaking, an awake
/// mob and a throwable projectile (passenger or not) may. Checked both at the stored
/// check and at the contact pass that records the portal.
#[test]
fn portal_refusals_follow_can_use_portal() {
    use crate::entity::mob::species::Species;

    // One stored mob of `name` inside a nether portal block, mutated by `mutate`, after
    // one recorded-effects pass: whether it was marked inside the portal (record) and
    // whether the stored check allows it.
    let marked = |name: &str, mutate: &dyn Fn(&mut crate::entity::Entity)| {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(0, 64, 0),
            state_with("minecraft:nether_portal", &[("axis", "x")]),
        );
        let id = world.add_mob(name, Vec3::new(0.5, 64.5, 0.5));
        {
            let entity = world.context().entities.get_mut(id).unwrap();
            mutate(entity);
        }
        let allowed = crate::entity::can_use_portal(world.context_ref().entities.get(id).unwrap());
        crate::entity::physics::inside::apply_recorded_effects(&mut world, id);
        let recorded = world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .portal
            .is_some();
        (allowed, recorded)
    };

    // A plain mob may, and is recorded.
    assert_eq!(marked("minecraft:cow", &|_| {}), (true, true));
    // The wither and the dragon never.
    assert_eq!(marked("minecraft:wither", &|_| {}), (false, false));
    assert_eq!(marked("minecraft:ender_dragon", &|_| {}), (false, false));
    // A heart-bound creaking may not; an unbound one may.
    let bound = |entity: &mut crate::entity::Entity| {
        if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
            && let Species::Creaking(data) = &mut mob.species
        {
            data.home_pos = Some(BlockPos::new(3, 64, 3));
        }
    };
    assert_eq!(marked("minecraft:creaking", &bound), (false, false));
    assert_eq!(marked("minecraft:creaking", &|_| {}), (true, true));
    // A sleeping mob may not.
    let sleeping = |entity: &mut crate::entity::Entity| {
        if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
            mob.mob.sleeping_pos = Some(BlockPos::new(0, 64, 0));
        }
    };
    assert_eq!(marked("minecraft:villager", &sleeping), (false, false));
    // A passenger may not start a portal of its own.
    let passenger = |entity: &mut crate::entity::Entity| {
        entity.base.vehicle = Some(99);
    };
    assert_eq!(marked("minecraft:cow", &passenger), (false, false));
}

/// The throwable-projectile exemption and the fishing bobber, at the stored check: a
/// throwable projectile may use a portal even as a passenger (its override returns true
/// unconditionally); a fishing bobber never may.
#[test]
fn throwable_projectiles_always_may_use_portals() {
    use crate::entity::projectile::Projectile;
    use crate::entity::projectile::ProjectileKind;
    use crate::entity::{Entity, EntityBase, EntityKind};

    plank_mojang::testing::install_registries().expect("official server jar");
    let snowball = crate::entity::types::type_id("minecraft:snowball").unwrap();
    let info = crate::entity::types::info(snowball).unwrap();
    let mut kind = Projectile::for_type("minecraft:snowball").unwrap();
    assert!(matches!(kind.kind, ProjectileKind::Snowball(_)));
    let base = EntityBase::new(
        0,
        0,
        snowball,
        Vec3::new(0.5, 64.5, 0.5),
        info.width,
        info.height,
    );
    let mut entity = Entity {
        base,
        kind: EntityKind::Projectile(Box::new(kind)),
    };
    assert!(crate::entity::can_use_portal(&entity));
    entity.base.vehicle = Some(99);
    assert!(
        crate::entity::can_use_portal(&entity),
        "a passenger throwable still may"
    );

    let hook = crate::entity::types::type_id("minecraft:fishing_bobber").unwrap();
    let info = crate::entity::types::info(hook).unwrap();
    kind = Projectile::for_type("minecraft:fishing_bobber").unwrap();
    let entity = Entity {
        base: EntityBase::new(
            0,
            0,
            hook,
            Vec3::new(0.5, 64.5, 0.5),
            info.width,
            info.height,
        ),
        kind: EntityKind::Projectile(Box::new(kind)),
    };
    assert!(!crate::entity::can_use_portal(&entity));
}

#[test]
fn fall_on_table() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 0, 0);
    world.add_player(crate::world::PlayerFacts::standing(
        2,
        Vec3::new(0.5, 1.0, 0.5),
    ));
    let player = EntityRef::Player(2);
    let mut fall = |state: u16| fall_on(&mut world, state, pos, player, 10.0);
    assert_eq!(fall(st("minecraft:stone")), FallDamage::plain(10.0));
    assert_eq!(fall(st("minecraft:hay_block")).multiplier, 0.2);
    assert_eq!(fall(st("minecraft:honey_block")).multiplier, 0.2);
    assert_eq!(fall(st("minecraft:slime_block")).multiplier, 0.0);
    assert_eq!(fall(st("minecraft:powder_snow")).multiplier, 0.0);
    assert_eq!(fall(st("minecraft:red_bed")).distance, 5.0);
    let tip = state_with(
        "minecraft:pointed_dripstone",
        &[("vertical_direction", "up"), ("thickness", "tip")],
    );
    assert_eq!(
        fall(tip),
        FallDamage {
            distance: 12.5,
            multiplier: 2.0,
            kind: "minecraft:stalagmite",
            called: true,
        }
    );
    let down = state_with(
        "minecraft:pointed_dripstone",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    assert_eq!(fall(down), FallDamage::plain(10.0));
    // Icicles use the same stalagmite rule on an up tip (26.4).
    let icicle = state_with(
        "minecraft:icicle",
        &[("vertical_direction", "up"), ("thickness", "tip")],
    );
    assert_eq!(
        fall(icicle),
        FallDamage {
            distance: 12.5,
            multiplier: 2.0,
            kind: "minecraft:stalagmite",
            called: true,
        }
    );
    let icicle_down = state_with(
        "minecraft:icicle",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    assert_eq!(fall(icicle_down), FallDamage::plain(10.0));
    // Honey's slide sound and event 54.
    let events = world.context().events.entities.take();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EntityEvent::EntityEvent { id: 2, event: 54 }))
    );
    // A sneaking player on slime suppresses the bounce and `fallOn` calls no fall damage
    // at all (both 26.3 and 26.4): multiplier 0, and the fall is not counted either.
    let mut sneaking = crate::world::PlayerFacts::standing(3, Vec3::new(0.5, 1.0, 0.5));
    sneaking.sneaking = true;
    world.add_player(sneaking);
    let slime = st("minecraft:slime_block");
    let sneaked = fall_on(&mut world, slime, pos, EntityRef::Player(3), 10.0);
    assert_eq!(sneaked.multiplier, 0.0);
    assert_eq!(
        crate::living::tick::fall_damage(&sneaked, 3.0, 1.0),
        0,
        "no fall damage is called for a sneaking landing on slime"
    );
}

/// What one recorded-effects pass of a mob standing at `pos` did to the world.
fn pass(world: &mut MemoryWorld, id: i32) {
    crate::entity::physics::inside::apply_recorded_effects(world, id);
}

/// The positions and breakers of the drops asked for, draining the outbox.
fn drops(world: &mut MemoryWorld) -> Vec<(BlockPos, Option<i32>)> {
    world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            crate::world::events::WorldEvent::DropResources { pos, breaker, .. } => {
                Some((pos, breaker))
            }
            _ => None,
        })
        .collect()
}

fn hooked(world: &mut MemoryWorld) -> std::sync::Arc<crate::hooks::recording::RecordingHooks> {
    let hooks = std::sync::Arc::new(crate::hooks::recording::RecordingHooks::new());
    world.context().hooks = hooks.clone();
    hooks
}

const CROPS: [&str; 6] = [
    "minecraft:wheat",
    "minecraft:carrots",
    "minecraft:potatoes",
    "minecraft:beetroots",
    "minecraft:torchflower_crop",
    "minecraft:pitcher_crop",
];

/// A `crop` at the origin (the pitcher crop double, fully grown) touched once by `mob`.
fn crop_world(crop: &str, mob: &str, griefing: bool) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.context().rules.mob_griefing = griefing;
    let at = BlockPos::new(0, 0, 0);
    if crop == "minecraft:pitcher_crop" {
        world.put(at, state_with(crop, &[("age", "4"), ("half", "lower")]));
        world.put(
            BlockPos::new(0, 1, 0),
            state_with(crop, &[("age", "4"), ("half", "upper")]),
        );
    } else {
        world.put(at, st(crop));
    }
    let id = world.add_mob(mob, Vec3::new(0.5, 0.0, 0.5));
    drops(&mut world);
    (world, id)
}

#[test]
fn a_ravager_tramples_crops() {
    let at = BlockPos::new(0, 0, 0);
    for crop in CROPS {
        let (mut world, ravager) = crop_world(crop, "minecraft:ravager", true);
        pass(&mut world, ravager);
        assert_eq!(world.state(at), st("minecraft:air"), "{crop}");
        assert!(
            drops(&mut world).contains(&(at, Some(ravager))),
            "{crop} drops"
        );
        // Without the rule, and for any other mob, the crop stays.
        for (mob, griefing) in [("minecraft:ravager", false), ("minecraft:pig", true)] {
            let (mut world, id) = crop_world(crop, mob, griefing);
            pass(&mut world, id);
            assert_ne!(world.state(at), st("minecraft:air"), "{crop} {mob}");
            assert!(drops(&mut world).is_empty(), "{crop} {mob}");
        }
    }
}

#[test]
fn the_change_block_hook_guards_the_trampled_crop() {
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, Call};

    let at = BlockPos::new(0, 0, 0);
    let (mut world, ravager) = crop_world("minecraft:wheat", "minecraft:ravager", true);
    let hooks = hooked(&mut world);
    hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
    pass(&mut world, ravager);
    assert_eq!(world.state(at), st("minecraft:wheat"));
    // Without the rule the event starts cancelled and still fires.
    let (mut world, ravager) = crop_world("minecraft:wheat", "minecraft:ravager", false);
    let hooks = hooked(&mut world);
    pass(&mut world, ravager);
    let calls = hooks.calls_of(HookId::EntityChangeBlock);
    assert!(
        matches!(
            calls.first(),
            Some(Call::EntityChangeBlock(_, event)) if event.cancelled && event.entity == ravager
        ),
        "{calls:?}"
    );
    // The pitcher crop only reads the rule.
    let (mut world, ravager) = crop_world("minecraft:pitcher_crop", "minecraft:ravager", true);
    let hooks = hooked(&mut world);
    hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
    pass(&mut world, ravager);
    assert_eq!(world.state(at), st("minecraft:air"));
    assert!(hooks.calls_of(HookId::EntityChangeBlock).is_empty());
}

fn has_effect(world: &MemoryWorld, id: i32, name: &str) -> Option<i32> {
    let effect = u32::from(plank_data::effects::mob_effect_id(name).unwrap());
    match &world.context_ref().entities.get(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.living.effects.get(effect).map(|e| e.duration),
        _ => None,
    }
}

#[test]
fn an_open_eyeblossom_poisons_a_bee_once() {
    let touched = |flower: &str, mob: &str, difficulty: i32| {
        let mut world = MemoryWorld::new();
        let mut environment = world.context_ref().environment;
        environment.difficulty = difficulty;
        world.set_environment(environment);
        world.put(BlockPos::new(0, 0, 0), st(flower));
        let id = world.add_mob(mob, Vec3::new(0.5, 0.0, 0.5));
        pass(&mut world, id);
        (world, id)
    };
    let (world, bee) = touched("minecraft:open_eyeblossom", "minecraft:bee", 2);
    assert_eq!(has_effect(&world, bee, "minecraft:poison"), Some(25));
    for (flower, mob, difficulty) in [
        ("minecraft:open_eyeblossom", "minecraft:bee", 0),
        ("minecraft:closed_eyeblossom", "minecraft:bee", 2),
        ("minecraft:open_eyeblossom", "minecraft:pig", 2),
    ] {
        let (world, id) = touched(flower, mob, difficulty);
        assert_eq!(
            has_effect(&world, id, "minecraft:poison"),
            None,
            "{flower} {mob} {difficulty}"
        );
    }
    // An active poison is left alone, not refreshed.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:open_eyeblossom"));
    let bee = world.add_mob("minecraft:bee", Vec3::new(0.5, 0.0, 0.5));
    let poison = u32::from(plank_data::effects::mob_effect_id("minecraft:poison").unwrap());
    crate::entity::mob::living::give_effect(
        &mut world,
        bee,
        crate::living::effects::MobEffectInstance::new(poison, 10, 0),
    );
    pass(&mut world, bee);
    assert_eq!(has_effect(&world, bee, "minecraft:poison"), Some(10));
}

#[test]
fn a_wither_rose_withers_a_stored_mob() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:wither_rose"));
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 0.0, 0.5));
    pass(&mut world, cow);
    assert_eq!(has_effect(&world, cow, "minecraft:wither"), Some(40));
}

/// `WitherRoseBlock.entityInside` spares what is invulnerable to wither damage: the
/// `Invulnerable` flag, the invulnerability after a hurt and a digging or emerging warden.
#[test]
fn a_wither_rose_spares_the_invulnerable() {
    use crate::entity::mob::kinds::warden::{WardenPose, data_mut};

    let touched = |mob: &str, edit: &dyn Fn(&mut crate::entity::Entity)| {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), st("minecraft:wither_rose"));
        let id = world.add_mob(mob, Vec3::new(0.5, 0.0, 0.5));
        edit(world.context().entities.get_mut(id).unwrap());
        pass(&mut world, id);
        has_effect(&world, id, "minecraft:wither")
    };
    let cow = "minecraft:cow";
    assert_eq!(touched(cow, &|e| e.base.invulnerable = true), None);
    assert_eq!(touched(cow, &|e| e.base.invulnerable_time = 10), None);
    for pose in [WardenPose::Digging, WardenPose::Emerging] {
        let posed = touched("minecraft:warden", &|e| {
            let crate::entity::EntityKind::Mob(mob) = &mut e.kind else {
                panic!("a mob");
            };
            data_mut(mob).unwrap().pose = pose;
        });
        assert_eq!(posed, None, "{pose:?}");
    }
    assert_eq!(touched("minecraft:warden", &|_| {}), Some(40));
}

#[test]
fn a_falling_block_destroys_frogspawn() {
    let at = BlockPos::new(0, 0, 0);
    let spawn = st("minecraft:frogspawn");
    let run = |name: &str| {
        let mut host = world_with(spawn);
        host.world
            .put(BlockPos::new(0, -1, 0), st("minecraft:water"));
        let mut body = item_at(&mut host, Vec3::new(0.5, 0.0, 0.5));
        body.type_id = type_id(name);
        tick(&mut host, &mut body);
        host.world
    };
    let mut world = run("minecraft:falling_block");
    assert_eq!(world.state(at), st("minecraft:air"));
    let events: Vec<_> = world.context().events.drain().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            crate::world::events::WorldEvent::LevelEvent { event: 2001, pos, data, .. }
                if *pos == at && *data == i32::from(spawn)
        )),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, crate::world::events::WorldEvent::DropResources { .. }))
    );
    for name in ["minecraft:item", "minecraft:pig"] {
        assert_eq!(run(name).state(at), spawn, "{name}");
    }
}

#[test]
fn a_boat_breaks_a_lily_pad() {
    use crate::hooks::HookId;
    use crate::hooks::recording::Answer;

    let at = BlockPos::new(0, 0, 0);
    let pad = st("minecraft:lily_pad");
    let mut host = world_with(pad);
    let mut boat = boat_at(&mut host, Vec3::new(0.5, 0.0, 0.5));
    tick(&mut host, &mut boat);
    assert_eq!(host.world.state(at), st("minecraft:air"));
    assert_eq!(drops(&mut host.world), [(at, Some(boat.entity.id()))]);
    // Other entities leave it.
    let mut host = world_with(pad);
    let mut item = item_at(&mut host, Vec3::new(0.5, 0.0, 0.5));
    tick(&mut host, &mut item);
    for mob in ["minecraft:pig", "minecraft:ravager"] {
        let id = host.world.add_mob(mob, Vec3::new(0.5, 0.0, 0.5));
        pass(&mut host.world, id);
    }
    assert_eq!(host.world.state(at), pad);
    assert!(drops(&mut host.world).is_empty());
    // A plugin cancels the change.
    let mut host = world_with(pad);
    hooked(&mut host.world).answer(HookId::EntityChangeBlock, Answer::Cancel);
    let mut boat = boat_at(&mut host, Vec3::new(0.5, 0.0, 0.5));
    tick(&mut host, &mut boat);
    assert_eq!(host.world.state(at), pad);
}

/// `mayInteract` of a player: outside the border a burning one neither melts powder snow
/// nor lowers a cauldron.
#[test]
fn a_burning_player_outside_the_border_changes_no_block() {
    let cauldron = state_with("minecraft:water_cauldron", &[("level", "3")]);
    for block in [state_with("minecraft:powder_snow", &[]), cauldron] {
        let mut host = world_with(block);
        let mut border = crate::world::WorldBorder::new();
        let _ = border.set_center(100.0, 0.0);
        let _ = border.set_size(16.0);
        host.world.set_border(border);
        let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
        body.remaining_fire_ticks = 100;
        tick(&mut host, &mut body);
        assert_eq!(host.world.state(BlockPos::new(0, 0, 0)), block);
    }
}
