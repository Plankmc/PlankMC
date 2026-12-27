//! The harm of an effect's tick on a stored mob is a whole hurt: its sounds, and at zero
//! health its death, as for any other damage.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::Mob;
use super::living::{give_effect, hurt_stored};
use super::species::Species;
use super::tick::base_tick;
use crate::entity::events::{DeathLine, EntityEvent};
use crate::entity::{EntityKind, EntityRef};
use crate::living::damage::DamageSource;
use crate::living::effects::MobEffectInstance;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

/// A stone floor and one mob of type `name` on it, the level's randoms seeded.
fn world_with(name: &str) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.seed_randoms(3, 4, 5);
    let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
    let _ = world.context().events.entities.take();
    (world, id)
}

fn with_mob(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut Mob)) {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => f(mob),
        _ => unreachable!(),
    }
}

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn set_health(world: &mut MemoryWorld, id: i32, health: f32) {
    with_mob(world, id, |mob| mob.living.health = health);
}

fn give(world: &mut MemoryWorld, id: i32, name: &str, duration: i32) {
    let effect = u32::from(plank_data::effects::mob_effect_id(name).unwrap());
    assert!(give_effect(
        world,
        id,
        MobEffectInstance::new(effect, duration, 0)
    ));
}

fn run(world: &mut MemoryWorld, id: i32, ticks: u32) {
    for _ in 0..ticks {
        let _ = base_tick(world, id);
    }
}

fn items(world: &MemoryWorld) -> Vec<&'static str> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.stack().item().name()),
            _ => None,
        })
        .collect()
}

fn orbs(world: &MemoryWorld) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| matches!(entity.kind, EntityKind::ExperienceOrb(_)))
        .count()
}

fn sounds(world: &MemoryWorld) -> Vec<u32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

/// The sounds a `generic` hurt of `amount` makes on a fresh mob of this type.
fn sounds_of_a_hurt(name: &str, amount: f32) -> Vec<u32> {
    let (mut world, id) = world_with(name);
    hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:generic"),
        amount,
    );
    sounds(&world)
}

/// The mob died: marked dead, entity event 3 queued and the death sound of its type played.
fn assert_died(world: &MemoryWorld, id: i32, name: &str) {
    assert!(mob(world, id).living.dead, "{name}: not dead");
    let death =
        world.context_ref().events.entities.events().iter().any(
            |event| matches!(event, EntityEvent::EntityEvent { id: of, event: 3 } if *of == id),
        );
    assert!(death, "{name}: no death event");
    let expected = sounds_of_a_hurt(name, 1000.0);
    assert!(!expected.is_empty(), "{name}: no death sound to expect");
    let played = sounds(world);
    assert!(
        expected.iter().all(|sound| played.contains(sound)),
        "{name}: {played:?} lacks {expected:?}"
    );
}

/// A mob of type `name` with half a heart left takes one tick of the wither effect.
fn withered(name: &str, prepare: impl FnOnce(&mut Mob)) -> (MemoryWorld, i32) {
    let (mut world, id) = world_with(name);
    with_mob(&mut world, id, prepare);
    set_health(&mut world, id, 1.0);
    give(&mut world, id, "minecraft:wither", 200);
    run(&mut world, id, 1);
    (world, id)
}

#[test]
fn a_withered_cow_leaves_its_drops_and_no_experience() {
    let (world, id) = withered("cow", |_| {});
    assert_died(&world, id, "cow");
    assert!(
        items(&world).contains(&"minecraft:beef"),
        "{:?}",
        items(&world)
    );
    assert_eq!(orbs(&world), 0);
}

#[test]
fn a_withered_zombie_drops_its_armor() {
    let (world, id) = withered("zombie", |mob| {
        let helmet = ItemStack::of(ItemId::from_name("minecraft:iron_helmet").unwrap(), 1);
        mob.mob.equipment.set(EquipmentSlot::Head, helmet);
        mob.mob.drop_chances.set(EquipmentSlot::Head, 2.0);
    });
    assert_died(&world, id, "zombie");
    assert!(
        items(&world).contains(&"minecraft:iron_helmet"),
        "{:?}",
        items(&world)
    );
}

#[test]
fn a_withered_slime_dies() {
    let (world, id) = withered("slime", |_| {});
    assert_died(&world, id, "slime");
}

