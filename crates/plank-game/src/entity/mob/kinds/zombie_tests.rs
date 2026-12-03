//! ZS's zombie and husk suite: goal wiring, doors, babies, reinforcements, hunger and the
//! drowning conversions.

use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::path::evaluator::NodeEvaluator;
use crate::entity::mob::state::MobState;
use crate::entity::players::NoPlayers;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn names(selector: &GoalSelector) -> Vec<(i32, &'static str)> {
    selector
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect()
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

fn mobs(world: &MemoryWorld) -> Vec<i32> {
    let mut ids: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Mob(_)))
        .map(|e| e.base.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// A8.1: the goals and targets in vanilla's insertion order (the oracle's `U` lines).
#[test]
fn goals_follow_the_insertion_order() {
    for name in ["minecraft:zombie", "minecraft:husk"] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(name, AT);
        let ai = mob(&world, id).ai.as_deref().expect("the AI");
        assert_eq!(
            names(&ai.goals),
            vec![
                (4, "ZombieAttackTurtleEggGoal"),
                (8, "LookAtPlayerGoal"),
                (8, "RandomLookAroundGoal"),
                (2, "SpearUseGoal"),
                (3, "ZombieAttackGoal"),
                (6, "MoveThroughVillageGoal"),
                (7, "WaterAvoidingRandomStrollGoal"),
            ],
            "{name}"
        );
        assert_eq!(
            names(&ai.targets),
            vec![
                (1, "HurtByTargetGoal"),
                (2, "NearestAttackableTargetGoal"),
                (3, "NearestAttackableTargetGoal"),
                (3, "NearestAttackableTargetGoal"),
                (5, "NearestAttackableTargetGoal"),
            ],
            "{name}"
        );
    }
}

/// `setCanBreakDoors(true)` appends `BreakDoorGoal` at priority 1 once (when the mob is
/// added) and lets the navigation open doors; false removes it.
#[test]
fn door_breaking_appends_and_removes_the_goal() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:zombie", AT);
    mob_mut(&mut world, id)
        .species
        .zombie_mut()
        .unwrap()
        .can_break_doors = true;
    spawn::on_added(&mut world, id);
    spawn::on_added(&mut world, id);
    let ai = mob(&world, id).ai.as_deref().unwrap();
    let doors: Vec<_> = names(&ai.goals)
        .into_iter()
        .filter(|(_, n)| *n == "BreakDoorGoal")
        .collect();
    assert_eq!(doors, vec![(1, "BreakDoorGoal")]);
    assert!(matches!(
        ai.goals.goals.last().map(|w| &w.goal),
        Some(GoalKind::BreakDoor(goal)) if goal.difficulties == 1 << 3
    ));
    assert!(ai.navigation.evaluator().flags().can_open_doors);
    let record = mob_mut(&mut world, id);
    record.species.zombie_mut().unwrap().can_break_doors = false;
    let mob = &mut *record;
    sync_door_goal(mob.ai.as_deref_mut().unwrap(), &mut mob.species);
    let ai = mob.ai.as_deref().unwrap();
    assert!(names(&ai.goals).iter().all(|(_, n)| *n != "BreakDoorGoal"));
    assert!(!ai.navigation.evaluator().flags().can_open_doors);
}

/// `setBaby(true)`: the flag and its synched value, the transient +50% speed, the baby box.
#[test]
fn set_baby_adds_the_speed_bonus_and_the_baby_box() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:husk", AT);
    let entity = world.context().entities.get_mut(id).unwrap();
    set_baby(entity, true);
    assert!((entity.base.width - 0.49).abs() < 1e-6);
    assert!((entity.base.height - 0.98).abs() < 1e-6);
    let slot = index(entity.base.type_id, "DATA_BABY_ID").unwrap();
    assert_eq!(entity.base.data.get(slot), Some(&DataValue::Boolean(true)));
    let EntityKind::Mob(record) = &entity.kind else {
        unreachable!()
    };
    assert!(record.is_baby());
    let speed = record.living.attributes.value(MOVEMENT_SPEED);
    let base = record.living.attributes.base(MOVEMENT_SPEED);
    assert!((speed - base * 1.5).abs() < 1e-9, "{speed} vs {base}");
    set_baby(entity, false);
    let EntityKind::Mob(record) = &entity.kind else {
        unreachable!()
    };
    assert!(!record.is_baby());
    assert!(
        !record
            .living
            .attributes
            .has_modifier(MOVEMENT_SPEED, BABY_SPEED)
    );
}

