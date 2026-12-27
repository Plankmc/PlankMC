//! CU's suite: the magma cube, the sulfur cube (archetypes, swallowing, fuse, contact damage,
//! push, knockback, buckets, shearing, splitting) and the oozing effect.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "test data"
)]

use std::sync::Arc;

use plank_data::GameVersion;
use plank_data::game_data::select_version;
use plank_items::components::ComponentValue;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::archetype::{self, ARCHETYPES};
use super::*;
use crate::entity::ai::goal::selector::GoalSelector;
use crate::entity::item::{self, SpawnSpec};
use crate::entity::mob::kinds::magma_cube;
use crate::entity::mob::spawn;
use crate::entity::players::NoPlayers;
use crate::hooks::Observed;
use crate::living::effects::MobEffectInstance;
use crate::util::uuid::insecure_uuid;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(name).unwrap()
}

fn item_id(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn stack(name: &str) -> ItemStack {
    ItemStack::of(item_id(name), 1)
}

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

fn count_of(world: &MemoryWorld, name: &str) -> usize {
    let id = type_of(name);
    world
        .context_ref()
        .entities
        .iter()
        .filter(|e| e.base.type_id == id)
        .count()
}

/// A cube of type `name` and `size` added at `at`.
fn add_cube(world: &mut MemoryWorld, name: &str, size: i32, at: Vec3) -> i32 {
    let mut entity = spawn::create(world, type_of(name), at);
    slime::set_size_entity(&mut entity, size, true);
    crate::entity::add_fresh_entity(world, entity)
}

/// An adult sulfur cube (size 2).
fn add_sulfur(world: &mut MemoryWorld) -> i32 {
    add_cube(world, "minecraft:sulfur_cube", 2, AT)
}

fn sulfur(world: &MemoryWorld, id: i32) -> &SulfurCubeData {
    data(mob(world, id)).expect("a sulfur cube")
}

/// Runs `f` with the mob context of `id` (the world's players taken out meanwhile).
fn run<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = std::mem::take(world.memory_players_mut());
    let result = {
        let mut cx = MobCtx {
            world,
            players: &mut players,
            id,
        };
        f(&mut cx)
    };
    *world.memory_players_mut() = players;
    result
}

/// An item entity of `name` at `at`, ready to be picked up.
fn drop_item(world: &mut MemoryWorld, name: &str, at: Vec3, delay: i32) -> i32 {
    let stack = stack(name);
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let motion = item::default_motion(&mut context.entity_random);
    let spec = SpawnSpec {
        pos: [at.x, at.y, at.z],
        motion,
        pickup_delay: delay,
        thrower: None,
    };
    crate::entity::add_fresh_entity(world, item::new_entity(id, uuid, stack, &spec, 0.0))
}

fn kill(world: &mut MemoryWorld, id: i32) {
    mob_mut(world, id).living.health = 0.0;
    crate::entity::mob::remove_mob(world, id, RemovalReason::Killed);
}

/// A sulfur cube holding `name` in its body slot, the state applied.
fn sulfur_holding(world: &mut MemoryWorld, name: &str) -> i32 {
    let id = add_sulfur(world);
    run(world, id, |cx| assert!(equip_item(cx, stack(name))));
    id
}

// =============================================================================================
// The magma cube
// =============================================================================================

/// Sizes 1, 2 and 4: health the square, armor three times the size, attack the size, speed
/// `0.2 + 0.1 × size`, experience the size.
#[test]
fn magma_cube_attributes_follow_the_size() {
    let mut world = MemoryWorld::new();
    for size in [1, 2, 4] {
        let id = add_cube(&mut world, "minecraft:magma_cube", size, AT);
        let m = mob(&world, id);
        let attributes = &m.living.attributes;
        assert_eq!(
            attributes.base("minecraft:max_health"),
            f64::from(size * size)
        );
        assert_eq!(attributes.base("minecraft:armor"), f64::from(size * 3));
        assert_eq!(attributes.base("minecraft:attack_damage"), f64::from(size));
        assert_eq!(
            attributes.base("minecraft:movement_speed"),
            f64::from(0.2_f32 + 0.1_f32 * size as f32)
        );
        assert_eq!(m.living.health, f64::from(size * size) as f32);
        assert_eq!(slime::xp_reward(&m.species), Some(size));
    }
}

/// The magma cube has the slime's goals and targets, a magma cube's sound and the codec of the
/// cube fields.
#[test]
fn magma_cube_goals_codec_and_sounds() {
    let mut world = MemoryWorld::new();
    let id = add_cube(&mut world, "minecraft:magma_cube", 2, AT);
    let ai = mob(&world, id).ai.as_deref().expect("the AI");
    assert_eq!(
        names(&ai.goals),
        vec![
            (1, "CubeMobFloatGoal"),
            (4, "CubeMobRandomDirectionGoal"),
            (5, "CubeMobKeepOnJumpingGoal"),
            (2, "CubeMobAttackGoal"),
        ]
    );
    assert_eq!(ai.targets.goals.len(), 2);
    let Species::MagmaCube(cube) = &mut mob_mut(&mut world, id).species else {
        panic!("not a magma cube");
    };
    cube.cube.can_wander = false;
    cube.cube.was_on_ground = true;
    let mut out = Compound::new();
    cube.save(&mut out);
    assert_eq!(out.int("Size"), Some(1));
    let mut loaded = magma_cube::MagmaCubeData::default();
    loaded.load(&out);
    assert_eq!(loaded.cube.size, 2);
    assert!(loaded.cube.was_on_ground && !loaded.cube.can_wander);
    let sounds = magma_cube::sounds(mob(&world, id), 0);
    assert_eq!(sounds.hurt, sound_id("minecraft:entity.magma_cube.hurt"));
    assert_eq!(sounds.death, sound_id("minecraft:entity.magma_cube.death"));
}

