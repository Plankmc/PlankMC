//! Tests of the frostbite (26.4, MV-B).

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::mob::spawn;
use crate::entity::mob::species::Species;
use crate::entity::players::NoPlayers;
use crate::entity::types;
use crate::hooks::SpawnReason;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn ty(name: &str) -> i32 {
    types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn s(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

const P: Vec3 = Vec3::new(8.5, 64.0, 8.5);

/// A mob of `mob` added at [`P`] in `world`.
fn spawn_mob(world: &mut MemoryWorld, mob: &str) -> i32 {
    let mut entity = spawn::create(world, ty(mob), P);
    spawn::sync_data(&mut entity);
    spawn::add_mob(world, entity, SpawnReason::Command).unwrap()
}

/// A world with `mob` at [`P`] in a box of stone, and its entity id.
fn world_with(mob: &str) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    for x in 7..=9 {
        for z in 7..=9 {
            world.put(BlockPos::new(x, 63, z), s("stone"));
        }
    }
    let id = spawn_mob(&mut world, mob);
    (world, id)
}

fn with_cx<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    f(&mut cx)
}

fn mob(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// Runs the inside pass over the mob's current box (a still mob: one zero-length move), the
/// pass that sets `isInPowderSnow` for any touched powder snow.
fn powder_pass(world: &mut MemoryWorld, id: i32) {
    let pos = world.context_ref().entities.get(id).unwrap().base.pos;
    crate::entity::physics::inside::apply_effects_from_blocks(
        world,
        crate::entity::EntityRef::Stored(id),
        &[(pos, pos)],
    );
}

/// The frostbite entity type is registered as a simulated monster with its own data.
#[test]
fn frostbite_is_registered() {
    let species = Species::for_type(ty("frostbite"));
    assert!(matches!(species, Species::Frostbite(_)));
    assert!(species.has_runtime_codec());
    assert!(species.is_monster());
    assert!(species.zombie().is_some());
}

/// A zombie in powder snow freezes: 140 ticks of affliction, then 300 ticks of conversion,
/// and it becomes a frostbite.
#[test]
fn a_zombie_in_powder_snow_becomes_a_frostbite() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut world, id) = world_with("zombie");
        world.put(BlockPos::new(8, 64, 8), s("powder_snow"));
        for _ in 0..140 {
            powder_pass(&mut world, id);
            with_cx(&mut world, id, super::zombie::tick_freezing);
        }
        assert!(
            mob(&world, id)
                .species
                .zombie()
                .unwrap()
                .freezing
                .converting
        );
        for _ in 0..301 {
            powder_pass(&mut world, id);
            with_cx(&mut world, id, super::zombie::tick_freezing);
        }
        assert!(world.context_ref().entities.get(id).is_none());
        assert!(world.context_ref().entities.iter().any(|entity| matches!(
            &entity.kind,
            EntityKind::Mob(mob) if matches!(mob.species, Species::Frostbite(_))
        )));
    });
}

/// A zombie waist-deep in powder snow over a step converts, like one standing in it: the
/// tracker reads the inside pass's flag, not the feet block.
#[test]
fn a_zombie_waist_deep_in_powder_snow_becomes_a_frostbite() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut world, id) = world_with("zombie");
        // The step: a slab in the feet block, powder snow at the waist.
        world.put(BlockPos::new(8, 64, 8), s("stone_slab"));
        world.put(BlockPos::new(8, 65, 8), s("powder_snow"));
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(8.5, 64.5, 8.5);
        entity.base.old_pos = entity.base.pos;
        for _ in 0..140 {
            powder_pass(&mut world, id);
            with_cx(&mut world, id, super::zombie::tick_freezing);
        }
        assert!(
            mob(&world, id)
                .species
                .zombie()
                .unwrap()
                .freezing
                .converting
        );
        for _ in 0..301 {
            powder_pass(&mut world, id);
            with_cx(&mut world, id, super::zombie::tick_freezing);
        }
        assert!(world.context_ref().entities.get(id).is_none());
        assert!(world.context_ref().entities.iter().any(|entity| matches!(
            &entity.kind,
            EntityKind::Mob(mob) if matches!(mob.species, Species::Frostbite(_))
        )));
    });
}

/// A husk or a drowned frozen in powder snow converts to a zombie in 26.4 (level events
/// 1041 and 1058); in 26.3 the freezing tracker does not run.
#[test]
fn husk_and_drowned_convert_when_frozen_in_26_4() {
    let converts = |from: &str, sound: i32| {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let (mut world, id) = world_with(from);
            world.put(BlockPos::new(8, 64, 8), s("powder_snow"));
            for _ in 0..441 {
                powder_pass(&mut world, id);
                with_cx(&mut world, id, super::zombie::tick_freezing);
            }
            assert!(
                world.context_ref().entities.get(id).is_none(),
                "{from} gone"
            );
            assert!(world.context_ref().entities.iter().any(|entity| matches!(
                &entity.kind,
                EntityKind::Mob(mob) if matches!(mob.species, Species::Zombie(_))
            )));
            let events: Vec<i32> = world
                .context()
                .events
                .drain()
                .filter_map(|e| match e {
                    crate::world::events::WorldEvent::LevelEvent { event, .. } => Some(event),
                    _ => None,
                })
                .collect();
            assert!(events.contains(&sound), "{from}: {events:?}");
        });
    };
    converts("husk", 1041);
    converts("drowned", 1058);

    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        for from in ["husk", "drowned"] {
            let (mut world, id) = world_with(from);
            world.put(BlockPos::new(8, 64, 8), s("powder_snow"));
            for _ in 0..441 {
                powder_pass(&mut world, id);
                with_cx(&mut world, id, super::zombie::tick_freezing);
            }
            assert!(
                world.context_ref().entities.get(id).is_some(),
                "{from} stays in 26.3"
            );
        }
    });
}