#[test]
fn the_owner_of_a_withered_pet_is_told() {
    let (world, id) = withered("wolf", |mob| {
        let Species::Wolf(data) = &mut mob.species else {
            unreachable!()
        };
        data.tame.tame = true;
        data.tame.owner = Some(42);
    });
    assert_died(&world, id, "wolf");
    let told = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .any(|event| matches!(event, EntityEvent::PetDied { owner: 42, .. }));
    assert!(told);
}

#[test]
fn a_withered_villager_is_reported_and_dies() {
    let (world, id) = withered("villager", |_| {});
    assert_died(&world, id, "villager");
    let reported = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .any(|event| {
            matches!(
                event,
                EntityEvent::MobDied {
                    line: DeathLine::Villager,
                    ..
                }
            )
        });
    assert!(reported);
}

#[test]
fn a_withered_raider_leaves_its_raid() {
    use crate::village::raid::{RaidData, RaidStatus};
    use crate::village::raid_store::RaidsStore;

    let (mut world, id) = world_with("pillager");
    let mut raid = RaidData::create(2, BlockPos::new(0, 64, 0), 2);
    raid.status = RaidStatus::Ongoing;
    let mut store = RaidsStore::new();
    store.put(raid);
    world.set_raids(store);
    let uuid = world.context().entities.get(id).unwrap().base.uuid;
    world
        .context()
        .raids
        .entry(2, || 1)
        .membership_mut()
        .join_in_wave(uuid, 1, false);
    set_health(&mut world, id, 1.0);
    give(&mut world, id, "minecraft:wither", 200);
    run(&mut world, id, 1);
    assert_died(&world, id, "pillager");
    assert_eq!(world.context_ref().raids.raider_raid(uuid), None);
}

/// A player's recent hit gives him the kill: experience and the kill credit.
#[test]
fn a_player_who_hit_a_mob_gets_the_kill_of_its_wither() {
    let (mut world, id) = world_with("cow");
    world.add_player(PlayerFacts::standing(7, Vec3::new(2.5, 64.0, 0.5)));
    let mut hit = DamageSource::of("minecraft:player_attack");
    hit.direct = Some(EntityRef::Player(7));
    hit.causing = Some(EntityRef::Player(7));
    assert!(hurt_stored(&mut world, id, &hit, 1.0).hurt);
    set_health(&mut world, id, 1.0);
    give(&mut world, id, "minecraft:wither", 200);
    // The first turn falls into the hit's cooldown; the next one, forty ticks on, kills.
    run(&mut world, id, 41);
    assert_died(&world, id, "cow");
    assert!(orbs(&world) > 0);
    let credited = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .any(|event| matches!(event, EntityEvent::PlayerKilledEntity { player: 7, .. }));
    assert!(credited);
}

#[test]
fn a_withered_mob_that_lives_cries_out() {
    let (mut world, id) = world_with("cow");
    give(&mut world, id, "minecraft:wither", 200);
    run(&mut world, id, 1);
    assert!(!mob(&world, id).living.dead);
    let expected = sounds_of_a_hurt("cow", 1.0);
    assert!(!expected.is_empty());
    let played = sounds(&world);
    assert!(
        expected.iter().all(|sound| played.contains(sound)),
        "{played:?} lacks {expected:?}"
    );
}

#[test]
fn poison_cries_out_and_stops_at_one() {
    let (mut world, id) = world_with("cow");
    set_health(&mut world, id, 3.0);
    give(&mut world, id, "minecraft:poison", 200);
    run(&mut world, id, 150);
    assert!(!mob(&world, id).living.dead);
    assert!((mob(&world, id).living.health - 1.0).abs() < f32::EPSILON);
    let expected = sounds_of_a_hurt("cow", 1.0);
    let played = sounds(&world);
    assert_eq!(
        played
            .iter()
            .filter(|&sound| expected.contains(sound))
            .count(),
        2 * expected.len(),
        "two hurts: {played:?}"
    );
}

/// Instant damage given as an effect acts in the effect's tick and kills the same way.
#[test]
fn a_mob_killed_by_instant_damage_leaves_its_drops() {
    let (mut world, id) = world_with("cow");
    set_health(&mut world, id, 1.0);
    give(&mut world, id, "minecraft:instant_damage", 1);
    run(&mut world, id, 1);
    assert_died(&world, id, "cow");
    assert!(items(&world).contains(&"minecraft:beef"));
}