/// The spawn rule is only "not peaceful" (spawners included).
#[test]
fn magma_cube_spawns_unless_peaceful() {
    let mut world = MemoryWorld::new();
    let ty = type_of("minecraft:magma_cube");
    let mut random = crate::loot::random::LegacyRandom::new(1);
    world.context().environment.difficulty = 0;
    assert!(!magma_cube::check_spawn_rules(
        &world,
        ty,
        SpawnReason::Natural,
        BlockPos::new(0, 40, 0),
        &mut random
    ));
    world.context().environment.difficulty = 2;
    assert!(magma_cube::check_spawn_rules(
        &world,
        ty,
        SpawnReason::Natural,
        BlockPos::new(0, 40, 0),
        &mut random
    ));
}

/// The jump adds a tenth of the size, the lava swim is `0.22 + 0.05 × size`, the jump delay is
/// four times the slime's, the squish decays by 0.9.
#[test]
fn magma_cube_moves_differently() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(9, 1, 2);
    let id = add_cube(&mut world, "minecraft:magma_cube", 4, AT);
    assert!(slime::jump_from_ground(&mut world, id));
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!((motion.y - (0.42 + 0.4)).abs() < 1.0e-6, "{motion:?}");
    assert_eq!(
        magma_cube::lava_swim_speed(4),
        f64::from(0.22_f32 + 4.0_f32 * 0.05_f32)
    );
    // The jump delay.
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    let mut moves = MoveControl::default();
    let mut jump = JumpControl::default();
    let mut e = world.context_ref().entity_random.clone();
    run(&mut world, id, |cx| {
        slime::cube_set_wanted_movement(&mut moves, 1.0);
        slime::move_control_tick(cx, &mut moves, &mut jump);
    });
    let delay = (e.next_int(20) + 10) * 4;
    assert_eq!(
        slime::data(&mob(&world, id).species).unwrap().jump_delay,
        delay
    );
    // The squish decay.
    if let Some(cube) = mob_mut(&mut world, id).species.cube_mut() {
        cube.target_squish = 1.0;
        cube.was_on_ground = false;
    }
    world.context().entities.get_mut(id).unwrap().base.on_ground = false;
    let mut players = NoPlayers;
    slime::after_tick(&mut world, &mut players, id);
    assert_eq!(
        slime::data(&mob(&world, id).species).unwrap().target_squish,
        0.9
    );
}

/// A magma cube of size 1 hurts a touching player (attack 1 plus 2), a tiny slime does not.
#[test]
fn magma_cube_hurts_at_any_size() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.add_player(PlayerFacts::standing(7, Vec3::new(1.5, 64.0, 0.5)));
    let id = add_cube(&mut world, "minecraft:magma_cube", 1, AT);
    run(&mut world, id, slime::ai_step);
    let health = world.living(7).unwrap().health;
    assert_eq!(health, 17.0, "attack 1 + 2");
}

/// A dying magma cube splits into magma cubes of half its size.
#[test]
fn magma_cube_splits_into_magma_cubes() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(11, 1, 2);
    let id = add_cube(&mut world, "minecraft:magma_cube", 4, AT);
    kill(&mut world, id);
    let count = count_of(&world, "minecraft:magma_cube");
    assert!((2..=4).contains(&count), "{count}");
    for entity in world.context_ref().entities.iter() {
        if let EntityKind::Mob(child) = &entity.kind {
            assert_eq!(slime::data(&child.species).unwrap().size, 2);
        }
    }
    let mut world = MemoryWorld::new();
    let id = add_cube(&mut world, "minecraft:magma_cube", 1, AT);
    kill(&mut world, id);
    assert_eq!(count_of(&world, "minecraft:magma_cube"), 0);
}

// =============================================================================================
// The oozing effect
// =============================================================================================

fn oozing() -> MobEffectInstance {
    let effect = plank_data::effects::mob_effect_id("minecraft:oozing").unwrap();
    MobEffectInstance::new(u32::from(effect), 600, 0)
}

fn add_oozing_victim(world: &mut MemoryWorld) -> i32 {
    let id = world.add_mob("minecraft:zombie", AT);
    mob_mut(world, id).living.effects.add(oozing());
    id
}

