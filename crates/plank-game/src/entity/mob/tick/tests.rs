//! LT's mob tick suite: the ambient draw every tick (`NoAI` included), `NoAI` not moving,
//! falling and landing, sunburn by attribute and helmet, the inactive tick, the AI detach and
//! the selector order.

use std::sync::{Arc, Mutex};

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::goal::{GoalKind, ScriptedGoal};
use crate::entity::mob::spawn;
use crate::world::memory::MemoryWorld;

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").unwrap()
}

/// A stone floor 9 × 9 at y 63 around x, z 0.
fn floor_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone());
        }
    }
    world
}

fn add(
    world: &mut MemoryWorld,
    name: &str,
    pos: Vec3,
    edit: impl FnOnce(&mut super::super::Mob),
) -> i32 {
    let mut entity = spawn::create(world, type_of(name), pos);
    if let EntityKind::Mob(mob) = &mut entity.kind {
        edit(mob);
    }
    spawn::sync_data(&mut entity);
    crate::entity::add_fresh_entity(world, entity)
}

fn mob(world: &MemoryWorld, id: i32) -> &super::super::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn pos(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.pos
}

/// Design D8: a `NoAI` zombie in the air draws exactly the ambient roll every tick (plus the
/// voice pitch on a hit), and never moves.
#[test]
fn no_ai_mob_rolls_the_ambient_timer_every_tick_and_stays_put() {
    let mut world = MemoryWorld::new();
    let start = Vec3::new(0.5, 80.0, 0.5);
    let id = add(&mut world, "zombie", start, |m| m.mob.no_ai = true);
    world.context().entity_random.set_seed(7);
    let mut reference = JavaRandom::new(7);
    let mut time = 0;
    // Within Paper's 200-tick first-tick immunity (no player is near).
    for _ in 0..199 {
        world.step(1);
        let hit = reference.next_int(1000) < time;
        time += 1;
        if hit {
            time = -80;
            reference.next_float();
            reference.next_float();
        }
        assert_eq!(mob(&world, id).mob.body.ambient_sound_time, time);
    }
    assert_eq!(
        world.context().entity_random.next_long(),
        reference.next_long()
    );
    assert_eq!(pos(&world, id), start);
    // `serverAiStep` never ran; `Monster.aiStep` still adds 2 per tick in the light.
    assert_eq!(mob(&world, id).mob.body.no_action_time, 2 * 199);
}

/// A mob with AI falls, lands on the floor, and counts `noActionTime` in `serverAiStep`.
#[test]
fn a_mob_falls_and_lands() {
    let mut world = floor_world();
    let id = add(&mut world, "husk", Vec3::new(0.5, 64.0, 0.5), |_| {});
    world.step(1);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert!(!base.on_ground);
    assert_eq!(base.motion.y, f64::from_bits(0xbfb4_1205_c28f_5c29));
    world.step(1);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert!(base.on_ground);
    assert_eq!(base.pos.y, 64.0);
    // 1 per `serverAiStep`, plus `Monster`'s 2 in the light.
    assert_eq!(mob(&world, id).mob.body.no_action_time, 6);
    // The AI is back in the record after each tick.
    assert!(mob(&world, id).ai.is_some());
    assert_eq!(world.context_ref().mob_tick.detached, None);
}

/// A fall of more than the safe distance hurts a zombie; a chicken is immune by tag.
#[test]
fn landing_hurts_unless_the_type_is_fall_immune() {
    let mut world = floor_world();
    let zombie = add(&mut world, "zombie", Vec3::new(0.5, 74.0, 0.5), |_| {});
    let chicken = add(&mut world, "chicken", Vec3::new(2.5, 74.0, 2.5), |_| {});
    world.step(40);
    assert!(mob(&world, zombie).living.health < 20.0);
    assert_eq!(mob(&world, chicken).living.health, 4.0);
}

fn sun_world(burn: bool) -> MemoryWorld {
    let mut world = floor_world();
    world.context().environment.monsters_burn = burn;
    world
}

