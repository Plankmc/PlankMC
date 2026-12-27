//! LT's mob tick suite: the ambient draw every tick (`NoAI` included), `NoAI` not moving,
//! falling and landing, sunburn by attribute and helmet, the inactive tick, the AI detach and
//! the selector order.

use std::sync::{Arc, Mutex};

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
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

/// Breath of the Nautilus counts as water breathing for a mob too (`MobEffectUtil.
/// hasWaterBreathing`): underwater with it, the air neither drops nor refills.
#[test]
fn breath_of_the_nautilus_keeps_a_mobs_air_underwater() {
    let mut world = MemoryWorld::new();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for y in 63..=66 {
        world.put(BlockPos::new(0, y, 0), water);
    }
    let id = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let effect =
        u32::from(plank_data::effects::mob_effect_id("minecraft:breath_of_the_nautilus").unwrap());
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.air = 100;
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        mob.living
            .effects
            .add(crate::living::effects::MobEffectInstance::new(
                effect, 600, 0,
            ));
    }
    tick_air(&mut world, id, Vec3::new(0.5, 65.3, 0.5));
    let air = world.context_ref().entities.get(id).unwrap().base.air;
    assert_eq!(air, 100, "no drowning loss, no refill");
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
        inactive_tick(&mut world, &mut NoPlayers, baby);
        inactive_tick(&mut world, &mut NoPlayers, adult);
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
        inactive_tick(&mut world, &mut NoPlayers, locked);
        inactive_tick(&mut world, &mut NoPlayers, unaware);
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
        inactive_tick(&mut world, &mut NoPlayers, id);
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
            // What the inside pass sets for the powder snow under the mob (the pass itself
            // would extinguish the fire this test needs).
            entity.base.in_powder_snow = true;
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

/// Runs the inside pass over the mob's current box (a still mob: one zero-length move), the
/// pass that sets `isInPowderSnow` for any touched powder snow.
fn inside_pass(world: &mut MemoryWorld, id: i32) {
    let pos = world.context_ref().entities.get(id).unwrap().base.pos;
    crate::entity::physics::inside::apply_effects_from_blocks(
        world,
        crate::entity::EntityRef::Stored(id),
        &[(pos, pos)],
    );
}

fn powder() -> u16 {
    plank_data::blocks::default_state("minecraft:powder_snow").unwrap()
}

fn slab() -> u16 {
    plank_data::blocks::default_state("minecraft:stone_slab").unwrap()
}

/// The freezing pass reads the inside pass's powder snow flag, not the feet block: a zombie
/// waist-deep in powder snow over a step keeps its frozen ticks.
#[test]
fn freezing_reads_the_powder_snow_flag_of_the_inside_pass() {
    let mut world = floor_world();
    world.put(BlockPos::new(0, 64, 0), slab());
    world.put(BlockPos::new(0, 65, 0), powder());
    let id = add(&mut world, "zombie", Vec3::new(0.5, 64.5, 0.5), |m| {
        m.mob.no_ai = true;
    });
    world.step(100);
    let frozen = world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .ticks_frozen;
    assert_eq!(frozen, 100);
}

/// The sunburn check reads the inside pass's powder snow flag, not the feet block: a zombie
/// waist-deep in powder snow over a step never catches fire.
#[test]
fn sunburn_ignores_a_mob_in_powder_snow() {
    let mut world = sun_world(true);
    world.put(BlockPos::new(0, 64, 0), slab());
    world.put(BlockPos::new(0, 65, 0), powder());
    let id = add(&mut world, "zombie", Vec3::new(0.5, 64.5, 0.5), |_| {});
    world.context().entity_random.set_seed(3);
    inside_pass(&mut world, id);
    run_sunburn(&mut world, id, 400);
    let fire = world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .remaining_fire_ticks;
    assert_eq!(fire, 0);
}

/// `wasInPowderSnow` blocks the burn for the tick after the mob leaves powder snow.
#[test]
fn sunburn_ignores_the_tick_after_powder_snow() {
    let mut world = sun_world(true);
    let id = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
    world.context().entity_random.set_seed(3);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .was_in_powder_snow = true;
    run_sunburn(&mut world, id, 400);
    let fire = world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .remaining_fire_ticks;
    assert_eq!(fire, 0);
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

/// The landing damage is the same in both versions: 26.3 applies it from the move, 26.4
/// from the block effects pass.
#[test]
fn mv_b2_landing_damage_matches_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let hurt = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut world = floor_world();
            let zombie = add(&mut world, "zombie", Vec3::new(0.5, 74.0, 0.5), |_| {});
            world.step(40);
            mob(&world, zombie).living.health
        })
    };
    let old = hurt(GameVersion::V26_3);
    let new = hurt(GameVersion::V26_4);
    assert!(old < 20.0, "{old}");
    assert!(new < 20.0, "{new}");
    assert!((old - new).abs() <= 1.0, "26.3 {old}, 26.4 {new}");
}