/// A killed victim with oozing lets two size-2 slimes out (reason `POTION_EFFECT`, half a
/// block up, a yaw from the level random); a despawned one lets none out.
#[test]
fn oozing_spawns_two_slimes_on_death() {
    let mut world = MemoryWorld::new();
    world.context().hooks = Arc::new(crate::hooks::recording::RecordingHooks::new());
    let victim = add_oozing_victim(&mut world);
    kill(&mut world, victim);
    assert_eq!(count_of(&world, "minecraft:slime"), 2);
    for entity in world.context_ref().entities.iter() {
        if let EntityKind::Mob(child) = &entity.kind
            && let Species::Slime(cube) = &child.species
        {
            assert_eq!(cube.size, 2);
            assert_eq!(child.living.health, 4.0);
            assert_eq!(entity.base.pos, Vec3::new(0.5, 64.5, 0.5));
        }
    }
    assert!(
        world
            .context_ref()
            .entities
            .iter()
            .filter(|e| e.base.type_id == type_of("minecraft:slime"))
            .all(|e| (0.0..360.0).contains(&e.base.yaw))
    );
    let reasons: Vec<_> = world
        .context_ref()
        .events
        .observed
        .iter()
        .filter_map(|o| match o {
            Observed::EntitySpawned { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect();
    assert_eq!(reasons.len(), 2);
    assert!(reasons.iter().all(|r| *r == SpawnReason::PotionEffect));
    let mut world = MemoryWorld::new();
    let victim = add_oozing_victim(&mut world);
    crate::entity::mob::remove_mob(&mut world, victim, RemovalReason::Despawn);
    assert_eq!(count_of(&world, "minecraft:slime"), 0);
}

/// `max_entity_cramming` bounds the slimes: the room left under it, nothing bounded at 0.
#[test]
fn oozing_respects_entity_cramming() {
    let mut world = MemoryWorld::new();
    world.context().rules.max_entity_cramming = 3;
    for i in 0..2 {
        add_cube(
            &mut world,
            "minecraft:slime",
            2,
            Vec3::new(0.5 + f64::from(i) * 0.1, 64.0, 0.5),
        );
    }
    let victim = add_oozing_victim(&mut world);
    kill(&mut world, victim);
    // Room for one more of the three.
    assert_eq!(count_of(&world, "minecraft:slime"), 3);
    let mut world = MemoryWorld::new();
    world.context().rules.max_entity_cramming = 0;
    for i in 0..5 {
        add_cube(
            &mut world,
            "minecraft:slime",
            2,
            Vec3::new(0.5 + f64::from(i) * 0.1, 64.0, 0.5),
        );
    }
    let victim = add_oozing_victim(&mut world);
    kill(&mut world, victim);
    assert_eq!(count_of(&world, "minecraft:slime"), 7);
}

// =============================================================================================
// The sulfur cube: archetypes and the body slot
// =============================================================================================

/// The table: every archetype's tag exists, items map to their archetype, the modifiers are
/// the `archetype(speed, bounce, friction, drag)` ones.
#[test]
fn archetypes_are_selected_by_item_tags() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for archetype in &ARCHETYPES {
        if archetype.name == "cold" {
            // 26.4 only: its tag exists in the 26.4 table, not in 26.3's.
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                assert!(
                    plank_data::tags::registry_tag("minecraft:item", &archetype.tag()).is_some(),
                    "{}",
                    archetype.name
                );
            });
            continue;
        }
        assert!(
            plank_data::tags::registry_tag("minecraft:item", &archetype.tag()).is_some(),
            "{}",
            archetype.name
        );
    }
    let only = |name: &str| -> Vec<&'static str> {
        archetype::matching(item_id(name))
            .iter()
            .map(|a| a.name)
            .collect()
    };
    assert_eq!(only("minecraft:tnt"), ["explosive"]);
    assert_eq!(only("minecraft:magma_block"), ["hot"]);
    assert_eq!(only("minecraft:white_wool"), ["light"]);
    assert_eq!(only("minecraft:honeycomb_block"), ["sticky"]);
    assert!(only("minecraft:diamond_pickaxe").is_empty());
    let tnt = &archetype::matching(item_id("minecraft:tnt"))[0];
    assert_eq!(
        tnt.explosion,
        Some(archetype::ExplosionData {
            power: 3,
            causes_fire: false,
            fuse: 120
        })
    );
    let modifiers = archetype::matching(item_id("minecraft:white_wool"))[0].modifiers();
    let by_attribute = |name: &str| {
        modifiers
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, m)| m.clone())
            .unwrap()
    };
    assert_eq!(by_attribute("minecraft:knockback_resistance").amount, -1.0);
    assert_eq!(
        by_attribute("minecraft:bounciness").id,
        "minecraft:light_add_bounciness"
    );
    assert_eq!(by_attribute("minecraft:bounciness").amount, 1.0);
    assert_eq!(
        by_attribute("minecraft:air_drag_modifier").amount,
        f64::from(1.8_f32) - 1.0
    );
    assert_eq!(
        by_attribute("minecraft:friction_modifier").operation,
        crate::attribute::Operation::AddMultipliedTotal
    );
}

/// A fresh adult: size 2, 8 health, no body item, `CanPickUpLoot` true in the save, the
/// sulfur keys; a baby is size 1.
#[test]
fn sulfur_cube_spawns_as_an_adult_or_a_baby() {
    let mut world = MemoryWorld::new();
    let mut entity = spawn::create(&mut world, type_of("minecraft:sulfur_cube"), AT);
    let difficulty =
        crate::world::difficulty::DifficultyInstance::at(&world, BlockPos::new(0, 64, 0));
    spawn::finalize_with(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
        difficulty,
    );
    let EntityKind::Mob(m) = &entity.kind else {
        panic!();
    };
    assert_eq!(data(m).unwrap().cube.size, 2);
    assert_eq!(m.living.health, 8.0);
    assert!(!m.is_baby());
    let mut out = Compound::new();
    m.species.save(&mut out);
    assert_eq!(out.int("Size"), Some(1));
    assert_eq!(out.int("fuse"), Some(-1));
    assert_eq!(out.int("pickup_timer"), Some(0));
    assert_eq!(out.boolean("from_bucket"), Some(false));
    assert_eq!(out.boolean("CanPickUpLoot"), Some(true));
    let baby = add_cube(&mut world, "minecraft:sulfur_cube", 1, AT);
    assert!(mob(&world, baby).is_baby());
    assert_eq!(
        mob(&world, baby)
            .living
            .attributes
            .base("minecraft:max_health"),
        4.0
    );
    // Growing up: size 2 at full health.
    run(&mut world, baby, |cx| {
        let id = cx.id;
        let entity = cx.world.context().entities.get_mut(id).unwrap();
        crate::entity::mob::breeding::set_age_of(entity, 0);
    });
    assert_eq!(sulfur(&world, baby).cube.size, 2);
    assert!(!mob(&world, baby).is_baby());
    assert_eq!(mob(&world, baby).living.health, 8.0);
}

/// Without a body item: the cube goals, the tempt goal 2 and the item search 3, no targets.
#[test]
fn sulfur_cube_goals() {
    let mut world = MemoryWorld::new();
    let id = add_sulfur(&mut world);
    let ai = mob(&world, id).ai.as_deref().unwrap();
    assert_eq!(
        names(&ai.goals),
        vec![
            (1, "CubeMobFloatGoal"),
            (4, "CubeMobRandomDirectionGoal"),
            (5, "CubeMobKeepOnJumpingGoal"),
            (2, "SulfurCubeTemptGoal"),
            (3, "SulfurCubeSearchForItemsGoal"),
        ]
    );
    assert!(ai.targets.goals.is_empty());
}

