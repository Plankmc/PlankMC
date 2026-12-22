//! A mob's charge with an iron spear (base damage 3, multiplier 0.95; conditions at a fifth
//! of a player's speeds), run through the mob's tick: a zombie with `NoAI` at x 0.5 looking
//! east at a victim on its line.

#![allow(clippy::unwrap_used, reason = "tests")]

use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use crate::entity::data::DataValue;
use crate::entity::events::EntityEvent;
use crate::entity::mob::Mob;
use crate::entity::{EntityKind, EntityRef, mount};
use crate::interaction::place_context::Hand;
use crate::living::damage::DamageSource;
use crate::loot::tests::tool;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const Y: f64 = 64.0;

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// A `NoAI` mob of type `name` at (`x`, y, 0.5), facing east.
fn still(world: &mut MemoryWorld, name: &str, x: f64) -> i32 {
    let id = world.add_mob(name, Vec3::new(x, Y, 0.5));
    let base = &mut world.context().entities.get_mut(id).unwrap().base;
    base.yaw = -90.0;
    base.pitch = 0.0;
    base.no_gravity = true;
    let record = mob(world, id);
    record.mob.no_ai = true;
    record.mob.body.head_yaw = -90.0;
    record.mob.body.body_yaw = -90.0;
    id
}

/// A zombie holding an iron spear it has used for 20 ticks, in an empty normal world.
fn charging_zombie() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world.context().environment.difficulty = 2;
    let zombie = still(&mut world, "minecraft:zombie", 0.5);
    let spear = tool("minecraft:iron_spear", &[]);
    let record = mob(&mut world, zombie);
    record
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, spear.clone());
    record
        .living
        .use_state
        .start(Hand::Main, spear, 72_000 - 20);
    record.living.use_state.remaining = 72_000 - 20;
    (world, zombie)
}

/// Gives the entity `id` a known speed of `per_tick` blocks east.
fn moving(world: &mut MemoryWorld, id: i32, per_tick: f64) {
    let base = &mut world.context().entities.get_mut(id).unwrap().base;
    base.compute_speed();
    base.pos.x += per_tick;
    base.compute_speed();
    base.pos.x -= per_tick;
}

fn tick(world: &mut MemoryWorld, id: i32) {
    let mut players = std::mem::take(world.memory_players_mut());
    crate::entity::mob::tick::tick(world, &mut players, id);
    *world.memory_players_mut() = players;
}

fn health(world: &MemoryWorld, id: i32) -> f32 {
    world.living(id).unwrap().health
}

fn events_of(world: &mut MemoryWorld, id: i32) -> Vec<i8> {
    world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|event| match event {
            EntityEvent::EntityEvent { id: of, event } if of == id => Some(event),
            _ => None,
        })
        .collect()
}

/// At 6 blocks a second a zombie deals 3 + floor(6 x 0.95) and sends event 2; standing it
/// deals nothing; at 2 blocks a second, under a player's 4.6 but over a mob's fifth of it,
/// it still hits.
#[test]
fn a_charging_zombie_damages_a_player() {
    for (per_tick, lost) in [(0.0, 0.0), (0.1, 4.0), (0.3, 8.0)] {
        let (mut world, zombie) = charging_zombie();
        world.add_player(PlayerFacts::standing(1000, Vec3::new(2.5, Y, 0.5)));
        moving(&mut world, zombie, per_tick);
        tick(&mut world, zombie);
        let taken = 20.0 - health(&world, 1000);
        assert!((taken - lost).abs() < 1e-4, "{per_tick}: {taken}");
        let events = events_of(&mut world, zombie);
        assert_eq!(events.contains(&2), lost > 0.0, "{per_tick}: {events:?}");
    }
}

/// The reach is halved for a mob (`mob_factor`): a player a player's spear would reach is
/// out of a zombie's.
#[test]
fn a_zombie_has_half_the_reach() {
    let (mut world, zombie) = charging_zombie();
    world.add_player(PlayerFacts::standing(1000, Vec3::new(4.0, Y, 0.5)));
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    assert!((health(&world, 1000) - 20.0).abs() < 1e-4);
}

/// A fast charge takes a rider off its mount; a mob is hit like a player.
#[test]
fn a_fast_charge_dismounts_a_mob_rider() {
    let (mut world, zombie) = charging_zombie();
    let pig = still(&mut world, "minecraft:pig", 2.5);
    let rider = still(&mut world, "minecraft:skeleton", 2.5);
    assert!(mount::mount(&mut world, rider, pig));
    moving(&mut world, zombie, 0.8);
    tick(&mut world, zombie);
    let base = &world.context().entities.get(rider).unwrap().base;
    assert_eq!(base.vehicle, None);
    let remembered = mob(&mut world, zombie).living.last_hurt_mob;
    assert!(
        matches!(remembered, Some((EntityRef::Stored(_), _))),
        "{remembered:?}"
    );
}