fn hard_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 3;
    world.context().environment.day_time = 18_000;
    world
}

fn hit_by(world: &mut MemoryWorld, zombie: i32, attacker: i32) {
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.causing = Some(EntityRef::Stored(attacker));
    source.direct = Some(EntityRef::Stored(attacker));
    let outcome = HurtOutcome {
        hurt: true,
        ..HurtOutcome::default()
    };
    with_cx(world, zombie, |cx| on_hurt(cx, &source, &outcome));
}

/// Reinforcements: the chance roll, then the new zombie's constructor draws before the search,
/// then six `E` draws per spot; with no valid floor all 50 spots fail and nothing spawns.
#[test]
fn reinforcement_draws_fifty_spots_without_a_floor() {
    let mut world = hard_world();
    let zombie = world.add_mob("minecraft:zombie", AT);
    let attacker = world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
    mob_mut(&mut world, zombie)
        .living
        .attributes
        .set_base(SPAWN_REINFORCEMENTS, 1.0);
    world.seed_randoms(77, 78, 79);
    hit_by(&mut world, zombie, attacker);
    let mut expected = JavaRandom::new(77);
    assert!(expected.next_float() < 1.0);
    insecure_uuid(&mut expected);
    expected.next_float();
    for _ in 0..150 {
        expected.next_int(34);
        expected.next_int(3);
    }
    assert_eq!(
        world.context().entity_random.next_long(),
        expected.next_long()
    );
    assert_eq!(mobs(&world), vec![zombie, attacker]);
}

/// No roll at all below hard, nor without a target.
#[test]
fn reinforcements_need_hard_and_a_target() {
    let mut world = hard_world();
    world.context().environment.difficulty = 2;
    let zombie = world.add_mob("minecraft:zombie", AT);
    let attacker = world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
    world.seed_randoms(5, 6, 7);
    hit_by(&mut world, zombie, attacker);
    assert_eq!(
        world.context().entity_random.next_long(),
        JavaRandom::new(5).next_long()
    );
}

#[test]
fn reinforcements_obey_both_spawn_game_rules_without_a_draw() {
    for disabled in ["spawn_mobs", "spawn_monsters"] {
        let mut world = hard_world();
        match disabled {
            "spawn_mobs" => world.context().rules.spawn_mobs = false,
            "spawn_monsters" => world.context().rules.spawn_monsters = false,
            _ => unreachable!(),
        }
        let zombie = world.add_mob("minecraft:zombie", AT);
        let attacker = world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
        mob_mut(&mut world, zombie)
            .living
            .attributes
            .set_base(SPAWN_REINFORCEMENTS, 1.0);
        world.seed_randoms(5, 6, 7);

        hit_by(&mut world, zombie, attacker);

        assert_eq!(
            world.context().entity_random.next_long(),
            JavaRandom::new(5).next_long(),
            "{disabled}"
        );
        assert_eq!(mobs(&world), vec![zombie, attacker], "{disabled}");
    }
}