/// Swallowing and shearing: the slot, the state, the goals and the attribute modifiers follow.
#[test]
fn the_body_slot_drives_state_goals_and_modifiers() {
    let mut world = MemoryWorld::new();
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    let s = sulfur(&world, id);
    assert!(s.has_body && s.floats);
    assert_eq!(s.explosion.map(|e| e.fuse), Some(120));
    assert_eq!(s.knockback, (0.4125, 0.09));
    assert!(
        mob(&world, id)
            .ai
            .as_deref()
            .unwrap()
            .goals
            .goals
            .is_empty()
    );
    assert_eq!(
        mob(&world, id).mob.drop_chances.get(EquipmentSlot::Body),
        2.0
    );
    let attributes = &mob(&world, id).living.attributes;
    assert_eq!(attributes.value("minecraft:bounciness"), 0.5);
    assert!(
        attributes
            .modifier(
                "minecraft:knockback_resistance",
                "minecraft:explosive_add_knockback_resistance"
            )
            .is_some()
    );
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(
        crate::entity::physics::movement::MoveFacts::for_living(entity).bounciness,
        0.5
    );
    assert_eq!(
        crate::entity::physics::movement::MoveFacts::for_living(entity).max_up_step,
        0.0
    );
    // Shearing: the item drops, the slot empties, the timer starts, the goals come back.
    run(&mut world, id, eject_body_item);
    let s = sulfur(&world, id);
    assert!(!s.has_body && s.explosion.is_none() && !s.floats);
    assert_eq!(s.pickup_timer, 100);
    assert_eq!(s.knockback, archetype::DEFAULT_KNOCKBACK);
    assert_eq!(
        names(&mob(&world, id).ai.as_deref().unwrap().goals).len(),
        5
    );
    assert_eq!(
        mob(&world, id)
            .living
            .attributes
            .value("minecraft:bounciness"),
        0.0
    );
    assert_eq!(count_of(&world, "minecraft:item"), 1);
}

/// `equipItem`: refused for a baby and for the held item; another item swaps and drops the old.
#[test]
fn equipping_follows_the_rules() {
    let mut world = MemoryWorld::new();
    let baby = add_cube(&mut world, "minecraft:sulfur_cube", 1, AT);
    run(&mut world, baby, |cx| {
        assert!(!equip_item(cx, stack("minecraft:tnt")));
    });
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    run(&mut world, id, |cx| {
        assert!(!equip_item(cx, stack("minecraft:tnt")));
    });
    assert_eq!(count_of(&world, "minecraft:item"), 0);
    run(&mut world, id, |cx| {
        assert!(equip_item(cx, stack("minecraft:magma_block")));
    });
    assert_eq!(count_of(&world, "minecraft:item"), 1);
    let s = sulfur(&world, id);
    assert!(s.explosion.is_none());
    assert_eq!(s.contacts.len(), 1);
    assert_eq!(s.contacts[0].damage_type, "minecraft:sulfur_cube_hot");
}

/// The `aiStep` scan: an adult past its timer swallows one item of a stack; a timer, a baby, a
/// pickup delay or another item stop it.
#[test]
fn item_entities_are_swallowed() {
    let mut world = MemoryWorld::new();
    let id = add_sulfur(&mut world);
    let near = drop_item(&mut world, "minecraft:white_wool", AT, 0);
    run(&mut world, id, crate::entity::mob::pickup::tick);
    assert_eq!(
        mob(&world, id).item_id(EquipmentSlot::Body),
        item_id("minecraft:white_wool")
    );
    assert!(
        world.context_ref().entities.get(near).is_none(),
        "the item was taken"
    );
    // A second item stays: the slot is full.
    let second = drop_item(&mut world, "minecraft:white_wool", AT, 0);
    run(&mut world, id, crate::entity::mob::pickup::tick);
    assert!(world.context_ref().entities.get(second).is_some());
    // Refusals.
    for what in ["timer", "baby", "delay", "apple"] {
        let mut world = MemoryWorld::new();
        let id = if what == "baby" {
            add_cube(&mut world, "minecraft:sulfur_cube", 1, AT)
        } else {
            add_sulfur(&mut world)
        };
        if let Some(sulfur) = data_mut(mob_mut(&mut world, id)) {
            sulfur.pickup_timer = i32::from(what == "timer") * 5;
        }
        let name = if what == "apple" {
            "minecraft:apple"
        } else {
            "minecraft:white_wool"
        };
        let delay = if what == "delay" { 10 } else { 0 };
        let item = drop_item(&mut world, name, AT, delay);
        run(&mut world, id, crate::entity::mob::pickup::tick);
        assert!(world.context_ref().entities.get(item).is_some(), "{what}");
        assert!(!sulfur(&world, id).has_body, "{what}");
    }
}

/// The item search goal targets the nearest allowed item within 8 blocks, an adult only.
#[test]
fn the_search_goal_picks_the_nearest_item() {
    let mut world = MemoryWorld::new();
    let id = add_sulfur(&mut world);
    let far = drop_item(
        &mut world,
        "minecraft:white_wool",
        Vec3::new(6.5, 64.0, 0.5),
        0,
    );
    let near = drop_item(
        &mut world,
        "minecraft:white_wool",
        Vec3::new(3.5, 64.0, 0.5),
        0,
    );
    let _ignored = drop_item(&mut world, "minecraft:apple", Vec3::new(1.5, 64.0, 0.5), 0);
    let _delayed = drop_item(
        &mut world,
        "minecraft:white_wool",
        Vec3::new(2.5, 64.0, 0.5),
        20,
    );
    let mut ai = mob_mut(&mut world, id).ai.take().unwrap();
    let mut target = None;
    let found = {
        let mut players = NoPlayers;
        let mut mob_cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let (_, _, _, mut parts) = ai.split();
        let mut cx = parts.cx(&mut mob_cx);
        search_can_use(&mut target, &mut cx)
    };
    assert!(found);
    assert_eq!(target, Some(EntityRef::Stored(near)));
    assert_ne!(target, Some(EntityRef::Stored(far)));
    mob_mut(&mut world, id).ai = Some(ai);
}

// =============================================================================================
// The fuse
// =============================================================================================