/// A mob landing on farmland tramples it (a fall of more than 0.5 always draws under the
/// threshold): the landing reaches the block in both versions.
#[test]
fn mv_b2_landing_tramples_farmland_in_both_versions() {
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let farmland = plank_data::blocks::default_state("minecraft:farmland").unwrap();
            for x in -4..=4 {
                for z in -4..=4 {
                    world.put(BlockPos::new(x, 63, z), farmland);
                }
            }
            add(&mut world, "zombie", Vec3::new(0.5, 70.0, 0.5), |_| {});
            world.step(40);
            let below = world.state(BlockPos::new(0, 63, 0));
            assert_eq!(
                crate::blocks::families::state::name(below),
                "minecraft:dirt",
                "{version:?}"
            );
        });
    }
}

/// A landing passes the fall to the passengers (`Entity.propagateFallToPassengers`) inside
/// `fall_step`, so a caller that drops the landing still propagates: a cow riding a zombie
/// takes its own fall damage in both versions, an immune chicken does not.
#[test]
fn mv_b2_a_landing_passes_the_fall_to_its_passengers() {
    use crate::entity::physics::movement::{
        FallContext, FallKind, MovementEmissionFacts, fall_step,
    };

    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut world = floor_world();
            let vehicle = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
            let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
            let chicken = add(&mut world, "chicken", Vec3::new(0.5, 64.0, 0.5), |_| {});
            for rider in [cow, chicken] {
                world
                    .context()
                    .entities
                    .get_mut(vehicle)
                    .unwrap()
                    .base
                    .passenger_ids
                    .push(rider);
                world
                    .context()
                    .entities
                    .get_mut(rider)
                    .unwrap()
                    .base
                    .vehicle = Some(vehicle);
            }
            let cow_before = mob(&world, cow).living.health;
            let chicken_before = mob(&world, chicken).living.health;
            let context = FallContext {
                pos: Vec3::new(0.5, 64.0, 0.5),
                on_ground: true,
                effect_pos: BlockPos::new(0, 63, 0),
                effect_state: stone(),
                support: None,
                emission: MovementEmissionFacts::default(),
                kind: FallKind::Entity,
                is_passenger: false,
            };
            let mut fall = 5.0;
            let landing = fall_step(
                &mut world,
                EntityRef::Stored(vehicle),
                &mut fall,
                -5.0,
                &context,
                false,
                1.0,
            );
            assert!(landing.is_some(), "{version:?}");
            assert!(mob(&world, cow).living.health < cow_before, "{version:?}");
            assert_eq!(
                mob(&world, chicken).living.health,
                chicken_before,
                "{version:?}"
            );
        });
    }
}

/// Puts `rider` on `vehicle` (both links).
fn ride_on(world: &mut MemoryWorld, vehicle: i32, rider: i32) {
    world
        .context()
        .entities
        .get_mut(vehicle)
        .unwrap()
        .base
        .passenger_ids
        .push(rider);
    world
        .context()
        .entities
        .get_mut(rider)
        .unwrap()
        .base
        .vehicle = Some(vehicle);
}

/// A landing of the stored `id` on the stone floor with the fall distance already `fall`.
fn land_from(world: &mut MemoryWorld, id: i32, fall: f64) {
    use crate::entity::physics::movement::{
        FallContext, FallKind, MovementEmissionFacts, fall_step,
    };

    let context = FallContext {
        pos: Vec3::new(0.5, 64.0, 0.5),
        on_ground: true,
        effect_pos: BlockPos::new(0, 63, 0),
        effect_state: stone(),
        support: None,
        emission: MovementEmissionFacts::default(),
        kind: FallKind::Entity,
        is_passenger: false,
    };
    let mut fall = fall;
    fall_step(
        world,
        EntityRef::Stored(id),
        &mut fall,
        0.0,
        &context,
        false,
        1.0,
    );
}

/// The health of the stored mob `id`.
fn health(world: &MemoryWorld, id: i32) -> f32 {
    mob(world, id).living.health
}

/// The sounds the world queued, as `(sound, volume, pitch)`.
fn queued_sounds(world: &MemoryWorld) -> Vec<(u32, f32, f32)> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } => Some((*sound, *volume, *pitch)),
            _ => None,
        })
        .collect()
}

/// AbstractHorse.causeFallDamage: the horse's own hurt comes first, and the passengers are
/// passed the fall only when the horse's damage is above 0. A 5-block fall is under the
/// horse's safe distance (6), so its cow rider gets nothing; an 8-block fall gives both.
#[test]
fn mv_b2_a_horse_hurts_itself_before_its_passengers() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut world = floor_world();
            let horse = add(&mut world, "horse", Vec3::new(0.5, 64.0, 0.5), |_| {});
            let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
            ride_on(&mut world, horse, cow);
            let (horse_before, cow_before) = (health(&world, horse), health(&world, cow));
            // The horse's damage is 0: no hurt, no passenger pass.
            land_from(&mut world, horse, 5.0);
            assert_eq!(health(&world, horse), horse_before, "{version:?}");
            assert_eq!(health(&world, cow), cow_before, "{version:?}");
            // From the horse's safe distance on, the horse is hurt and then the cow.
            land_from(&mut world, horse, 8.0);
            assert!(health(&world, horse) < horse_before, "{version:?}");
            assert!(health(&world, cow) < cow_before, "{version:?}");
        });
    }
}