/// A dark stone floor: the first good spot gets a zombie of the same type targeting the
/// attacker; the caller's charge drops by 0.05 and the callee gets −0.05.
#[test]
fn reinforcement_spawns_on_a_dark_floor() {
    let mut world = hard_world();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -42..=42 {
        for z in -42..=42 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.fill_sky_light(0);
    let zombie = world.add_mob("minecraft:zombie", AT);
    let attacker = world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
    mob_mut(&mut world, zombie)
        .living
        .attributes
        .set_base(SPAWN_REINFORCEMENTS, 1.0);
    world.seed_randoms(1, 2, 3);
    hit_by(&mut world, zombie, attacker);
    let all = mobs(&world);
    assert_eq!(all.len(), 3, "one reinforcement");
    let new = *all
        .iter()
        .find(|id| **id != zombie && **id != attacker)
        .unwrap();
    let entity = world.context_ref().entities.get(new).unwrap();
    assert_eq!(entity.base.type_id, world_type("minecraft:zombie"));
    assert!((entity.base.pos.y - 64.0).abs() < 1e-9);
    assert_eq!(
        mob(&world, new).mob.target,
        Some(EntityRef::Stored(attacker))
    );
    let caller = &mob(&world, zombie).living.attributes;
    assert_eq!(
        caller
            .modifier(SPAWN_REINFORCEMENTS, CALLER_CHARGE)
            .map(|m| m.amount),
        Some(-0.05)
    );
    let callee = &mob(&world, new).living.attributes;
    assert_eq!(
        callee
            .modifier(SPAWN_REINFORCEMENTS, CALLEE_CHARGE)
            .map(|m| m.amount),
        Some(f64::from(-0.05_f32))
    );
}

/// `Zombie.hurtServer` rolls its reinforcements once the living `hurtServer` returned: a
/// killing hit's death (`EntityDied`) comes before the reinforcement's spawn.
#[test]
fn reinforcement_rolls_after_the_death_sequence() {
    let mut world = hard_world();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -42..=42 {
        for z in -42..=42 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.fill_sky_light(0);
    world.context().hooks = Arc::new(RecordingHooks::new());
    let zombie = world.add_mob("minecraft:zombie", AT);
    let attacker = world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
    let killed = mob_mut(&mut world, zombie);
    killed.living.attributes.set_base(SPAWN_REINFORCEMENTS, 1.0);
    killed.living.health = 1.0;
    world.seed_randoms(1, 2, 3);
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.causing = Some(EntityRef::Stored(attacker));
    source.direct = Some(EntityRef::Stored(attacker));
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, zombie, &source, 5.0);
    assert!(outcome.died);
    let order: Vec<&str> = world
        .context_ref()
        .events
        .observed
        .iter()
        .filter_map(|o| match o {
            crate::hooks::Observed::EntityDied { entity, .. } if *entity == zombie => Some("died"),
            crate::hooks::Observed::EntitySpawned { .. } => Some("spawned"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["died", "spawned"]);
}

fn world_type(name: &str) -> i32 {
    crate::entity::types::type_id(name).unwrap()
}

/// The placement rule: a stone floor with air above passes; glass, magma, air or a full
/// block in the way fail.
#[test]
fn placement_rule_floors() {
    let mut world = MemoryWorld::new();
    let state = |name: &str| plank_data::blocks::default_state(name).unwrap();
    let zombie = world_type("minecraft:zombie");
    let at = BlockPos::new(5, 64, 5);
    world.put(BlockPos::new(5, 63, 5), state("minecraft:stone"));
    assert!(spawn_position_ok(&world, zombie, at));
    for floor in ["minecraft:glass", "minecraft:magma_block", "minecraft:air"] {
        world.put(BlockPos::new(5, 63, 5), state(floor));
        assert!(!spawn_position_ok(&world, zombie, at), "{floor}");
    }
    world.put(BlockPos::new(5, 63, 5), state("minecraft:soul_sand"));
    assert!(spawn_position_ok(&world, zombie, at));
    world.put(BlockPos::new(5, 65, 5), state("minecraft:stone"));
    assert!(!spawn_position_ok(&world, zombie, at));
}

fn put_water(world: &mut MemoryWorld) {
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for y in 64..=66 {
        world.put(BlockPos::new(0, y, 0), water);
    }
}

fn converting(world: &MemoryWorld, id: i32) -> bool {
    mob(world, id)
        .species
        .zombie()
        .is_some_and(|z| z.drowning.converting)
}

/// M3.2: a husk with its eyes in water starts converting after 600 ticks and becomes a zombie
/// 301 ticks later (level event 1041; the husk is discarded, the zombie keeps its place and
/// equipment).
#[test]
fn husk_converts_into_a_zombie() {
    let mut world = MemoryWorld::new();
    put_water(&mut world);
    let husk = world.add_mob("minecraft:husk", AT);
    let sword = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:iron_sword").unwrap(),
        1,
    );
    mob_mut(&mut world, husk)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, sword.clone());
    for _ in 0..600 {
        with_cx(&mut world, husk, super::super::husk::ai_step);
    }
    assert!(converting(&world, husk));
    let slot = index(world_type("minecraft:husk"), "DATA_DROWNED_CONVERSION_ID").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(husk)
            .unwrap()
            .base
            .data
            .get(slot),
        Some(&DataValue::Boolean(true))
    );
    for _ in 0..300 {
        with_cx(&mut world, husk, super::super::husk::ai_step);
    }
    assert!(world.context_ref().entities.get(husk).is_some());
    with_cx(&mut world, husk, super::super::husk::ai_step);
    assert!(world.context_ref().entities.get(husk).is_none());
    let all = mobs(&world);
    assert_eq!(all.len(), 1);
    let zombie = world.context_ref().entities.get(all[0]).unwrap();
    assert_eq!(zombie.base.type_id, world_type("minecraft:zombie"));
    assert_eq!(zombie.base.pos, AT);
    assert_eq!(
        mob(&world, all[0])
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand),
        &sword
    );
    let events: Vec<i32> = world
        .context()
        .events
        .drain()
        .filter_map(|e| match e {
            WorldEvent::LevelEvent { event, .. } => Some(event),
            _ => None,
        })
        .collect();
    assert!(events.contains(&1041), "{events:?}");
}