fn run_sunburn(world: &mut MemoryWorld, id: i32, calls: usize) {
    for _ in 0..calls {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        sunburn(&mut cx);
    }
}

/// Design D10: with `monsters_burn` a bare zombie catches fire for 8 seconds; with a helmet
/// the helmet takes the damage; without the attribute nothing is drawn.
#[test]
fn sunburn_follows_the_attribute_and_the_helmet() {
    let mut world = sun_world(true);
    let id = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
    world.context().entity_random.set_seed(3);
    run_sunburn(&mut world, id, 400);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.remaining_fire_ticks, 160);

    let mut world = sun_world(true);
    let helmet = ItemStack::of(ItemId::from_name("minecraft:leather_helmet").unwrap(), 1);
    let id = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.equipment.set(EquipmentSlot::Head, helmet);
    });
    world.context().entity_random.set_seed(3);
    run_sunburn(&mut world, id, 400);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert!(base.remaining_fire_ticks <= 0);
    assert!(
        mob(&world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Head)
            .damage()
            > 0
    );

    let mut world = sun_world(false);
    let id = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
    world.context().entity_random.set_seed(3);
    run_sunburn(&mut world, id, 400);
    assert_eq!(
        world.context().entity_random.next_long(),
        JavaRandom::new(3).next_long()
    );
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .remaining_fire_ticks
            <= 0
    );
}

/// Design D10: the husk is not in `#burn_in_daylight`, so it never burns and draws nothing.
#[test]
fn the_husk_does_not_burn() {
    let mut world = sun_world(true);
    let id = add(&mut world, "husk", Vec3::new(0.5, 64.0, 0.5), |_| {});
    world.context().entity_random.set_seed(3);
    run_sunburn(&mut world, id, 400);
    assert_eq!(
        world.context().entity_random.next_long(),
        JavaRandom::new(3).next_long()
    );
}

/// The overworld's day timeline drives `monsters_burn`: true at noon, false at midnight.
#[test]
fn monsters_burn_follows_the_day() {
    use crate::environment::attributes::{WeatherLevels, dimension, level_attributes};
    let overworld = dimension("minecraft:overworld");
    let at = |t: i64| level_attributes(overworld, &|_| t, WeatherLevels::default()).monsters_burn;
    assert!(at(6_000));
    assert!(!at(18_000));
    assert!(at(23_500));
    assert!(!at(12_600));
}

fn scripted(log: &crate::entity::ai::goal::ScriptLog, id: u8) -> GoalKind {
    GoalKind::Scripted(ScriptedGoal {
        id,
        log: Some(log.clone()),
        ..ScriptedGoal::default()
    })
}

/// `serverAiStep` ticks the target selector before the goal selector, every full tick.
#[test]
fn the_target_selector_ticks_first() {
    let mut world = floor_world();
    let log: crate::entity::ai::goal::ScriptLog = Arc::new(Mutex::new(Vec::new()));
    let id = add(&mut world, "husk", Vec3::new(0.5, 64.0, 0.5), |m| {
        let ai = m.ai.as_mut().unwrap();
        ai.goals = crate::entity::ai::goal::selector::GoalSelector::default();
        ai.targets = crate::entity::ai::goal::selector::GoalSelector::default();
        ai.goals.add(1, scripted(&log, 1));
        ai.targets.add(1, scripted(&log, 2));
    });
    world.step(1);
    let calls = log.lock().unwrap().clone();
    assert_eq!(calls, vec![(2, "can_use"), (1, "can_use")]);
    let _ = id;
}