/// The contacts are the use's: a second tick of the same use does not stab again within
/// the cooldown, a new use does.
#[test]
fn a_mob_remembers_its_contacts_for_one_use() {
    let (mut world, zombie) = charging_zombie();
    let victim = still(&mut world, "minecraft:skeleton", 2.5);
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    let hurt = mob(&mut world, victim).living.health;
    assert!(hurt < 20.0);
    mob(&mut world, victim).living.damage_cooldown = 0;
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    assert!((mob(&mut world, victim).living.health - hurt).abs() < 1e-4);
    let record = mob(&mut world, zombie);
    record.living.use_state.stop();
    record
        .living
        .use_state
        .start(Hand::Main, tool("minecraft:iron_spear", &[]), 72_000 - 20);
    mob(&mut world, victim).living.damage_cooldown = 0;
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    assert!(mob(&mut world, victim).living.health < hurt);
}

/// `LivingEntity.die` calls `stopUsingItem`: a killed zombie lowers its spear, sends the
/// flag, and a player walking into it during the death animation is not stabbed.
#[test]
fn a_dead_zombie_does_not_stab() {
    let (mut world, zombie) = charging_zombie();
    tick(&mut world, zombie);
    let slot = 8;
    let data = |world: &MemoryWorld| {
        let base = &world.context_ref().entities.get(zombie).unwrap().base;
        base.data.get(slot).cloned()
    };
    assert_eq!(data(&world), Some(DataValue::Byte(1)));
    crate::entity::mob::death::die(
        &mut world,
        zombie,
        &DamageSource::of("minecraft:generic_kill"),
    );
    mob(&mut world, zombie).living.health = 0.0;
    assert!(!mob(&mut world, zombie).living.use_state.is_using());
    assert_eq!(data(&world), Some(DataValue::Byte(0)));
    // The player walks west, into the corpse, faster than a mob's thresholds.
    let mut walker = PlayerFacts::standing(1000, Vec3::new(2.5, Y, 0.5));
    walker.known_movement = Vec3::new(-0.215, 0.0, 0.0);
    world.add_player(walker);
    for _ in 0..30 {
        if world.context_ref().entities.get(zombie).is_none() {
            break;
        }
        tick(&mut world, zombie);
        assert!((health(&world, 1000) - 20.0).abs() < 1e-4);
    }
}

/// Both pushes of `stabAttack` move the target: 0.4, then half the attack knockback, along
/// the mob's yaw (east), each halving what the victim already had.
#[test]
fn a_mob_charge_pushes_twice() {
    let (mut world, zombie) = charging_zombie();
    let victim = still(&mut world, "minecraft:skeleton", 2.5);
    mob(&mut world, zombie)
        .living
        .attributes
        .set_base(crate::attribute::definitions::names::ATTACK_KNOCKBACK, 1.0);
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    let motion = world
        .context_ref()
        .entities
        .get(victim)
        .unwrap()
        .base
        .motion;
    assert!((motion.x - (0.4 / 2.0 + 0.5)).abs() < 1e-6, "{motion:?}");
    assert!(motion.z.abs() < 1e-6, "{motion:?}");
}

/// A mob's spear does not wear (`hurtEnemy` alone).
#[test]
fn a_mobs_spear_does_not_wear() {
    let (mut world, zombie) = charging_zombie();
    let victim = still(&mut world, "minecraft:skeleton", 2.5);
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    assert!(mob(&mut world, victim).living.health < 20.0);
    let record = mob(&mut world, zombie);
    let spear = record.mob.equipment.get(EquipmentSlot::Mainhand);
    assert_eq!(spear.damage(), 0);
}

/// A dying mob is not alive: the charge goes through it.
#[test]
fn a_corpse_is_no_target() {
    let (mut world, zombie) = charging_zombie();
    let victim = still(&mut world, "minecraft:skeleton", 2.5);
    mob(&mut world, victim).living.health = 0.0;
    moving(&mut world, zombie, 0.3);
    tick(&mut world, zombie);
    let events = events_of(&mut world, zombie);
    assert!(!events.contains(&2), "{events:?}");
    assert_eq!(mob(&mut world, zombie).living.last_hurt_mob, None);
}

/// `cannot_be_dismounted_by_item_usage` holds only the interaction entity: the stab leaves
/// one on its vehicle and takes a zombie off.
#[test]
fn a_tagged_rider_is_not_dismounted() {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    let pig = still(&mut world, "minecraft:pig", 2.5);
    let rider = still(&mut world, "minecraft:zombie", 2.5);
    assert!(mount::mount(&mut world, rider, pig));
    let target = EntityRef::Stored(rider);
    assert!(crate::combat::spear::can_be_dismounted(&world, target));
    let interaction = crate::entity::types::type_id("minecraft:interaction").unwrap();
    world
        .context()
        .entities
        .get_mut(rider)
        .unwrap()
        .base
        .type_id = interaction;
    assert!(!crate::combat::spear::can_be_dismounted(&world, target));
}

/// A piglin's raised spear is seen: the using-item flag follows its use state.
#[test]
fn a_piglin_sends_the_using_item_flag() {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    let piglin = still(&mut world, "minecraft:piglin", 0.5);
    let spear = tool("minecraft:golden_spear", &[]);
    let record = mob(&mut world, piglin);
    record
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, spear.clone());
    record.living.use_state.start(Hand::Main, spear, 72_000);
    tick(&mut world, piglin);
    let data = &world.context_ref().entities.get(piglin).unwrap().base.data;
    assert_eq!(data.get(8), Some(&DataValue::Byte(1)));
}
