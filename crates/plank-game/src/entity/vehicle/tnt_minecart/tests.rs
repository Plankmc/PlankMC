//! TNT minecart tests (M11d MH): priming, the fuse countdown to the explosion, the TNT rule
//! and the activator.

use plank_types::Vec3;

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::world::memory::MemoryWorld;

fn cart(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
    minecart::spawn(world, MinecartKind::Tnt, pos, motion).expect("a TNT cart")
}

#[test]
fn prime_sets_the_fuse_event_and_sound() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
    assert!(!is_primed(&world, id));
    prime(&mut world, id);
    assert_eq!(fuse(&world, id), PRIME_TICKS);
    assert!(is_primed(&world, id));
    let events = world.context_ref().events.entities.events().to_vec();
    let primed = events.iter().any(|event| match event {
        EntityEvent::EntityEvent {
            id: event_id,
            event,
        } => *event_id == id && *event == 70,
        _ => false,
    });
    assert!(primed, "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, EntityEvent::Sound { .. })),
        "{events:?}"
    );
}

#[test]
fn the_fuse_burns_down_and_explodes() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    prime(&mut world, id);
    for _ in 0..PRIME_TICKS {
        world.step(1);
        assert!(world.context_ref().entities.get(id).is_some());
    }
    world.step(1);
    assert!(world.context_ref().entities.get(id).is_none());
}

#[test]
fn the_tnt_rule_gates_priming() {
    let mut world = MemoryWorld::new();
    world.context().rules.tnt_explodes = false;
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    prime(&mut world, id);
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
}

#[test]
fn the_activator_primes_it() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    activate(&mut world, id, false);
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
    activate(&mut world, id, true);
    assert_eq!(fuse(&world, id), PRIME_TICKS);
    // A second activation keeps the running fuse.
    world.step(3);
    activate(&mut world, id, true);
    assert_eq!(fuse(&world, id), PRIME_TICKS - 3);
}

#[test]
fn an_explosion_removes_the_cart() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    for x in 0..6 {
        for z in 0..3 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    let id = cart(
        &mut world,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.5, 0.0, 0.0),
    );
    explode(&mut world, id, 0.25);
    assert!(world.context_ref().entities.get(id).is_none());
}

/// A fire source primes the cart instead of destroying it: the fuse is the entity random's
/// `nextInt(20) + nextInt(20)`, and the blast's source is kept (an explosion, not the fire:
/// `MinecartTNT.primeFuse`).
#[test]
fn fire_primes_instead_of_dropping() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    let fire = crate::living::damage::DamageSource::of("minecraft:on_fire");
    assert!(crate::entity::vehicle::tick::hurt(
        &mut world, id, &fire, 1.0, false
    ));
    assert!(
        world.context_ref().entities.get(id).is_some(),
        "primed, not dropped"
    );
    let fuse = fuse(&world, id);
    assert!((0..=38).contains(&fuse), "{fuse}");
    let source = ignition(&world, id);
    assert_eq!(
        source.as_ref().map(|s| s.kind.as_str()),
        Some("minecraft:explosion")
    );
}

/// A plain hit past 40 damage with no speed destroys the cart normally (it leaves the level
/// and drops its item).
#[test]
fn a_plain_hit_above_forty_drops_it() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    let hit = crate::living::damage::DamageSource::of("minecraft:player_attack");
    assert!(crate::entity::vehicle::tick::hurt(
        &mut world, id, &hit, 5.0, false
    ));
    assert!(world.context_ref().entities.get(id).is_none());
    assert!(fuse(&world, id) == DEFAULT_FUSE, "nothing to prime");
}