/// Design D12: the inactive tick counts `noActionTime`, ages a baby and an adult one step
/// toward 0, and runs the full goal selector tick every third call only.
#[test]
fn the_inactive_tick_ages_and_runs_selectors_every_third_call() {
    let mut world = floor_world();
    let log: crate::entity::ai::goal::ScriptLog = Arc::new(Mutex::new(Vec::new()));
    let baby = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.ageable.as_mut().unwrap().age = -2;
        let ai = m.ai.as_mut().unwrap();
        ai.goals = crate::entity::ai::goal::selector::GoalSelector::default();
        ai.goals.add(1, scripted(&log, 1));
    });
    let adult = add(&mut world, "cow", Vec3::new(2.5, 64.0, 2.5), |m| {
        m.mob.ageable.as_mut().unwrap().age = 5;
    });
    for _ in 0..6 {
        inactive_tick(&mut world, baby);
        inactive_tick(&mut world, adult);
    }
    assert_eq!(mob(&world, baby).mob.body.no_action_time, 6);
    assert_eq!(mob(&world, baby).mob.ageable.unwrap().age, 0);
    assert!(!mob(&world, baby).is_baby());
    assert_eq!(mob(&world, adult).mob.ageable.unwrap().age, 0);
    // Calls 3 and 6 ran the full tick: one `canUse` each.
    assert_eq!(log.lock().unwrap().len(), 2);
    assert!(mob(&world, baby).ai.is_some());
}

/// Paper's `AgeableMob.inactiveTick` ages through `canAgeUp`: an age-locked baby stays, and an
/// unaware mob still ages.
#[test]
fn the_inactive_tick_respects_the_age_lock_and_ages_unaware_mobs() {
    let mut world = floor_world();
    let locked = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        let ageable = m.mob.ageable.as_mut().unwrap();
        ageable.age = -10;
        ageable.age_locked = true;
    });
    let unaware = add(&mut world, "cow", Vec3::new(2.5, 64.0, 2.5), |m| {
        m.mob.ageable.as_mut().unwrap().age = -10;
        m.mob.aware = false;
    });
    for _ in 0..3 {
        inactive_tick(&mut world, locked);
        inactive_tick(&mut world, unaware);
    }
    assert_eq!(mob(&world, locked).mob.ageable.unwrap().age, -10);
    assert_eq!(mob(&world, unaware).mob.ageable.unwrap().age, -7);
}

/// An unaware mob counts `noActionTime` but runs no selector, active or inactive.
#[test]
fn an_unaware_mob_runs_no_selector() {
    let mut world = floor_world();
    let log: crate::entity::ai::goal::ScriptLog = Arc::new(Mutex::new(Vec::new()));
    let id = add(&mut world, "husk", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.aware = false;
        let ai = m.ai.as_mut().unwrap();
        ai.goals = crate::entity::ai::goal::selector::GoalSelector::default();
        ai.goals.add(1, scripted(&log, 1));
    });
    world.step(3);
    for _ in 0..3 {
        inactive_tick(&mut world, id);
    }
    assert!(log.lock().unwrap().is_empty());
    // 3 per active tick (1, plus `Monster`'s 2 in the light), 1 per inactive one.
    assert_eq!(mob(&world, id).mob.body.no_action_time, 12);
}

/// A mob dying in its own tick loses its AI; the record keeps ticking its death.
#[test]
fn a_dying_mob_drops_its_ai() {
    let mut world = floor_world();
    let id = add(&mut world, "husk", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.living.health = 1.0;
    });
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = 20;
    world.step(1);
    assert!(mob(&world, id).living.is_dead_or_dying());
    assert!(mob(&world, id).ai.is_none());
    world.step(19);
    assert!(world.context_ref().entities.get(id).is_none());
}