/// Priming: a full or an imminent (short) fuse, invulnerable and synched, only with
/// `tnt_explodes`; a cube with no explosion data never primes.
#[test]
fn priming_sets_the_fuse() {
    let mut world = MemoryWorld::new();
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    world.context().rules.tnt_explodes = false;
    run(&mut world, id, |cx| assert!(!prime_time(cx, false)));
    world.context().rules.tnt_explodes = true;
    run(&mut world, id, |cx| assert!(prime_time(cx, true)));
    assert_eq!(sulfur(&world, id).max_fuse, sulfur(&world, id).fuse);
    assert!(
        (15..45).contains(&sulfur(&world, id).fuse),
        "{}",
        sulfur(&world, id).fuse
    );
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .invulnerable
    );
    let slot = index(type_of("minecraft:sulfur_cube"), "MAX_FUSE").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(slot),
        Some(&DataValue::Int(sulfur(&world, id).fuse))
    );
    // Already primed: no second priming.
    run(&mut world, id, |cx| assert!(!prime_time(cx, false)));
    let plain = sulfur_holding(&mut world, "minecraft:white_wool");
    run(&mut world, plain, |cx| assert!(!prime_time(cx, false)));
}

/// Fire, a burning arrow and explosions prime it through the hurt; the damage types of the
/// immunity tag only push it and count as dealt.
#[test]
fn hurts_prime_the_fuse_and_immune_types_push() {
    let mut world = MemoryWorld::new();
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    before_hurt(&mut world, id, &DamageSource::of("minecraft:in_fire"), 1.0);
    assert_eq!(sulfur(&world, id).fuse, 120);
    let other = sulfur_holding(&mut world, "minecraft:tnt");
    before_hurt(
        &mut world,
        other,
        &DamageSource::of("minecraft:explosion"),
        1.0,
    );
    assert!(sulfur(&world, other).fuse < 120);
    let calm = sulfur_holding(&mut world, "minecraft:tnt");
    before_hurt(
        &mut world,
        calm,
        &DamageSource::of("minecraft:generic"),
        1.0,
    );
    assert_eq!(sulfur(&world, calm).fuse, -1);
    // The immunity tag.
    let immune = [
        "minecraft:cactus",
        "minecraft:in_wall",
        "minecraft:fall",
        "minecraft:drown",
        "minecraft:arrow",
        "minecraft:in_fire",
        "minecraft:lava",
        "minecraft:explosion",
    ]
    .into_iter()
    .find(|name| DamageSource::of(name).is_tagged("minecraft:sulfur_cube_with_block_immune_to"))
    .expect("a damage type of the tag");
    let outcome = before_hurt(&mut world, calm, &DamageSource::of(immune), 1.0).unwrap();
    assert!(outcome.hurt);
    // Without a body item nothing is answered.
    let bare = add_sulfur(&mut world);
    assert!(before_hurt(&mut world, bare, &DamageSource::of(immune), 1.0).is_none());
}

/// A cube standing next to a powered block primes by itself.
#[test]
fn a_powered_position_primes() {
    let mut world = MemoryWorld::new();
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    world.put(
        BlockPos::new(1, 64, 0),
        plank_data::blocks::default_state("minecraft:redstone_block").unwrap(),
    );
    run(&mut world, id, prime_when_powered);
    assert_eq!(sulfur(&world, id).fuse, 120);
}

/// The fuse counts down in `tick_fuse`; at 0 the cube explodes and leaves the level, but
/// `tnt_explodes` off just removes it; a cancelled prime event resets it.
#[test]
fn the_fuse_ends_in_an_explosion() {
    let mut world = MemoryWorld::new();
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    run(&mut world, id, |cx| assert!(prime_time(cx, false)));
    run(&mut world, id, |cx| assert!(!tick_fuse(cx)));
    assert_eq!(sulfur(&world, id).fuse, 119);
    if let Some(sulfur) = data_mut(mob_mut(&mut world, id)) {
        sulfur.fuse = 1;
    }
    run(&mut world, id, |cx| assert!(tick_fuse(cx)));
    assert!(world.context_ref().entities.get(id).is_none());
    // The cancelled event.
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(crate::hooks::recording::RecordingHooks::new());
    hooks.answer(
        crate::hooks::HookId::ExplosionPrime,
        crate::hooks::recording::Answer::Cancel,
    );
    world.context().hooks = hooks;
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    run(&mut world, id, |cx| assert!(prime_time(cx, false)));
    if let Some(sulfur) = data_mut(mob_mut(&mut world, id)) {
        sulfur.fuse = 1;
    }
    run(&mut world, id, |cx| assert!(!tick_fuse(cx)));
    assert_eq!(sulfur(&world, id).fuse, -1);
    assert!(
        !world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .invulnerable
    );
}

/// A primed cube does not split when it dies.
#[test]
fn splitting_gives_two_babies_unless_primed() {
    let mut world = MemoryWorld::new();
    let id = add_sulfur(&mut world);
    kill(&mut world, id);
    assert_eq!(count_of(&world, "minecraft:sulfur_cube"), 2);
    for entity in world.context_ref().entities.iter() {
        if let EntityKind::Mob(child) = &entity.kind {
            assert_eq!(data(child).unwrap().cube.size, 1);
            assert!(child.is_baby());
        }
    }
    let mut world = MemoryWorld::new();
    let id = sulfur_holding(&mut world, "minecraft:tnt");
    run(&mut world, id, |cx| assert!(prime_time(cx, false)));
    kill(&mut world, id);
    assert_eq!(count_of(&world, "minecraft:sulfur_cube"), 0);
}

// =============================================================================================
// Push, contact damage and knockback
// =============================================================================================

/// The hot archetype hurts a touching player through the contact damage; a player pushes the
/// cube by its speed.
#[test]
fn touching_players_push_and_the_hot_archetype_burns() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.add_player(PlayerFacts::standing(7, Vec3::new(1.2, 64.0, 0.5)));
    let id = sulfur_holding(&mut world, "minecraft:magma_block");
    run(&mut world, id, ai_step);
    assert_eq!(world.living(7).unwrap().health, 19.0);
    // A plain cube does no damage.
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(7, Vec3::new(1.2, 64.0, 0.5)));
    let id = sulfur_holding(&mut world, "minecraft:white_wool");
    run(&mut world, id, ai_step);
    assert_eq!(world.living(7).unwrap().health, 20.0);
    // Out of range: neither.
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(7, Vec3::new(2.4, 64.0, 0.5)));
    let id = sulfur_holding(&mut world, "minecraft:magma_block");
    run(&mut world, id, ai_step);
    assert_eq!(world.living(7).unwrap().health, 20.0);
}