/// At the speed threshold a non-igniting source still primes the cart: the threshold is the
/// float 0.01 widened, the priming happens before the two twenty-bound fuse draws, and the
/// draws are summed in order from the entity random.
#[test]
fn destroy_primes_at_the_speed_threshold() {
    use crate::util::java_random::JavaRandom;
    let mut world = MemoryWorld::new();
    let id = cart(
        &mut world,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.1, 0.0, 0.0),
    );
    let mut expected = JavaRandom::new(4242).with_float_double();
    let wanted = expected.next_int(20) + expected.next_int(20);
    world.context().entity_random = JavaRandom::new(4242).with_float_double();
    let plain = crate::living::damage::DamageSource::of("minecraft:player_attack");
    destroy(&mut world, id, &plain);
    assert!(
        world.context_ref().entities.get(id).is_some(),
        "primed, not destroyed"
    );
    assert_eq!(fuse(&world, id), wanted);
}

/// Below the threshold a non-igniting source destroys the cart normally.
#[test]
fn destroy_below_the_threshold_removes_the_cart() {
    let mut world = MemoryWorld::new();
    let id = cart(
        &mut world,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.09, 0.0, 0.0),
    );
    let plain = crate::living::damage::DamageSource::of("minecraft:player_attack");
    destroy(&mut world, id, &plain);
    assert!(world.context_ref().entities.get(id).is_none());
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
}

/// Adds an arrow projectile with `fire_ticks` fire ticks and `motion`.
fn arrow(world: &mut MemoryWorld, motion: Vec3, fire_ticks: i32) -> i32 {
    let projectile =
        crate::entity::projectile::Projectile::for_type("minecraft:arrow").expect("an arrow");
    let id = world.context().entity_ids.next();
    let type_id = plank_data::entities::entity_type_id("minecraft:arrow").expect("the arrow type");
    let mut base = crate::entity::EntityBase::new(
        id,
        u128::from(id.cast_unsigned()),
        i32::from(type_id),
        Vec3::new(0.5, 64.5, 0.5),
        0.5,
        0.5,
    );
    base.motion = motion;
    base.remaining_fire_ticks = fire_ticks;
    world.context().entities.add(crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::Projectile(Box::new(projectile)),
    });
    id
}

fn arrow_source(arrow: i32) -> crate::living::damage::DamageSource {
    crate::living::damage::DamageSource {
        kind: "minecraft:arrow".to_owned(),
        direct: Some(crate::entity::EntityRef::Stored(arrow)),
        causing: None,
        position: None,
    }
}

#[test]
fn a_flaming_arrow_explodes_it_at_once() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    let arrow = arrow(&mut world, Vec3::new(0.5, 0.0, 0.0), 100);
    on_hurt(&mut world, id, &arrow_source(arrow));
    assert!(world.context_ref().entities.get(id).is_none());
}

#[test]
fn a_cold_arrow_only_hurts_it() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    let arrow = arrow(&mut world, Vec3::new(0.5, 0.0, 0.0), 0);
    on_hurt(&mut world, id, &arrow_source(arrow));
    assert!(world.context_ref().entities.get(id).is_some());
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
}

// A primed cart spares the track (`getBlockExplosionResistance`, `shouldBlockExplode`).

fn block_state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).expect("a block")
}

const TRACK: std::ops::RangeInclusive<i32> = -2..=2;

/// A stone floor, `rail` along x on it, glass beside the middle rail and a TNT cart in it.
fn on_a_track(rail: u16) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    for x in -3..=3 {
        for z in -2..=2 {
            world.put(plank_types::BlockPos::new(x, 63, z), block_state("stone"));
        }
    }
    for x in TRACK {
        world.put(plank_types::BlockPos::new(x, 64, 0), rail);
    }
    for z in [-1, 1] {
        world.put(plank_types::BlockPos::new(0, 64, z), block_state("glass"));
    }
    let id = cart(&mut world, Vec3::new(0.5, 64.0625, 0.5), Vec3::ZERO);
    (world, id)
}

fn name_at(world: &MemoryWorld, x: i32, y: i32, z: i32) -> &'static str {
    crate::blocks::families::state::name(world.state(plank_types::BlockPos::new(x, y, z)))
}