/// The contrast: a zombie (`LivingEntity`) passes the fall to its passengers BEFORE its own
/// hurt, so its cow rider is hurt in the same step.
#[test]
fn mv_b2_a_plain_mob_passes_the_fall_before_its_own_hurt() {
    let mut world = floor_world();
    let zombie = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    ride_on(&mut world, zombie, cow);
    let cow_before = health(&world, cow);
    land_from(&mut world, zombie, 5.0);
    assert!(health(&world, cow) < cow_before);
}

/// Llama.causeFallDamage: nothing below 6 blocks (even with damage), the own hurt and then
/// the passengers from 6, the block fall sound whenever damage was asked.
#[test]
fn mv_b2_a_llama_hurts_its_passengers_only_from_six_blocks() {
    let mut world = floor_world();
    let llama = add(&mut world, "llama", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    ride_on(&mut world, llama, cow);
    let (llama_before, cow_before) = (health(&world, llama), health(&world, cow));
    // 5 blocks: the llama's damage is 0, nothing at all.
    land_from(&mut world, llama, 5.0);
    assert_eq!(
        (health(&world, llama), health(&world, cow)),
        (llama_before, cow_before)
    );
    // 8 blocks: the llama takes 1 (its fall multiplier is 0.5) and the cow its own 5.
    land_from(&mut world, llama, 8.0);
    assert!(health(&world, llama) < llama_before);
    assert!(health(&world, cow) < cow_before);
}

/// The horse plays its land sound above one block (0.4, 1.0).
#[test]
fn mv_b2_a_horse_plays_its_land_sound_above_one_block() {
    let mut world = floor_world();
    let horse = add(&mut world, "horse", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let land = super::super::sounds::sound_id("minecraft:entity.horse.land").unwrap();
    land_from(&mut world, horse, 1.0);
    assert!(queued_sounds(&world).is_empty());
    land_from(&mut world, horse, 2.0);
    assert_eq!(queued_sounds(&world), [(land, 0.4, 1.0)]);
}

/// A bare oak boat at `pos`.
fn add_boat(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    let stored = plank_nbt::Compound::new()
        .with("id", "minecraft:oak_boat")
        .with(
            "Pos",
            plank_nbt::Tag::List(vec![
                plank_nbt::Tag::Double(pos.x),
                plank_nbt::Tag::Double(pos.y),
                plank_nbt::Tag::Double(pos.z),
            ]),
        )
        .with("UUID", plank_nbt::Tag::IntArray(vec![1, 2, 3, 4]));
    let (mut base, vehicle) =
        crate::entity::vehicle::nbt::decode_with_base(&stored).expect("a boat");
    let id = world.context().entity_ids.next();
    base.id = id;
    world.context().entities.add(crate::entity::Entity {
        base,
        kind: EntityKind::Vehicle(vehicle),
    });
    id
}

/// The fall goes on through a passenger that is not a mob: a boat carrying a cow passes the
/// fall to it (`Entity.propagateFallToPassengers`), one level deeper than a mob's rule.
#[test]
fn mv_b2_the_fall_goes_on_through_a_non_mob_passenger() {
    let mut world = floor_world();
    let zombie = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let boat = add_boat(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    ride_on(&mut world, zombie, boat);
    ride_on(&mut world, boat, cow);
    let cow_before = health(&world, cow);
    land_from(&mut world, zombie, 5.0);
    assert!(health(&world, cow) < cow_before);
}

/// A dying mob (health 0, not removed) is still affected by blocks: `isAffectedByBlocks` is
/// about the removal, not the health, so its landing still tramples farmland.
#[test]
fn mv_b2_a_dying_mob_still_tramples_farmland() {
    let mut world = MemoryWorld::new();
    let farmland = plank_data::blocks::default_state("minecraft:farmland").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), farmland);
        }
    }
    add(&mut world, "zombie", Vec3::new(0.5, 66.0, 0.5), |m| {
        m.living.health = 0.0;
    });
    world.step(15);
    assert_eq!(
        crate::blocks::families::state::name(world.state(BlockPos::new(0, 63, 0))),
        "minecraft:dirt"
    );
}

/// A TNT minecart at `pos`, with its fuse primed when `primed`.
fn add_tnt_cart(world: &mut MemoryWorld, pos: Vec3, primed: bool) -> i32 {
    let id = crate::entity::vehicle::minecart::spawn(
        world,
        crate::entity::vehicle::record::MinecartKind::Tnt,
        pos,
        Vec3::ZERO,
    )
    .expect("a TNT cart");
    if primed {
        crate::entity::vehicle::tnt_minecart::prime(world, id);
    }
    id
}

/// R1: `MinecartTNT.causeFallDamage` explodes first, and `explode` discards the cart;
/// `setRemoved` makes every passenger stop riding, so the `super.causeFallDamage` after it
/// finds none. A cart that is not removed (TNT explosions off, not primed) still passes the
/// fall on.
#[test]
fn mv_b2_a_removed_tnt_minecart_passes_no_fall_to_its_passengers() {
    for (primed, removed, rider_hurt) in [(true, true, false), (false, false, true)] {
        let mut world = floor_world();
        let cart = add_tnt_cart(&mut world, Vec3::new(0.5, 64.0, 0.5), primed);
        world.context().rules.tnt_explodes = false;
        let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
        ride_on(&mut world, cart, cow);
        let before = health(&world, cow);
        land_from(&mut world, cart, 5.0);
        assert_eq!(
            world.context_ref().entities.get(cart).is_none(),
            removed,
            "primed={primed}: the cart removed"
        );
        assert_eq!(
            health(&world, cow) < before,
            rider_hurt,
            "primed={primed}: the rider's fall"
        );
    }
}

