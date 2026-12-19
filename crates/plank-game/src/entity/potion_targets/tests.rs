//! Splash potions and clouds on mobs: Java's `HashMap` order, the poison of a lingering cloud
//! on a cow, the undead hurt by healing.

#![allow(clippy::unwrap_used, reason = "test data")]

use std::sync::Arc;

use plank_items::components::potion::PotionContents;
use plank_items::registry::Ref;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::mob::spawn;
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, add_fresh_entity, cloud};
use crate::world::memory::MemoryWorld;

fn lingering(potion: &str) -> ItemStack {
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:lingering_potion").unwrap(), 1);
    stack.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(PotionContents {
            potion: Some(Ref::from_name(potion).unwrap()),
            ..PotionContents::default()
        })),
    );
    stack
}

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

fn add_mob(world: &mut MemoryWorld, name: &str) -> i32 {
    let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
    let mut entity = spawn::create(world, type_id, Vec3::new(0.5, 64.0, 0.5));
    spawn::sync_data(&mut entity);
    add_fresh_entity(world, entity)
}

fn health(world: &MemoryWorld, id: i32) -> f32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    }
}

fn has_effect(world: &MemoryWorld, id: i32, name: &str) -> bool {
    let effect = u32::from(plank_data::effects::mob_effect_id(name).unwrap());
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.effects.has(effect),
        _ => unreachable!(),
    }
}

/// Runs a lingering cloud of `potion` over the mob for `ticks` ticks and returns the cloud id.
fn run_cloud(world: &mut MemoryWorld, potion: &str, ticks: usize) -> i32 {
    let id = cloud::spawn_from_potion(world, Vec3::new(0.5, 64.0, 0.5), None, &lingering(potion))
        .unwrap();
    for _ in 0..ticks {
        let server_tick = world.context_ref().entities.activation.server_tick() + 1;
        world
            .context()
            .entities
            .activation
            .set_server_tick(server_tick);
        crate::entity::tick_entities(world, &mut NoPlayers);
    }
    id
}

#[test]
fn java_hash_map_order_is_by_bucket_then_insertion() {
    // Hash of a UUID with a zero high half is the low half's two words xored.
    let ordered = java_hash_order(vec![(5, 'a'), (3, 'b'), (19, 'c'), (0x1_0000_0002, 'd')]);
    // Buckets in a table of 16: a 5, b 3, c 3, d (1 ^ 2 = 3, spread 3) 3.
    assert_eq!(ordered, ['b', 'c', 'd', 'a']);
    // Thirteen entries grow the table to 32: 17 now sorts after 5.
    let mut many: Vec<(u128, u128)> = (0..12).map(|n| (n + 100, n + 100)).collect();
    many.push((17, 17));
    many.push((5, 5));
    let ordered = java_hash_order(many);
    let position = |value: u128| ordered.iter().position(|&v| v == value).unwrap();
    assert!(position(5) < position(17));
}

#[test]
fn a_lingering_cloud_poisons_a_cow() {
    let mut world = world();
    let cow = add_mob(&mut world, "cow");
    let id = run_cloud(&mut world, "minecraft:poison", 12);
    assert!(has_effect(&world, cow, "minecraft:poison"));
    let victims = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::AreaEffectCloud(cloud) => cloud.victims.clone(),
        _ => unreachable!(),
    };
    assert!(victims.iter().any(|&(victim, _)| victim == cow));
}

#[test]
fn healing_hurts_a_zombie() {
    let mut world = world();
    let zombie = add_mob(&mut world, "zombie");
    let before = health(&world, zombie);
    run_cloud(&mut world, "minecraft:healing", 40);
    assert!(health(&world, zombie) < before);
}

const AREA: [f64; 6] = [-4.0, 60.0, -4.0, 4.0, 70.0, 4.0];

fn set_fire(world: &mut MemoryWorld, id: i32, ticks: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = ticks;
}

#[test]
fn water_reaches_the_sensitive_the_burning_and_the_axolotls_only() {
    let mut world = world();
    let enderman = add_mob(&mut world, "enderman");
    let cow = add_mob(&mut world, "cow");
    let burning_pig = add_mob(&mut world, "pig");
    let axolotl = add_mob(&mut world, "axolotl");
    set_fire(&mut world, burning_pig, 100);
    let found = water_candidate_mobs(&world, &AREA);
    let ids: Vec<i32> = found.iter().map(|c| c.entity.id()).collect();
    assert!(ids.contains(&enderman) && ids.contains(&burning_pig) && ids.contains(&axolotl));
    assert!(!ids.contains(&cow));
    let of = |id: i32| found.iter().find(|c| c.entity.id() == id).unwrap();
    assert!(of(enderman).sensitive && !of(enderman).on_fire);
    assert!(of(burning_pig).on_fire && !of(burning_pig).sensitive);
    assert!(of(axolotl).axolotl);
}