fn assert_track_spared(world: &MemoryWorld, rail: &str) {
    for x in TRACK {
        assert_eq!(name_at(world, x, 64, 0), rail, "rail at {x}");
        assert_eq!(name_at(world, x, 63, 0), "minecraft:stone", "under {x}");
    }
    for z in [-1, 1] {
        assert_eq!(name_at(world, 0, 64, z), "minecraft:air", "glass at {z}");
    }
}

#[test]
fn a_primed_cart_spares_rails_and_what_is_under_them() {
    for rail in ["rail", "powered_rail", "detector_rail", "activator_rail"] {
        let (mut world, id) = on_a_track(block_state(rail));
        prime(&mut world, id);
        explode(&mut world, id, 0.0);
        assert!(world.context_ref().entities.get(id).is_none());
        assert_track_spared(&world, &format!("minecraft:{rail}"));
    }
}

#[test]
fn the_fuse_of_a_cart_on_a_track_spares_it() {
    let (mut world, id) = on_a_track(block_state("rail"));
    prime(&mut world, id);
    world.step(u32::try_from(PRIME_TICKS).unwrap() + 1);
    assert!(world.context_ref().entities.get(id).is_none());
    assert_track_spared(&world, "minecraft:rail");
}

#[test]
fn an_unprimed_cart_breaks_the_track() {
    let (mut world, id) = on_a_track(block_state("rail"));
    explode(&mut world, id, 0.0);
    for x in -1..=1 {
        assert_eq!(name_at(&world, x, 64, 0), "minecraft:air", "rail at {x}");
    }
    assert_eq!(name_at(&world, 0, 63, 0), "minecraft:air");
}

/// The water of a waterlogged rail costs a primed cart's rays nothing either.
#[test]
fn a_waterlogged_rail_does_not_stop_a_primed_cart() {
    let waterlogged = plank_data::blocks::block("minecraft:rail")
        .expect("rail")
        .state_with(&[("waterlogged", "true")])
        .expect("a waterlogged rail");
    let (mut world, id) = on_a_track(waterlogged);
    prime(&mut world, id);
    explode(&mut world, id, 0.0);
    assert_track_spared(&world, "minecraft:rail");
    assert_eq!(
        world.state(plank_types::BlockPos::new(0, 64, 0)),
        waterlogged
    );
    // Unprimed, the water stops every ray in the first cell.
    let (mut world, id) = on_a_track(waterlogged);
    explode(&mut world, id, 0.0);
    assert_eq!(name_at(&world, 0, 64, 1), "minecraft:glass");
}

/// `MinecartTNT.primeFuse`: whatever hit lit the cart, its blast is an explosion with the
/// cart as the direct entity and the hitter as the cause, never the hit itself (a cart lit
/// by its own burning is no `on_fire`, one lit by a player's blow no `player_attack`).
#[test]
fn a_cart_lit_by_a_hit_blows_up_as_an_explosion_of_its_own() {
    let hitter = crate::entity::EntityRef::Player(1000);
    for (hit, causing, kind) in [
        ("minecraft:on_fire", None, "minecraft:explosion"),
        ("minecraft:in_fire", None, "minecraft:explosion"),
        ("minecraft:explosion", None, "minecraft:explosion"),
        (
            "minecraft:player_attack",
            Some(hitter),
            "minecraft:player_explosion",
        ),
    ] {
        let mut world = MemoryWorld::new();
        // Fast enough that a blow lights it too.
        let id = cart(
            &mut world,
            Vec3::new(0.5, 64.0, 0.5),
            Vec3::new(0.2, 0.0, 0.0),
        );
        let source = DamageSource {
            causing,
            direct: causing,
            ..DamageSource::of(hit)
        };
        destroy(&mut world, id, &source);
        let lit = ignition(&world, id).expect("lit");
        let cart = Some(crate::entity::EntityRef::Stored(id));
        assert_eq!(
            (lit.kind.as_str(), lit.direct, lit.causing),
            (kind, cart, causing),
            "lit by {hit}"
        );
    }
}