/// R2: a lethal fall leaves the dead horse in the level until its death timer removes it, so
/// the rider is still a passenger when the fall is passed on (Plank does not take a dead
/// animal's riders off early).
#[test]
fn mv_b2_a_dead_horse_keeps_its_rider_for_the_fall_pass() {
    let mut world = floor_world();
    let horse = add(&mut world, "horse", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.living.health = 0.01;
    });
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    ride_on(&mut world, horse, cow);
    let before = health(&world, cow);
    land_from(&mut world, horse, 10.0);
    assert!(mob(&world, horse).living.dead);
    assert!(world.context_ref().entities.get(horse).is_some());
    assert!(health(&world, cow) < before);
}

/// R5: every stored living entity sends `LivingEntity.checkFallDamage`'s landing dust before
/// the block's `fallOn`: the block's particles at the feet, the count from the fall power and
/// the shared formula, speed 0.15.
#[test]
fn mv_b2_a_stored_living_landing_sends_landing_dust() {
    let mut world = floor_world();
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let safe = mob(&world, cow)
        .living
        .attributes
        .value("minecraft:safe_fall_distance");
    world.context().events.drain().for_each(drop);
    land_from(&mut world, cow, 5.0);
    let dusts: Vec<_> = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::world::events::WorldEvent::Particles {
                particle: crate::world::events::Particle::Block(state),
                pos,
                count,
                max_speed,
                dist,
                override_limiter,
                always_show,
            } => Some((
                *state,
                *pos,
                *count,
                *max_speed,
                *dist,
                *override_limiter,
                *always_show,
            )),
            _ => None,
        })
        .collect();
    let power = (5.0 + 1.0E-6 - safe).floor().max(0.0);
    let scale = (f64::from(0.2_f32) + power / 15.0).min(2.5);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's `(int)`")]
    let expected = (150.0 * scale) as i32;
    assert_eq!(
        dusts,
        [(
            stone(),
            [0.5, 64.0, 0.5],
            expected,
            [0.15, 0.15, 0.15],
            [0.0, 0.0, 0.0],
            false,
            false
        )]
    );
}

/// A landing on a block whose sound set has no fall event plays no block fall sound: the
/// packet would carry no valid sound id (the official plays it `ifPresent`).
#[test]
fn a_landing_on_a_block_without_a_fall_sound_plays_none() {
    let mut world = floor_world();
    world.put(
        BlockPos::new(0, 63, 0),
        plank_data::blocks::default_state("minecraft:red_shrub").unwrap(),
    );
    let zombie = add(&mut world, "zombie", Vec3::new(0.5, 64.0, 0.5), |_| {});
    land_from(&mut world, zombie, 10.0);
    // The mob's own sounds stay; the block's absent one is skipped.
    let sounds = queued_sounds(&world);
    assert!(
        sounds
            .iter()
            .all(|(sound, ..)| *sound != plank_data::sound::NO_SOUND),
        "a sound set without a fall event plays no sound: {sounds:?}"
    );
}

/// A mob's equipment runs the living enchantment effects in its tick: Frost Walker boots
/// freeze the water around the mob's feet (the location-changed run of
/// `LivingEntity.baseTick`), exactly as for a player.
#[test]
fn mob_with_frost_walker_boots_freezes_water() {
    let mut world = MemoryWorld::new();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for x in -6..=6 {
        for z in -6..=6 {
            world.put(BlockPos::new(x, 63, z), water);
        }
    }
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("frost_walker", 2)]);
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.no_ai = true;
        m.mob.equipment.set(EquipmentSlot::Feet, boots.clone());
    });
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .on_ground = true;
    world.step(1);
    let frosted = plank_data::blocks::default_state("minecraft:frosted_ice").unwrap();
    let mut count = 0;
    for x in -6..=6 {
        for z in -6..=6 {
            let at = BlockPos::new(x, 63, z);
            let dx = f64::from(x) + 0.5 - 0.5;
            let dz = f64::from(z) + 0.5 - 0.5;
            let inside = dx * dx + dz * dz < 16.0;
            assert_eq!(world.state(at) == frosted, inside, "{at:?}");
            count += usize::from(world.state(at) == frosted);
        }
    }
    assert_eq!(count, 45);
}

/// Soul Speed on a mob: the location-changed run adds the speed modifier, and the tick
/// run sends the soul particles while it moves over soul sand.
#[test]
fn mob_with_soul_speed_boots_gets_the_modifier_and_particles() {
    let mut world = MemoryWorld::new();
    let sand = plank_data::blocks::default_state("minecraft:soul_sand").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), sand);
        }
    }
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.no_ai = true;
        m.mob.equipment.set(EquipmentSlot::Feet, boots.clone());
    });
    let base = &mut world.context().entities.get_mut(cow).unwrap().base;
    base.on_ground = true;
    base.motion = Vec3::new(0.1, 0.0, 0.0);
    world.context().events.drain().for_each(drop);
    for _ in 0..5 {
        let base = &mut world.context().entities.get_mut(cow).unwrap().base;
        base.motion = Vec3::new(0.1, 0.0, 0.0);
        world.step(1);
    }
    assert!(
        mob(&world, cow).living.attributes.has_modifier(
            "minecraft:movement_speed",
            "minecraft:enchantment.soul_speed/feet"
        ),
        "the transient speed modifier is active"
    );
    let soul = crate::world::events::Particle::Simple(
        plank_items::registry::id_of("minecraft:particle_type", "minecraft:soul").unwrap(),
    );
    let bursts = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                crate::world::events::WorldEvent::Particles {
                    particle,
                    count: 0,
                    ..
                } if *particle == soul
            )
        })
        .count();
    assert_eq!(bursts, 1, "one soul burst on the periodic tick");
}