/// The knockback of a hit with a source entity: away from the attacker by the archetype's
/// power times `sqrt(damage) × 0.4`, up by the vertical power times 1.2; full resistance or no
/// damage leaves it be.
#[test]
fn knockback_scales_with_the_archetype_and_damage() {
    let attacker = Vec3::new(-2.0, 64.0, 0.5);
    let k = Knock {
        xd: -2.5,
        zd: 0.0,
        damage: 4.0,
        power: 0.4,
        from_effect: false,
        resistance: 0.0,
        motion: Vec3::ZERO,
        modifier: (0.4125, 0.09),
        attacker_eye: Vec3::new(attacker.x, attacker.y + 1.62, attacker.z),
        attacker_look: normalize(Vec3::new(2.5, -1.12, 0.0)),
        attacker_feet: attacker,
        target_feet: AT,
        target_center: Vec3::new(0.5, 64.5, 0.5),
        height: 1.0,
    };
    let motion = knockback_motion(&k);
    assert!((motion.x - 0.30).abs() < 0.03, "{motion:?}");
    assert!((motion.y - 0.216).abs() < 0.03, "{motion:?}");
    assert!(motion.z.abs() < 1.0e-6);
    let resistant = knockback_motion(&Knock {
        resistance: 1.0,
        ..k
    });
    assert_eq!(resistant, Vec3::ZERO);
    let none = knockback_motion(&Knock { damage: 0.0, ..k });
    assert_eq!(none, Vec3::ZERO);
    let stronger = knockback_motion(&Knock {
        modifier: (0.9125, 0.09),
        ..k
    });
    assert!(stronger.x > motion.x * 1.8, "{stronger:?}");
}

// =============================================================================================
// Interaction and buckets
// =============================================================================================

fn player_holding(world: &mut MemoryWorld, name: &str) {
    let mut facts = PlayerFacts::standing(7, Vec3::new(3.5, 64.0, 0.5));
    facts.hands[0] = item_id(name);
    world.add_player(facts);
}

/// A swallowable item in the hand is swallowed (server swing), shears take it out (client swing,
/// the hook may refuse), flint and steel primes an explosive cube, and a primed cube ignores
/// everything.
#[test]
fn mob_interact_swallows_shears_and_ignites() {
    let mut world = MemoryWorld::new();
    player_holding(&mut world, "minecraft:tnt");
    let id = add_sulfur(&mut world);
    let result = run(&mut world, id, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(
        mob(&world, id).item_id(EquipmentSlot::Body),
        item_id("minecraft:tnt")
    );
    // The same item again: refused.
    let result = run(&mut world, id, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Pass);
    // Flint and steel primes it.
    let mut world2 = MemoryWorld::new();
    world2.context().rules.tnt_explodes = true;
    player_holding(&mut world2, "minecraft:flint_and_steel");
    let awards = crate::award::RecordingAwards::default();
    world2.context().award = Box::new(awards.clone());
    let lit = sulfur_holding(&mut world2, "minecraft:tnt");
    let result = run(&mut world2, lit, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(sulfur(&world2, lit).fuse, 120);
    // `SulfurCube.mobInteract` counts the igniter's use.
    assert_eq!(
        awards
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.as_str() == "award:7:Used:minecraft:flint_and_steel:1")
            .count(),
        1
    );
    let result = run(&mut world2, lit, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Pass, "primed");
    // Shears.
    let mut world3 = MemoryWorld::new();
    player_holding(&mut world3, "minecraft:shears");
    let sheared = sulfur_holding(&mut world3, "minecraft:white_wool");
    let result = run(&mut world3, sheared, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(!sulfur(&world3, sheared).has_body);
    assert_eq!(count_of(&world3, "minecraft:item"), 1);
    // Shears on a bare cube do nothing.
    let result = run(&mut world3, sheared, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Pass);
}

/// The bucket round trip: an empty bucket picks the cube up (its data and body in the bucket)
/// and emptying the bucket brings it back with `from_bucket` and its item.
#[test]
fn the_bucket_round_trip_keeps_the_cube() {
    let mut world = MemoryWorld::new();
    player_holding(&mut world, "minecraft:bucket");
    let id = sulfur_holding(&mut world, "minecraft:white_wool");
    mob_mut(&mut world, id).living.health = 5.0;
    let bucket = bucket_stack(world.context_ref().entities.get(id).unwrap()).unwrap();
    assert_eq!(bucket.item().name(), "minecraft:sulfur_cube_bucket");
    assert!(bucket.get(ComponentType::BUCKET_ENTITY_DATA).is_some());
    assert!(bucket.get(ComponentType::SULFUR_CUBE_CONTENT).is_some());
    let result = run(&mut world, id, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(count_of(&world, "minecraft:sulfur_cube"), 0);
    // Back out.
    let back = spawn_from_bucket(&mut world, &bucket, BlockPos::new(0, 64, 0)).unwrap();
    let s = sulfur(&world, back);
    assert!(s.from_bucket);
    assert_eq!(s.cube.size, 2);
    assert_eq!(mob(&world, back).living.health, 5.0);
    assert_eq!(
        mob(&world, back).item_id(EquipmentSlot::Body),
        item_id("minecraft:white_wool")
    );
}

/// The bucket tag pins its insertion order: the default flags first (the invulnerability
/// flag only on an unprimed cube), then `Health`, then the age fields; the bucket data
/// component is set before the body content component.
#[test]
fn the_bucket_tag_pins_flag_order_and_the_primed_exception() {
    fn bucket_keys(world: &MemoryWorld, id: i32) -> Vec<String> {
        let bucket = bucket_stack(world.context_ref().entities.get(id).unwrap()).unwrap();
        let Some(ComponentValue::Nbt(data)) = bucket.get(ComponentType::BUCKET_ENTITY_DATA) else {
            panic!("bucket data");
        };
        data.0.iter().map(|(key, _)| key.to_owned()).collect()
    }

    // Every flag set on a primed cube: `Invulnerable` is the one flag left out.
    let mut world = MemoryWorld::new();
    let primed = sulfur_holding(&mut world, "minecraft:white_wool");
    {
        let record = mob_mut(&mut world, primed);
        record.mob.no_ai = true;
        record.mob.persistence_required = true;
        record.living.health = 5.0;
        if let Some(ageable) = record.mob.ageable.as_mut() {
            ageable.age = -100;
            ageable.age_locked = true;
        }
        data_mut(record).unwrap().fuse = 120;
    }
    {
        let entity = world.context().entities.get_mut(primed).unwrap();
        entity.base.silent = true;
        entity.base.no_gravity = true;
        entity.base.glowing = true;
        entity.base.invulnerable = true;
    }
    assert_eq!(
        bucket_keys(&world, primed),
        [
            "NoAI",
            "Silent",
            "NoGravity",
            "Glowing",
            "PersistenceRequired",
            "Health",
            "age",
            "age_locked"
        ]
    );
    let bucket = bucket_stack(world.context_ref().entities.get(primed).unwrap()).unwrap();
    assert!(bucket.get(ComponentType::SULFUR_CUBE_CONTENT).is_some());
    let Some(ComponentValue::Nbt(data)) = bucket.get(ComponentType::BUCKET_ENTITY_DATA) else {
        panic!("bucket data");
    };
    assert_eq!(data.0.float("Health"), Some(5.0));
    assert_eq!(data.0.int("age"), Some(-100));
    assert_eq!(data.0.boolean("age_locked"), Some(true));

    // The same invulnerable cube unprimed keeps its `Invulnerable` flag, in place.
    let mut world = MemoryWorld::new();
    let bare = add_sulfur(&mut world);
    world
        .context()
        .entities
        .get_mut(bare)
        .unwrap()
        .base
        .invulnerable = true;
    assert_eq!(
        bucket_keys(&world, bare),
        ["Invulnerable", "Health", "age", "age_locked"]
    );
    let bucket = bucket_stack(world.context_ref().entities.get(bare).unwrap()).unwrap();
    assert!(bucket.get(ComponentType::SULFUR_CUBE_CONTENT).is_none());
}

/// Experience: nothing for a baby, 1 or 2 for an adult.
#[test]
fn sulfur_experience() {
    let mut world = MemoryWorld::new();
    let adult = add_sulfur(&mut world);
    let baby = add_cube(&mut world, "minecraft:sulfur_cube", 1, AT);
    assert_eq!(run(&mut world, baby, experience_reward), 0);
    let reward = run(&mut world, adult, experience_reward);
    assert!((1..=2).contains(&reward));
}

/// The look control's yaw rule and the tempt goal's items.
#[test]
fn small_rules() {
    plank_mojang::testing::install_registries().expect("official server jar");
    assert_eq!(wrap_degrees_90(100.0), 10.0);
    assert_eq!(wrap_degrees_90(50.0), -40.0);
    assert_eq!(wrap_degrees_90(-50.0), 40.0);
    assert!(tempting(false, item_id("minecraft:tnt")));
    assert!(!tempting(false, item_id("minecraft:slime_ball")));
    assert!(tempting(true, item_id("minecraft:slime_ball")));
    assert!(is_food(item_id("minecraft:slime_ball")));
}

// =============================================================================================
// The oracle
// =============================================================================================

/// The magma cube's and the sulfur cube's `A`, `S` and `P` lines hash to `mobdata_c1.digest`
/// (the `P` lines are the structure-reason spawns; neither kind reads the reason).
#[test]
fn m11c1_cu_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&("magma_cube" | "sulfur_cube"))) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash {
            failures.push(format!(
                "{key}
  plank: {line}"
            ));
        }
    }
    assert_eq!(checked, 74, "A, S and P lines of both kinds");
    assert!(
        failures.is_empty(),
        "{}",
        failures.join(
            "
"
        )
    );
}