#[test]
fn a_put_out_mob_stops_burning_and_an_axolotl_takes_air() {
    let mut world = world();
    let pig = add_mob(&mut world, "pig");
    set_fire(&mut world, pig, 100);
    let candidate = *water_candidate_mobs(&world, &AREA)
        .iter()
        .find(|c| c.entity.id() == pig)
        .unwrap();
    extinguish_stored(&mut world, &candidate);
    assert!(
        world
            .context_ref()
            .entities
            .get(pig)
            .unwrap()
            .base
            .remaining_fire_ticks
            <= 0
    );
    let axolotl = add_mob(&mut world, "axolotl");
    world.context().entities.get_mut(axolotl).unwrap().base.air = 100;
    rehydrate(&mut world, axolotl);
    assert_eq!(
        world.context_ref().entities.get(axolotl).unwrap().base.air,
        1900
    );
}

/// `Entity.extinguishFire` of a stored mob: 26.3 plays the sound even when silent; 26.4
/// skips it and sets the 20-tick cooldown (the fire is cleared either way).
#[test]
fn extinguish_stored_silent_by_version() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion, silent: bool, cooldown: i32| {
        game_data::with_version(version, || {
            let mut world = world();
            let pig = add_mob(&mut world, "pig");
            set_fire(&mut world, pig, 100);
            {
                let base = &mut world.context().entities.get_mut(pig).unwrap().base;
                base.silent = silent;
                base.extinguish_sound_cooldown = cooldown;
            }
            let candidate = *water_candidate_mobs(&world, &AREA)
                .iter()
                .find(|c| c.entity.id() == pig)
                .unwrap();
            extinguish_stored(&mut world, &candidate);
            let (fire, cooldown) = {
                let base = &world.context_ref().entities.get(pig).unwrap().base;
                (base.remaining_fire_ticks, base.extinguish_sound_cooldown)
            };
            let sounds = world
                .context()
                .events
                .entities
                .take()
                .into_iter()
                .filter(|event| matches!(event, crate::entity::events::EntityEvent::Sound { .. }))
                .count();
            (sounds, fire, cooldown)
        })
    };
    assert_eq!(run(GameVersion::V26_3, true, 0), (1, 0, 0));
    assert_eq!(run(GameVersion::V26_4, true, 0), (0, 0, 20));
    assert_eq!(run(GameVersion::V26_4, false, 7), (0, 0, 7));
    assert_eq!(run(GameVersion::V26_4, false, 0), (1, 0, 20));
}

#[test]
fn only_what_is_on_fire_in_the_source_is_put_out() {
    let mut world = world();
    let burning_zombie = add_mob(&mut world, "zombie");
    let strider = add_mob(&mut world, "strider");
    let wither_skeleton = add_mob(&mut world, "wither_skeleton");
    let blaze = add_mob(&mut world, "blaze");
    let charged_blaze = add_mob(&mut world, "blaze");
    for id in [
        burning_zombie,
        strider,
        wither_skeleton,
        blaze,
        charged_blaze,
    ] {
        set_fire(&mut world, id, 100);
    }
    crate::entity::mob::kinds::blaze::set_charged(&mut world, charged_blaze, true);
    let found = water_candidate_mobs(&world, &AREA);
    let on_fire = |id: i32| {
        found
            .iter()
            .find(|c| c.entity.id() == id)
            .map(|c| c.on_fire)
    };
    assert_eq!(on_fire(burning_zombie), Some(true));
    // Fire-immune types never answer `isOnFire` (the strider is water-sensitive, so it is a
    // candidate to hurt; the wither skeleton is neither and is not collected).
    assert_eq!(on_fire(strider), Some(false));
    assert_eq!(on_fire(wither_skeleton), None);
    // The blaze answers its charged flag, not its fire ticks.
    assert_eq!(on_fire(blaze), Some(false));
    assert_eq!(on_fire(charged_blaze), Some(true));
}

#[test]
fn a_cloud_does_not_mark_a_mob_that_can_take_none_of_its_effects() {
    let mut world = world();
    let zombie = add_mob(&mut world, "zombie");
    let id = run_cloud(&mut world, "minecraft:poison", 12);
    assert!(!has_effect(&world, zombie, "minecraft:poison"));
    let (victims, radius) = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::AreaEffectCloud(cloud) => (cloud.victims.clone(), cloud.radius),
        _ => unreachable!(),
    };
    assert!(victims.is_empty());
    // Only the per-tick shrink: radius on use (0.5 per victim) was not taken.
    assert!(radius > 2.9, "{radius}");
}