/// 26.4 `Entity.canFreeze` refuses an entity on fire; 26.3 has no such rule. The fire is set
/// by the sunburn path, never by writing the living mirror.
#[test]
fn a_burning_mob_does_not_freeze_in_26_4() {
    use plank_data::GameVersion;
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let mut world = sun_world(true);
            let id = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
            world.context().entity_random.set_seed(3);
            run_sunburn(&mut world, id, 400);
            world.put(
                BlockPos::new(0, 64, 0),
                plank_data::blocks::default_state("minecraft:powder_snow").unwrap(),
            );
            assert!(
                world
                    .context_ref()
                    .entities
                    .get(id)
                    .unwrap()
                    .base
                    .remaining_fire_ticks
                    > 0,
                "the sunburn path set the base on fire"
            );
            let entity = world.context().entities.get_mut(id).unwrap();
            entity.base.ticks_frozen = 140;
            entity.base.tick_count = 40;
            let before = mob(&world, id).living.health;
            freezing(&mut world, id);
            let after = mob(&world, id).living.health;
            let frozen = world
                .context_ref()
                .entities
                .get(id)
                .unwrap()
                .base
                .ticks_frozen;
            if version == GameVersion::V26_4 {
                assert_eq!(frozen, 138, "the burning mob melts");
                assert_eq!(after, before, "no freeze damage");
            } else {
                assert_eq!(frozen, 140, "26.3 keeps freezing");
                assert!(after < before, "26.3 takes the freeze damage");
            }
        });
    }
    // Fire-immune types are never on fire.
    assert!(!super::on_fire(type_of("blaze"), 100));
    assert!(super::on_fire(type_of("zombie"), 100));
}

/// Gates audit: `LivingEntity.canBeAffected` for stored mobs, through the path every effect
/// source takes: undead take no poison or regeneration, a silverfish is never infested and a
/// slime never oozes, in both versions.
#[test]
fn gates_mobs_refuse_the_effects_they_are_immune_to() {
    use crate::living::effects::{MobEffectInstance, add_effect};
    use plank_data::{GameVersion, game_data};

    let mut wrong = Vec::new();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            for (name, effect) in [
                ("zombie", "poison"),
                ("zombie", "regeneration"),
                ("silverfish", "infested"),
                ("slime", "oozing"),
            ] {
                let mut world = floor_world();
                let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |_| {});
                let effect_id =
                    plank_data::effects::mob_effect_id(&format!("minecraft:{effect}")).unwrap();
                super::super::living::with_living(&mut world, id, |state, ctx| {
                    add_effect(
                        state,
                        ctx,
                        MobEffectInstance::new(u32::from(effect_id), 200, 0),
                    );
                });
                if mob(&world, id).living.effects.has(u32::from(effect_id)) {
                    wrong.push(format!("{version:?}: {name} took {effect}"));
                }
            }
        });
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Gates audit: the frozen slowdown needs a block under the mob in 26.3 only; 26.4 applies it
/// in the air too (`LivingEntity.updateFrozenEffectMovementSpeedPenalty`).
#[test]
fn gates_a_frozen_mob_in_the_air_is_slowed_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let slowed = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = add(&mut world, "cow", Vec3::new(0.5, 80.0, 0.5), |_| {});
            let speed = |world: &MemoryWorld| {
                mob(world, id)
                    .living
                    .attributes
                    .value("minecraft:movement_speed")
            };
            let before = speed(&world);
            world
                .context()
                .entities
                .get_mut(id)
                .unwrap()
                .base
                .ticks_frozen = 100;
            freezing(&mut world, id);
            speed(&world) < before
        })
    });
    assert_eq!(slowed, [false, true], "slowed in the air (26.3, 26.4)");
}

/// Gates audit: `LivingEntity.canBeAffected` for stored mobs, through the path every effect
/// source takes: undead take no poison or regeneration, a silverfish is never infested and a
/// slime never oozes, in 26.3.
#[test]
fn mobs_refuse_the_effects_they_are_immune_to_in_26_3() {
    use crate::living::effects::{MobEffectInstance, add_effect};

    let mut wrong = Vec::new();
    for (name, effect) in [
        ("zombie", "poison"),
        ("zombie", "regeneration"),
        ("silverfish", "infested"),
        ("slime", "oozing"),
    ] {
        let mut world = floor_world();
        let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |_| {});
        let effect_id = plank_data::effects::mob_effect_id(&format!("minecraft:{effect}")).unwrap();
        super::super::living::with_living(&mut world, id, |state, ctx| {
            add_effect(
                state,
                ctx,
                MobEffectInstance::new(u32::from(effect_id), 200, 0),
            );
        });
        if mob(&world, id).living.effects.has(u32::from(effect_id)) {
            wrong.push(format!("{name} took {effect}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