/// 26.4's cold archetype (blue ice): a grounded cube freezes the water sources under it to
/// frosted ice in a radius-3 disk (flowing water left alone); 26.3's blue ice is the plain
/// fast-sliding archetype and freezes nothing.
#[test]
fn cold_archetype_freezes_water_below_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let water = plank_data::blocks::default_state("minecraft:water").unwrap();
            for x in -2..=2 {
                for z in -2..=2 {
                    world.put(BlockPos::new(x, 63, z), water);
                }
            }
            // One flowing cell: predicate refuses it in 26.4.
            let flowing = plank_data::blocks::block("minecraft:water")
                .unwrap()
                .state_with(&[("level", "1")])
                .unwrap();
            world.put(BlockPos::new(2, 63, 2), flowing);
            let id = add_sulfur(&mut world);
            world.context().entities.get_mut(id).unwrap().base.on_ground = true;
            run(&mut world, id, |cx| {
                assert!(equip_item(cx, stack("blue_ice")));
            });
            let at = |x: i32, z: i32| {
                plank_data::blocks::block_of_state(world.state(BlockPos::new(x, 63, z)))
                    .map_or("?", |b| b.name)
                    .to_owned()
            };
            (
                archetype::matching(item_id("blue_ice"))
                    .iter()
                    .map(|a| a.name)
                    .collect::<Vec<_>>(),
                at(0, 0),
                at(2, 2),
                at(-2, -2),
            )
        })
    };
    assert_eq!(
        run(GameVersion::V26_3),
        (
            vec!["fast_sliding"],
            "minecraft:water".to_owned(),
            "minecraft:water".to_owned(),
            "minecraft:water".to_owned()
        )
    );
    assert_eq!(
        run(GameVersion::V26_4),
        (
            vec!["cold"],
            "minecraft:frosted_ice".to_owned(),
            "minecraft:water".to_owned(),
            "minecraft:frosted_ice".to_owned()
        )
    );
}

/// What the cube posted: event and source.
fn posted(
    world: &mut MemoryWorld,
) -> Vec<(crate::world::game_event::GameEvent, Option<EntityRef>)> {
    world
        .take_game_events()
        .into_iter()
        .map(|post| (post.event, post.context.source))
        .collect()
}