/// The wear Soul Speed puts on a mob's boots by chance while their location effects start
/// (`collectEquipmentChanges`) is part of that detection: the next one sees no change.
#[test]
fn mob_boots_worn_while_equipped_are_no_second_change() {
    let mut world = MemoryWorld::new();
    let sand = plank_data::blocks::default_state("minecraft:soul_sand").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), sand);
        }
    }
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.no_ai = true;
    });
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .on_ground = true;
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    let put = |world: &mut MemoryWorld, feet: ItemStack| {
        let entity = world.context().entities.get_mut(cow).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!("a cow is a mob");
        };
        mob.mob.equipment.set(EquipmentSlot::Feet, feet);
    };
    let step = |world: &mut MemoryWorld| {
        world.step(1);
        let entity = world.context().entities.get_mut(cow).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!("a cow is a mob");
        };
        mob.living.attributes.take_dirty()
    };
    // With no player near, the mob does not tick every tick: 40 ticks hold two of its own.
    let settle =
        |world: &mut MemoryWorld| -> Vec<String> { (0..40).flat_map(|_| step(world)).collect() };
    let mut worn = 0;
    // The wear is a chance, so the rounds go on until worn boots were seen.
    for round in 0..2000 {
        if round >= 20 && worn >= 2 {
            break;
        }
        put(&mut world, ItemStack::EMPTY);
        settle(&mut world);
        put(&mut world, boots.clone());
        let equipped = (0..40)
            .map(|_| step(&mut world))
            .find(|names| !names.is_empty())
            .expect("the mob ticked");
        assert!(equipped.iter().any(|name| name == "minecraft:armor"));
        let feet = mob(&world, cow).mob.equipment.get(EquipmentSlot::Feet);
        worn += i32::from(feet.damage() > 0);
        assert_eq!(settle(&mut world), Vec::<String>::new());
    }
    assert!(worn > 0, "the boots never wore, nothing was proven");
}

/// Boots that break while their effects start on a mob: break event, their modifiers off in
/// that tick, and the viewers' memory set so the emptied slot is sent.
#[test]
fn mob_boots_that_break_as_their_effects_start_leave_nothing_behind() {
    let mut world = MemoryWorld::new();
    let sand = plank_data::blocks::default_state("minecraft:soul_sand").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), sand);
        }
    }
    let cow = add(&mut world, "cow", Vec3::new(0.5, 63.875, 0.5), |m| {
        m.mob.no_ai = true;
    });
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .on_ground = true;
    let mut boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    boots.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(boots.max_damage().unwrap() - 1),
    );
    let change = |world: &mut MemoryWorld, feet: Option<ItemStack>| {
        let entity = world.context().entities.get_mut(cow).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!("a cow is a mob");
        };
        if let Some(feet) = feet {
            mob.mob.equipment.set(EquipmentSlot::Feet, feet);
            mob.mob
                .last_sent_equipment
                .set(EquipmentSlot::Feet, ItemStack::EMPTY);
        }
        mob.living.attributes.take_dirty()
    };
    for _ in 0..4000 {
        change(&mut world, Some(ItemStack::EMPTY));
        world.step(40);
        change(&mut world, Some(boots.clone()));
        world.context().events.entities.take();
        let mut dirty = Vec::new();
        for _ in 0..40 {
            world.step(1);
            dirty = change(&mut world, None);
            if !dirty.is_empty() {
                break;
            }
        }
        let state = &mob(&world, cow).mob;
        if !state.equipment.get(EquipmentSlot::Feet).is_empty() {
            continue;
        }
        assert!(dirty.iter().any(|name| name == "minecraft:armor"));
        let armor = mob(&world, cow).living.attributes.value("minecraft:armor");
        assert!(armor.abs() < f64::EPSILON, "the boots' armor left: {armor}");
        assert_eq!(*state.last_sent_equipment.get(EquipmentSlot::Feet), boots);
        let breaks = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    crate::entity::events::EntityEvent::EntityEvent { event: 52, .. }
                )
            })
            .count();
        assert_eq!(breaks, 1);
        return;
    }
    panic!("the boots never broke, nothing was proven");
}