/// Paper: a cancelled `entity.transform` keeps the husk and resets the conversion time.
#[test]
fn cancelled_transform_resets_the_timer() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityTransform, Answer::Cancel);
    world.context().hooks = hooks.clone();
    put_water(&mut world);
    let husk = world.add_mob("minecraft:husk", AT);
    for _ in 0..901 {
        with_cx(&mut world, husk, super::super::husk::ai_step);
    }
    assert_eq!(hooks.calls_of(HookId::EntityTransform).len(), 1);
    assert!(world.context_ref().entities.get(husk).is_some());
    assert_eq!(
        mob(&world, husk)
            .species
            .zombie()
            .unwrap()
            .drowning
            .conversion_time,
        300
    );
}

/// Design D11: the zombie's drowned conversion draws (the drowned's constructor and
/// `handleAttributes`) and spawns nothing; the zombie stays and the timer resets.
#[test]
fn drowned_conversion_draws_and_spawns_nothing() {
    let mut world = MemoryWorld::new();
    put_water(&mut world);
    let zombie = world.add_mob("minecraft:zombie", AT);
    for _ in 0..900 {
        with_cx(&mut world, zombie, ai_step);
    }
    world.seed_randoms(9, 9, 9);
    with_cx(&mut world, zombie, ai_step);
    assert_eq!(mobs(&world), vec![zombie]);
    assert_eq!(
        mob(&world, zombie)
            .species
            .zombie()
            .unwrap()
            .drowning
            .conversion_time,
        300
    );
    let mut expected = JavaRandom::new(9);
    insecure_uuid(&mut expected);
    expected.next_float();
    expected.next_double();
    expected.next_double();
    expected.next_double();
    expected.next_float();
    assert_eq!(
        world.context().entity_random.next_long(),
        expected.next_long()
    );
}