/// Swallowing posts the body slot's change and the cube's own `entity_interact`; priming
/// posts `prime_fuse`; shearing posts `unequip`, then the player's `shear`.
#[test]
fn swallowing_priming_and_shearing_post_game_events() {
    use crate::world::game_event::GameEvent;

    let listen = |world: &mut MemoryWorld, id: i32| {
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .tick_count = 1;
        world.listen(BlockPos::new(0, 64, 0), 16);
        world.take_game_events();
    };
    let cube = |id| Some(EntityRef::Stored(id));

    let mut world = MemoryWorld::new();
    player_holding(&mut world, "minecraft:tnt");
    let id = add_sulfur(&mut world);
    listen(&mut world, id);
    run(&mut world, id, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(
        posted(&mut world),
        [
            (GameEvent::UNEQUIP, cube(id)),
            (GameEvent::ENTITY_INTERACT, cube(id)),
        ]
    );

    let mut world = MemoryWorld::new();
    world.context().rules.tnt_explodes = true;
    let lit = sulfur_holding(&mut world, "minecraft:tnt");
    listen(&mut world, lit);
    assert!(run(&mut world, lit, |cx| prime_time(cx, false)));
    assert!(!run(&mut world, lit, |cx| prime_time(cx, false)));
    assert_eq!(posted(&mut world), [(GameEvent::PRIME_FUSE, cube(lit))]);

    let mut world = MemoryWorld::new();
    player_holding(&mut world, "minecraft:shears");
    let sheared = sulfur_holding(&mut world, "minecraft:white_wool");
    listen(&mut world, sheared);
    run(&mut world, sheared, |cx| interact(cx, 7, Hand::Main));
    assert_eq!(
        posted(&mut world),
        [
            (GameEvent::UNEQUIP, cube(sheared)),
            (GameEvent::SHEAR, Some(EntityRef::Player(7))),
        ]
    );
}

/// `playerPush`: the speed is the player's known speed, not its server motion; a rider pushes
/// from its root vehicle's position, at 0.16 instead of 0.3, with the vehicle's known speed
/// when it does not steer it.
#[test]
fn a_sulfur_cube_is_pushed_by_the_known_speed_of_a_player_or_its_vehicle() {
    for ridden in [false, true] {
        let mut world = MemoryWorld::new();
        let cube = sulfur_holding(&mut world, "minecraft:oak_planks");
        let mut facts = PlayerFacts::standing(7, Vec3::new(AT.x - 0.5, AT.y, AT.z));
        if ridden {
            let horse = world.add_mob("minecraft:horse", Vec3::new(AT.x - 1.0, AT.y, AT.z));
            let base = &mut world.context().entities.get_mut(horse).unwrap().base;
            base.compute_speed();
            base.pos.x += 0.2;
            base.compute_speed();
            facts.vehicle = Some(horse);
        } else {
            facts.known_movement = Vec3::new(0.2, 0.0, 0.0);
        }
        world.add_player(facts);
        // The archetype's knockback resistance scales the push (it may be negative).
        let resistance = run(&mut world, cube, |cx| {
            cx.attribute(crate::attribute::definitions::names::KNOCKBACK_RESISTANCE)
        });
        run(&mut world, cube, ai_step);
        let pushed = world.context_ref().entities.get(cube).unwrap().base.motion;
        let scale = f64::from(if ridden { 0.16_f32 } else { 0.3_f32 });
        let expected = 0.2 * 2.0 * scale * (1.0 - resistance).max(0.0);
        assert!(expected > 0.0, "{resistance}");
        assert!(
            (pushed.x - expected).abs() < 1e-7,
            "{ridden} {pushed:?} {expected}"
        );
    }
}

/// A cube on a lead that holds `item`, the lead tied to a fence.
fn tied_sulfur(world: &mut MemoryWorld, item: &str) -> i32 {
    let post = BlockPos::new(2, 64, 2);
    world.put(
        post,
        plank_data::blocks::default_state("minecraft:oak_fence").unwrap(),
    );
    let id = sulfur_holding(world, item);
    let knot = crate::entity::mob::leash::get_or_create_knot(world, post).unwrap();
    assert!(crate::entity::mob::leash::set_leashed_to(
        world,
        id,
        crate::entity::EntityRef::Stored(knot)
    ));
    id
}

fn leads(world: &MemoryWorld) -> usize {
    count_items(world, "minecraft:lead")
}

fn count_items(world: &MemoryWorld, name: &str) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| match &entity.kind {
            crate::entity::EntityKind::Item(item) => item.stack().item().name() == name,
            _ => false,
        })
        .count()
}

/// `Bucketable.bucketMobPickup` drops the leash before the cube goes into the bucket.
#[test]
fn a_leashed_sulfur_cube_taken_with_a_bucket_leaves_its_lead() {
    let mut found = Vec::new();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        let _selection = select_version(version);
        let mut world = MemoryWorld::new();
        let id = tied_sulfur(&mut world, "minecraft:stone");
        let mut taker = PlayerFacts::standing(1, AT);
        taker.hands[0] = item_id("minecraft:bucket");
        world.add_player(taker);
        let taken = run(&mut world, id, |cx| {
            bucket_pickup(cx, 1, Hand::Main, item_id("minecraft:bucket"))
        });
        assert!(taken.consumes_action(), "{taken:?}");
        assert!(world.context_ref().entities.get(id).is_none());
        found.push((version, leads(&world)));
    }
    assert_eq!(found, [(GameVersion::V26_3, 1), (GameVersion::V26_4, 1)]);
}

/// `SulfurCube.tickFuse` drops the leash when the fuse runs out, with or without the blast.
#[test]
fn a_leashed_sulfur_cube_whose_fuse_runs_out_leaves_its_lead() {
    let mut found = Vec::new();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        let _selection = select_version(version);
        let mut world = MemoryWorld::new();
        let id = tied_sulfur(&mut world, "minecraft:tnt");
        world.context().rules.tnt_explodes = false;
        if let Species::SulfurCube(data) = &mut mob_mut(&mut world, id).species {
            data.fuse = 0;
        }
        assert!(run(&mut world, id, tick_fuse));
        assert!(world.context_ref().entities.get(id).is_none());
        found.push((version, leads(&world)));
    }
    assert_eq!(found, [(GameVersion::V26_3, 1), (GameVersion::V26_4, 1)]);
}