/// A mob's Soul Speed modifier follows its boots: picked up (equipped) while standing on
/// soul sand it activates without a block change, and removed with the boots.
#[test]
fn mob_soul_speed_modifier_follows_equipping_and_removing_the_boots() {
    let mut world = MemoryWorld::new();
    let sand = plank_data::blocks::default_state("minecraft:soul_sand").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), sand);
        }
    }
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.no_ai = true;
    });
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .on_ground = true;
    let has = |world: &MemoryWorld| {
        mob(world, cow).living.attributes.has_modifier(
            "minecraft:movement_speed",
            "minecraft:enchantment.soul_speed/feet",
        )
    };
    // Bare feet tick to settle in the block, then the boots go on.
    world.step(1);
    assert!(!has(&world));
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        EntityKind::Mob(mob) => {
            mob.mob.equipment.set(EquipmentSlot::Feet, boots);
        }
        _ => unreachable!(),
    }
    world.step(1);
    assert!(has(&world), "equipping activates Soul Speed at once");
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        EntityKind::Mob(mob) => {
            mob.mob.equipment.set(EquipmentSlot::Feet, ItemStack::EMPTY);
        }
        _ => unreachable!(),
    }
    world.step(1);
    assert!(!has(&world), "removing the boots deactivates Soul Speed");
}

/// A mob landing reruns its location-based enchantment effects
/// (`checkFallDamage`'s `onChangedBlock`), even inside the same block: a Frost
/// Walker cow already settled in its block refreezes on landing.
#[test]
fn mob_landing_reruns_location_effects() {
    let mut world = MemoryWorld::new();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for x in -6..=6 {
        for z in -6..=6 {
            world.put(BlockPos::new(x, 63, z), water);
        }
    }
    let boots = crate::loot::tests::tool("minecraft:diamond_boots", &[("frost_walker", 2)]);
    let cow = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.no_ai = true;
        m.mob.equipment.set(EquipmentSlot::Feet, boots.clone());
    });
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .on_ground = true;
    // The cow has already run its location effects in this block.
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        EntityKind::Mob(mob) => mob.mob.last_block = Some(BlockPos::new(0, 64, 0)),
        _ => unreachable!(),
    }
    land_from(&mut world, cow, 2.0);
    let frosted = plank_data::blocks::default_state("minecraft:frosted_ice").unwrap();
    assert_eq!(
        world.state(BlockPos::new(0, 63, 0)),
        frosted,
        "the landing froze the water under the cow"
    );
}

/// `SynchedEntityData.set` leaves an unchanged default alone: the first ticks of a mob send
/// no flag, pose or counter that still holds its class's value.
#[test]
fn a_first_tick_sends_no_value_at_its_default() {
    for (name, slots) in [
        ("zombie", &["DATA_DROWNED_CONVERSION_ID"][..]),
        ("husk", &["DATA_DROWNED_CONVERSION_ID"]),
        ("skeleton", &["DATA_STRAY_CONVERSION_ID"]),
        ("strider", &["DATA_SUFFOCATING"]),
        ("piglin", &["DATA_IS_DANCING"]),
        ("cat", &["DATA_POSE"]),
        ("warden", &["CLIENT_ANGER_LEVEL"]),
    ] {
        let mut world = floor_world();
        if name == "strider" {
            // In lava a strider is not suffocating.
            let lava = plank_data::blocks::default_state("minecraft:lava").unwrap();
            for x in -1..=1 {
                for z in -1..=1 {
                    world.put(BlockPos::new(x, 64, z), lava);
                }
            }
        }
        let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |_| {});
        let type_id = type_of(name);
        let mut players = std::mem::take(world.memory_players_mut());
        for _ in 0..3 {
            tick(&mut world, &mut players, id);
        }
        let entity = world.context().entities.get_mut(id).unwrap();
        let sent = entity.base.data.pack_dirty_typed(type_id);
        for slot in slots {
            let index = crate::entity::data::index(type_id, slot).unwrap();
            assert!(
                sent.iter().all(|(i, _)| *i != index),
                "{name} {slot}: {sent:?}"
            );
        }
    }
}

/// A landing plays the fall sound of the block 0.2 below at half its volume and three
/// quarters of its pitch, and nothing over air.
#[test]
fn the_fall_sound_is_the_block_below_at_reduced_volume_and_pitch() {
    let mut world = floor_world();
    let on = add(&mut world, "cow", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let above = add(&mut world, "cow", Vec3::new(0.5, 70.0, 0.5), |_| {});
    world.context().events.entities.take();

    block_fall_sound(&mut world, above);
    assert!(world.context().events.entities.take().is_empty());

    block_fall_sound(&mut world, on);
    let sounds = world.context().events.entities.take();
    let [
        crate::entity::events::EntityEvent::Sound {
            sound,
            volume,
            pitch,
            ..
        },
    ] = sounds.as_slice()
    else {
        panic!("one sound: {sounds:?}");
    };
    let stone = plank_data::physics::state(stone()).unwrap().sound_type();
    assert_eq!(Some(*sound), stone.fall_event());
    assert_eq!(*volume, stone.volume * 0.5);
    assert_eq!(*pitch, stone.pitch * 0.75);
}

/// A sealed stone basin around x, z 0, full of water from y 64 to 69 under a stone lid.
fn covered_basin() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for x in -4_i32..=4 {
        for z in -4_i32..=4 {
            for y in 63..=70 {
                let wall = x.abs() == 4 || z.abs() == 4 || y == 63 || y == 70;
                world.put(BlockPos::new(x, y, z), if wall { stone() } else { water });
            }
        }
    }
    world
}