/// A frostbite does not convert when freezing (`Frostbite.convertsWhenFreezing` is false).
#[test]
fn a_frostbite_in_powder_snow_stays_a_frostbite() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut world, id) = world_with("frostbite");
        world.put(BlockPos::new(8, 64, 8), s("powder_snow"));
        for _ in 0..900 {
            powder_pass(&mut world, id);
            with_cx(&mut world, id, super::zombie::tick_freezing);
        }
        assert!(matches!(mob(&world, id).species, Species::Frostbite(_)));
    });
}

/// Freeze-immune wearables stop the affliction (the leather armour tag).
#[test]
fn freeze_immune_wearables_stop_the_conversion() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut world, id) = world_with("zombie");
        world.put(BlockPos::new(8, 64, 8), s("powder_snow"));
        let helmet = plank_items::ItemId::from_name("minecraft:leather_helmet").unwrap();
        match &mut world.context().entities.get_mut(id).unwrap().kind {
            EntityKind::Mob(mob) => {
                mob.mob.equipment.set(
                    plank_items::components::equippable::EquipmentSlot::Head,
                    plank_items::ItemStack::of(helmet, 1),
                );
            }
            _ => panic!("not a mob"),
        }
        for _ in 0..441 {
            powder_pass(&mut world, id);
            with_cx(&mut world, id, super::zombie::tick_freezing);
        }
        assert!(matches!(mob(&world, id).species, Species::Zombie(_)));
    });
}

/// A frostbite with its eyes in water drowns back into a zombie after 600 + 300 ticks.
#[test]
fn a_frostbite_with_its_eyes_in_water_becomes_a_zombie() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut world, id) = world_with("frostbite");
        for y in 64..=66 {
            world.put(BlockPos::new(8, y, 8), s("water"));
        }
        for _ in 0..901 {
            with_cx(&mut world, id, super::ai_step);
        }
        assert!(world.context_ref().entities.get(id).is_none());
        assert!(world.context_ref().entities.iter().any(|entity| matches!(
            &entity.kind,
            EntityKind::Mob(mob) if matches!(mob.species, Species::Zombie(_))
        )));
    });
}

/// The freezing effect on a stored villager, through the same order as the mob tick (the
/// effects, then the freezing pass).
#[test]
fn the_freezing_effect_reaches_the_freeze_damage() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut world, id) = world_with("villager");
        let freezing = plank_data::effects::mob_effect_id("minecraft:freezing").unwrap();
        super::super::super::living::with_living(&mut world, id, |state, ctx| {
            crate::living::effects::add_effect(
                state,
                ctx,
                crate::living::effects::MobEffectInstance::new(u32::from(freezing), 400, 0),
            );
        });
        for _ in 0..200 {
            super::super::super::living::with_living(&mut world, id, |state, ctx| {
                crate::living::effects::tick_effects(state, ctx);
            });
            crate::entity::mob::tick::freezing(&mut world, id);
        }
        let health = match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => mob.living.health,
            _ => panic!("not a mob"),
        };
        assert!(health < 20.0, "health {health}");
    });
}

/// Only a frostbite's melee hit adds freezing: the shared attack path calls the hook for
/// every mob.
#[test]
fn only_a_frostbite_melee_hit_freezes() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let freezing = plank_data::effects::mob_effect_id("minecraft:freezing").unwrap();
        for (attacker, expected) in [("zombie", false), ("spider", false), ("frostbite", true)] {
            let (mut world, attacker_id) = world_with(attacker);
            let target = spawn_mob(&mut world, "cow");
            with_cx(&mut world, attacker_id, |cx| {
                after_hurt_target(cx, crate::entity::EntityRef::Stored(target));
            });
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(target).unwrap().kind
            else {
                panic!("not a mob")
            };
            assert_eq!(
                mob.living.effects.has(u32::from(freezing)),
                expected,
                "{attacker}"
            );
        }
    });
}

/// A zombie's freezing tracker survives the production entity NBT codec in 26.4, and 26.3
/// writes no freezing keys.
#[test]
fn the_freezing_tracker_round_trips_through_the_entity_codec() {
    use crate::entity::mob::nbt;
    use crate::util::java_random::JavaRandom;

    for version in [
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut world, id) = world_with("zombie");
            {
                let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
                else {
                    panic!("not a mob")
                };
                let tracker = &mut mob.species.zombie_mut().unwrap().freezing;
                tracker.affliction_time = 7;
                tracker.conversion_time = 123;
                tracker.converting = true;
                tracker.afflicted = true;
            }
            let out =
                crate::entity::nbt::encode(world.context_ref().entities.get(id).unwrap()).unwrap();
            let has_freezing = out.contains_key("FreezingTime");
            assert_eq!(has_freezing, version == plank_data::GameVersion::V26_4);
            // A zombie converts in water in both versions, so its drowning keys stay.
            assert!(out.contains_key("DrownedConversionTime"));
            let mut e = JavaRandom::new(5);
            let decoded = nbt::decode(&out, "minecraft:zombie", ty("zombie"), &mut e).unwrap();
            let EntityKind::Mob(mob) = &decoded.kind else {
                panic!("not a mob")
            };
            let Some(zombie) = mob.species.zombie() else {
                panic!("{:?}", mob.species)
            };
            let tracker = &zombie.freezing;
            if version == plank_data::GameVersion::V26_4 {
                assert_eq!(
                    (
                        tracker.affliction_time,
                        tracker.conversion_time,
                        tracker.converting
                    ),
                    (7, 123, true)
                );
            }
        });
    }
}