/// Out of water the affliction time is −1 and nothing converts.
#[test]
fn leaving_the_water_resets_the_tracker() {
    let mut world = MemoryWorld::new();
    let zombie = world.add_mob("minecraft:zombie", AT);
    with_cx(&mut world, zombie, ai_step);
    let tracker = mob(&world, zombie).species.zombie().unwrap().drowning;
    assert_eq!(tracker.affliction_time, -1);
    assert!(!tracker.converting);
}

/// M3.2: a husk's hit with an empty hand gives Hunger for `140 × (int) effective difficulty`.
#[test]
fn husk_hit_gives_hunger() {
    let mut world = hard_world();
    let husk = world.add_mob("minecraft:husk", AT);
    let cow = world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    let hit = with_cx(&mut world, husk, |cx| {
        crate::entity::mob::attack::do_hurt_target(cx, EntityRef::Stored(cow))
    });
    assert!(hit);
    let hunger = u32::from(plank_data::effects::mob_effect_id("minecraft:hunger").unwrap());
    let effective =
        crate::world::difficulty::DifficultyInstance::at(&world, BlockPos::new(0, 64, 0))
            .effective_difficulty();
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let duration = 140 * (effective as i32);
    let effect = mob(&world, cow)
        .living
        .effects
        .iter()
        .find(|e| e.effect == hunger)
        .cloned();
    assert_eq!(effect.map(|e| e.duration), Some(duration));
    // A zombie's hit gives none.
    let zombie = world.add_mob("minecraft:zombie", AT);
    let pig = world.add_mob("minecraft:cow", Vec3::new(-0.5, 64.0, 0.5));
    with_cx(&mut world, zombie, |cx| {
        crate::entity::mob::attack::do_hurt_target(cx, EntityRef::Stored(pig))
    });
    assert!(
        mob(&world, pig)
            .living
            .effects
            .iter()
            .all(|e| e.effect != hunger)
    );
}

/// The sound sets and the baby zombie's experience (Paper resets `xpReward`: 12 every time).
#[test]
fn sounds_and_experience() {
    let mob = Mob {
        living: crate::living::LivingState::new_mob(world_type("minecraft:zombie")),
        mob: MobState::default(),
        species: Species::for_type(world_type("minecraft:zombie")),
        ai: None,
    };
    let set = sounds(&mob, world_type("minecraft:zombie"));
    assert_eq!(set.step, sound("minecraft:entity.zombie.step"));
    assert!(set.ambient.is_some() && set.hurt.is_some() && set.death.is_some());
    let husk = super::super::husk::sounds(&mob, world_type("minecraft:husk"));
    assert_eq!(husk.ambient, sound("minecraft:entity.husk.ambient"));
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:zombie", AT);
    set_baby(world.context().entities.get_mut(id).unwrap(), true);
    for _ in 0..2 {
        assert_eq!(with_cx(&mut world, id, experience_reward), 12);
    }
}

/// An armoured zombie's helmet reaches its attributes with `detectEquipmentUpdates` (its
/// first tick, after the pairing: adding it leaves them alone) and leaves them when it is
/// taken off.
#[test]
fn worn_armour_reaches_the_attributes() {
    use crate::attribute::definitions::names;
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:zombie", AT);
    let base = mob(&world, id).living.attributes.value(names::ARMOR);
    let helmet = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:iron_helmet").unwrap(),
        1,
    );
    mob_mut(&mut world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Head, helmet);
    spawn::on_added(&mut world, id);
    assert_eq!(mob(&world, id).living.attributes.value(names::ARMOR), base);
    crate::entity::mob::equipment::apply_attribute_changes(mob_mut(&mut world, id));
    let attributes = &mob(&world, id).living.attributes;
    assert_eq!(attributes.value(names::ARMOR), base + 2.0);
    assert!(attributes.has_attribute(names::ARMOR_TOUGHNESS));
    mob_mut(&mut world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Head, plank_items::ItemStack::EMPTY);
    crate::entity::mob::equipment::apply_attribute_changes(mob_mut(&mut world, id));
    assert_eq!(mob(&world, id).living.attributes.value(names::ARMOR), base);
}