/// The air of a mob with 100 left after one air tick with its eyes under water.
fn air_after_a_tick_under_water(name: &str, baby: bool) -> i32 {
    let mut world = covered_basin();
    let id = add(&mut world, name, Vec3::new(0.5, 65.0, 0.5), |_| {});
    let entity = world.context().entities.get_mut(id).unwrap();
    if baby {
        crate::entity::mob::kinds::happy_ghast::set_baby(entity);
    }
    entity.base.air = 100;
    tick_air(&mut world, id, Vec3::new(0.5, 66.3, 0.5));
    world.context_ref().entities.get(id).unwrap().base.air
}

/// The control: an ordinary land animal and a grown happy ghast lose one point of air.
#[test]
fn land_mobs_lose_air_under_water() {
    assert_eq!(air_after_a_tick_under_water("cow", false), 99);
    assert_eq!(air_after_a_tick_under_water("happy_ghast", false), 99);
}

/// An iron golem never loses air (`IronGolem.decreaseAirSupply`).
#[test]
fn an_iron_golem_keeps_its_air_under_water() {
    assert_eq!(air_after_a_tick_under_water("iron_golem", false), 100);
}

/// An iron golem that stays under water for 100 seconds is unhurt.
#[test]
fn an_iron_golem_does_not_drown() {
    let mut world = covered_basin();
    let id = add(&mut world, "iron_golem", Vec3::new(0.5, 64.0, 0.5), |_| {});
    let before = mob(&world, id).living.health;
    for _ in 0..2000 {
        world.step(1);
        assert!(
            world.context_ref().entities.get(id).is_some(),
            "the golem drowned"
        );
    }
    assert_eq!(mob(&world, id).living.health.to_bits(), before.to_bits());
}

/// A baby happy ghast breathes under water (`HappyGhast.canBreatheUnderwater`): its air
/// refills by 4.
#[test]
fn a_ghastling_breathes_under_water() {
    assert_eq!(air_after_a_tick_under_water("happy_ghast", true), 104);
}

/// A dolphin with its eyes in the air has its whole 4800 back at once
/// (`Dolphin.increaseAirSupply`).
#[test]
fn a_dolphin_takes_a_full_breath_at_the_surface() {
    let mut world = MemoryWorld::new();
    let id = add(&mut world, "dolphin", Vec3::new(0.5, 64.0, 0.5), |_| {});
    world.context().entities.get_mut(id).unwrap().base.air = 1000;
    tick_air(&mut world, id, Vec3::new(0.5, 64.3, 0.5));
    let air = world.context_ref().entities.get(id).unwrap().base.air;
    assert_eq!(air, 4800);
}

/// A sulfur cube with a block in it breathes under water (`SulfurCube.canBreatheUnderwater`);
/// an empty one does not.
#[test]
fn a_sulfur_cube_with_a_block_breathes_under_water() {
    assert_eq!(air_after_a_tick_under_water("sulfur_cube", false), 99);
    let mut world = covered_basin();
    let id = add(&mut world, "sulfur_cube", Vec3::new(0.5, 65.0, 0.5), |m| {
        let Species::SulfurCube(cube) = &mut m.species else {
            panic!("not a sulfur cube")
        };
        cube.has_body = true;
    });
    world.context().entities.get_mut(id).unwrap().base.air = 100;
    tick_air(&mut world, id, Vec3::new(0.5, 66.3, 0.5));
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 104);
}

/// An axolotl out of water and rain loses a point of air a tick and dries out below -19
/// (`Axolotl.handleAirSupply`); in water its 6000 are back at once.
#[test]
fn an_axolotl_dries_out_on_land() {
    let mut world = floor_world();
    let id = add(&mut world, "axolotl", Vec3::new(0.5, 64.0, 0.5), |_| {});
    crate::entity::mob::kinds::after_base_tick(&mut world, id, 100, false);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 99);
    let health = mob(&world, id).living.health;
    crate::entity::mob::kinds::after_base_tick(&mut world, id, -19, false);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 0);
    assert_eq!(
        mob(&world, id).living.health.to_bits(),
        (health - 2.0).to_bits()
    );
    crate::entity::mob::kinds::after_base_tick(&mut world, id, 0, true);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 6000);
}

/// Only the nautilus dries out on land; the zombie nautilus, which is undead, does not.
#[test]
fn a_zombie_nautilus_keeps_its_air_on_land() {
    let mut world = floor_world();
    for (name, left) in [("nautilus", 99), ("zombie_nautilus", 100)] {
        let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |_| {});
        world.context().entities.get_mut(id).unwrap().base.air = 100;
        crate::entity::mob::kinds::after_base_tick(&mut world, id, 100, false);
        let air = world.context_ref().entities.get(id).unwrap().base.air;
        assert_eq!(air, left, "{name}");
    }
}

/// A dolphin without AI keeps its whole air and its moistness (`Dolphin.tick`).
#[test]
fn a_dolphin_without_ai_stays_moist_on_land() {
    let mut world = floor_world();
    let id = add(&mut world, "dolphin", Vec3::new(0.5, 64.0, 0.5), |m| {
        m.mob.no_ai = true;
    });
    world.context().entities.get_mut(id).unwrap().base.air = 100;
    world.step(20);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 4800);
    let Species::Dolphin(dolphin) = &mob(&world, id).species else {
        panic!("not a dolphin")
    };
    assert_eq!(dolphin.moistness, 2400);
}

/// The sun leaves an undead mount with armour on its body alone; one without armour burns.
#[test]
fn armour_on_the_body_keeps_undead_mounts_from_burning() {
    let mut burning = Vec::new();
    for (name, armour) in [
        ("zombie_horse", "minecraft:iron_horse_armor"),
        ("zombie_nautilus", "minecraft:iron_nautilus_armor"),
    ] {
        for armoured in [false, true] {
            let mut world = sun_world(true);
            let piece = ItemStack::of(ItemId::from_name(armour).unwrap(), 1);
            let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |m| {
                if armoured {
                    m.mob.equipment.set(EquipmentSlot::Body, piece);
                }
            });
            world.context().entity_random.set_seed(3);
            run_sunburn(&mut world, id, 400);
            let base = &world.context_ref().entities.get(id).unwrap().base;
            if base.remaining_fire_ticks > 0 {
                burning.push((name, armoured));
            }
        }
    }
    assert_eq!(
        burning,
        [("zombie_horse", false), ("zombie_nautilus", false)],
        "(mount, with armour) set on fire by the sun"
    );
}

/// The piece in the slot that protects takes the sun's wear and breaks with that slot's
/// event: the body for the undead horse and nautilus, the head for a skeleton. A helmet does
/// not protect the former.
#[test]
fn the_slot_that_protects_wears_and_breaks() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            for (name, slot, armour, broke) in [
                (
                    "zombie_horse",
                    EquipmentSlot::Body,
                    "minecraft:wolf_armor",
                    65,
                ),
                (
                    "zombie_nautilus",
                    EquipmentSlot::Body,
                    "minecraft:wolf_armor",
                    65,
                ),
                (
                    "skeleton",
                    EquipmentSlot::Head,
                    "minecraft:leather_helmet",
                    HEAD_BREAK_EVENT,
                ),
            ] {
                let piece = ItemStack::of(ItemId::from_name(armour).unwrap(), 1);
                let mut world = sun_world(true);
                let worn = piece.clone();
                let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |m| {
                    m.mob.equipment.set(slot, worn);
                });
                world.context().entity_random.set_seed(3);
                run_sunburn(&mut world, id, 400);
                assert!(
                    mob(&world, id).mob.equipment.get(slot).damage() > 0,
                    "{name}"
                );
                let base = &world.context_ref().entities.get(id).unwrap().base;
                assert!(base.remaining_fire_ticks <= 0, "{name}");

                // Worn out, it breaks; the next burn tick finds the slot empty.
                let mut worn = piece.clone();
                let most = worn.max_damage().unwrap();
                worn.set(ComponentType::DAMAGE, ComponentValue::Int(most - 1));
                let mut world = sun_world(true);
                let id = add(&mut world, name, Vec3::new(0.5, 64.0, 0.5), |m| {
                    m.mob.equipment.set(slot, worn);
                });
                world.context().entity_random.set_seed(3);
                run_sunburn(&mut world, id, 400);
                assert!(mob(&world, id).mob.equipment.get(slot).is_empty(), "{name}");
                let events = world.context().events.entities.take();
                assert!(
                    events.iter().any(|event| matches!(
                        event,
                        EntityEvent::EntityEvent { id: of, event } if *of == id && *event == broke
                    )),
                    "{name}: {events:?}"
                );
                let base = &world.context_ref().entities.get(id).unwrap().base;
                assert_eq!(base.remaining_fire_ticks, 160, "{name}");
            }

            let mut world = sun_world(true);
            let helmet = ItemStack::of(ItemId::from_name("minecraft:leather_helmet").unwrap(), 1);
            let id = add(&mut world, "zombie_horse", Vec3::new(0.5, 64.0, 0.5), |m| {
                m.mob.equipment.set(EquipmentSlot::Head, helmet);
            });
            world.context().entity_random.set_seed(3);
            run_sunburn(&mut world, id, 400);
            let base = &world.context_ref().entities.get(id).unwrap().base;
            assert_eq!(base.remaining_fire_ticks, 160);
            assert_eq!(
                mob(&world, id)
                    .mob
                    .equipment
                    .get(EquipmentSlot::Head)
                    .damage(),
                0
            );
        });
    }
}

/// Leather horse armour is a freeze immune wearable on the body: a horse that wears it does
/// not freeze in powder snow, one bare or in iron armour does.
#[test]
fn leather_horse_armour_keeps_a_horse_from_freezing() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            for (armour, expected) in [
                (Some("minecraft:leather_horse_armor"), 0),
                (Some("minecraft:iron_horse_armor"), 100),
                (None, 100),
            ] {
                let mut world = floor_world();
                world.put(BlockPos::new(0, 64, 0), powder());
                let piece = armour.map(|name| ItemStack::of(ItemId::from_name(name).unwrap(), 1));
                let id = add(&mut world, "horse", Vec3::new(0.5, 64.0, 0.5), |m| {
                    m.mob.no_ai = true;
                    if let Some(piece) = piece {
                        m.mob.equipment.set(EquipmentSlot::Body, piece);
                    }
                });
                world.step(100);
                let base = &world.context_ref().entities.get(id).unwrap().base;
                assert_eq!(base.ticks_frozen, expected, "{version} {armour:?}");
            }
        });
    }
}
