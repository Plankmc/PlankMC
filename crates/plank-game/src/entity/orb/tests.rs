//! Experience orbs: the award ladder, the merges, following and Mending (D15, S6).

#![allow(clippy::many_single_char_names, reason = "orbs named by letter")]

use plank_data::blocks::default_state;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_nbt::Tag;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::{nbt, tick_entities};
use crate::loot::random::LegacyRandom;
use crate::loot::tests::tool;
use crate::world::memory::MemoryWorld;

/// A stone floor at y = −61 over x, z in −4..=20.
fn floor_world() -> MemoryWorld {
    let stone = default_state("minecraft:stone").unwrap();
    let mut world = MemoryWorld::new();
    for x in -4..=20 {
        for z in -4..=20 {
            world.put(BlockPos::new(x, -61, z), stone);
        }
    }
    world
}

/// Adds an orb record with entity id `id`, worth `value`, at rest at `pos`.
fn add_orb(world: &mut MemoryWorld, id: i32, value: i32, pos: Vec3) -> i32 {
    let entity = new_entity(
        id,
        0x5000 + u128::from(id.unsigned_abs()),
        pos,
        value,
        Vec3::default(),
        0.0,
    );
    world.context().entities.add(entity)
}

fn orb(world: &MemoryWorld, id: i32) -> Option<&ExperienceOrb> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::ExperienceOrb(orb) => Some(orb),
        _ => None,
    }
}

fn orbs(world: &MemoryWorld) -> Vec<(i32, i32, i32)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::ExperienceOrb(orb) => Some((e.id(), orb.value, orb.count)),
            _ => None,
        })
        .collect()
}

#[test]
fn paper_award_ladder() {
    // S6: 2 → 1 + 1, 6 → 3 + 3, 7 → one orb, 10 × 0.7 = 7 → one orb.
    assert_eq!(split(2), [1, 1]);
    // A ghast's 5 experience: 3 + 1 + 1 (three orbs, as Paper drops).
    assert_eq!(split(5), [3, 1, 1]);
    assert_eq!(split(6), [3, 3]);
    assert_eq!(split(7), [7]);
    assert_eq!(split(16), [7, 7, 1, 1]);
    assert_eq!(split(17), [17]);
    assert_eq!(split(0), Vec::<i32>::new());
    assert_eq!(split(-5), Vec::<i32>::new());
    // Vanilla's top step, then Paper's: strictly above each step.
    assert_eq!(experience_value(4957), 2477);
    assert_eq!(experience_value(4958), 4957);
    assert_eq!(experience_value(9923), 4957);
    assert_eq!(experience_value(9924), 9923);
    assert_eq!(experience_value(162_670_129), 81_335_063);
    assert_eq!(experience_value(162_670_130), 162_570_130);
    assert_eq!(experience_value(i32::MAX), i32::MAX - 100_000);
    let total: i64 = split(1_000_000).iter().map(|&v| i64::from(v)).sum();
    assert_eq!(total, 1_000_000);
}

#[test]
fn spawn_merge_mod_40_level_random() {
    let mut world = floor_world();
    let pos = Vec3::new(2.5, -59.5, 2.5);
    let seed = 99;
    let group = LegacyRandom::new(seed).next_int_bounded(40);
    // A congruent orb of another value, one of the same value but another class, then a
    // congruent one of the same value: only the last takes the award.
    let other_value = add_orb(&mut world, 40 + group, 1, pos);
    let other_class = add_orb(&mut world, 41 + group, 3, pos);
    let target = add_orb(&mut world, 80 + group, 3, pos);
    if let Some(EntityKind::ExperienceOrb(orb)) = world
        .context()
        .entities
        .get_mut(target)
        .map(|e| &mut e.kind)
    {
        orb.age = 55;
    }
    world.context().random = LegacyRandom::new(seed);
    world.context().events.entities.take();
    award(&mut world, pos, 3);
    assert_eq!(orb(&world, target).map(|o| (o.count, o.age)), Some((2, 0)));
    assert_eq!(orb(&world, other_value).unwrap().count, 1);
    assert_eq!(orb(&world, other_class).unwrap().count, 1);
    assert!(
        world.context_ref().events.entities.is_empty(),
        "a merge adds nothing"
    );
    // Away from every orb: a new one, paired at once, with its value synched (dirty).
    world.context().entity_ids = crate::entity::EntityIds::new();
    let far = Vec3::new(12.5, -59.5, 12.5);
    award(&mut world, far, 3);
    let new: Vec<_> = orbs(&world)
        .into_iter()
        .filter(|(id, _, _)| ![other_value, other_class, target].contains(id))
        .collect();
    assert_eq!(new.len(), 1);
    let (id, value, count) = new[0];
    assert_eq!((value, count), (3, 1));
    assert_eq!(
        world.context_ref().events.entities.events(),
        [EntityEvent::Spawned { id }]
    );
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.pos, far);
    assert!(base.data.is_dirty_at(DATA_VALUE));
    assert_eq!(base.data.get(DATA_VALUE), Some(&DataValue::Int(3)));
    assert!(base.motion.x.abs() <= 0.2 && base.motion.z.abs() <= 0.2);
    assert!((0.0..0.4).contains(&base.motion.y));
    // After drops: only queued in the world outbox, behind the item spawns.
    let after = Vec3::new(16.5, -59.5, 2.5);
    award_after_drops(&mut world, after, 6);
    award_after_drops(&mut world, after, 0);
    assert_eq!(
        world.context_ref().events.events(),
        [WorldEvent::AwardExperience {
            pos: after,
            amount: 6
        }]
    );
    assert_eq!(orbs(&world).len(), 4);
    // The application's award of it: two orbs of 3 (S6), returned for pairing, no `Spawned`.
    let added = award_unpaired(&mut world, after, 6);
    assert_eq!(added.len(), 2);
    assert_eq!(world.context_ref().events.entities.events().len(), 1);
    assert_eq!(orbs(&world).len(), 6);
}

#[test]
fn periodic_merge_every_20() {
    let mut world = floor_world();
    let pos = Vec3::new(4.5, -60.0, 4.5);
    // Consecutive ids never merge (S6); ids 40 apart with the same value do, on tick count 1
    // of each 20.
    let a = add_orb(&mut world, 3, 3, pos);
    let b = add_orb(&mut world, 4, 3, pos);
    let c = add_orb(&mut world, 43, 3, pos);
    let d = add_orb(&mut world, 83, 1, pos);
    if let Some(EntityKind::ExperienceOrb(orb)) =
        world.context().entities.get_mut(c).map(|e| &mut e.kind)
    {
        orb.age = 7;
        orb.count = 2;
    }
    // Tick 1: `a` ticks first and absorbs `c` (count summed, the smaller age).
    tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    assert_eq!(orb(&world, a).map(|o| o.count), Some(3));
    assert!(orb(&world, c).is_none());
    assert_eq!(orb(&world, b).unwrap().count, 1);
    assert_eq!(orb(&world, d).unwrap().count, 1, "another value");
    assert_eq!(
        orb(&world, a).unwrap().age,
        1,
        "min(0, 7), then the tick's age"
    );
    // A congruent newcomer scans on its own tick count 1 and absorbs `a`.
    for _ in 0..10 {
        tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    }
    let e = add_orb(&mut world, 123, 3, pos);
    tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    assert!(orb(&world, a).is_none(), "absorbed by the newcomer's scan");
    assert_eq!(orb(&world, e).map(|o| o.count), Some(4));
    // Between scans nothing merges, and other classes never do.
    for _ in 0..40 {
        tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    }
    assert_eq!(orb(&world, b).unwrap().count, 1);
    assert_eq!(orb(&world, e).unwrap().count, 4);
}

#[test]
fn follow_nearest_within_8() {
    let mut world = floor_world();
    let near = PlayerFacts::standing(100, Vec3::new(10.5, -60.0, 4.5));
    let mut spectator = PlayerFacts::standing(101, Vec3::new(5.5, -60.0, 4.5));
    spectator.spectator = true;
    let far = PlayerFacts::standing(102, Vec3::new(4.5, -60.0, 13.0));
    world.add_player(spectator);
    world.add_player(near);
    world.add_player(far);
    let id = add_orb(&mut world, 7, 1, Vec3::new(4.5, -60.0, 4.5));
    tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    // The spectator is skipped; 8.5 blocks is out of range: the player 6 blocks away.
    assert_eq!(orb(&world, id).unwrap().following, Some(100));
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!(motion.x > 0.0, "pulled towards +x: {motion:?}");
    // (1 − d/8)² × 0.1 along the direction to the mid-eye height, before friction.
    let pos = Vec3::new(4.5, -60.0, 4.5);
    let target = Vec3::new(10.5, -60.0 + 1.62 / 2.0, 4.5);
    let d = ((target.x - pos.x).powi(2) + (target.y - pos.y).powi(2)).sqrt();
    let pull = (1.0 - d / 8.0).powi(2) * 0.1 * (target.x - pos.x) / d;
    let friction = f64::from(0.6_f32 * 0.98_f32);
    assert!(
        (motion.x - pull * friction).abs() < 1e-9,
        "{} vs {}",
        motion.x,
        pull * friction
    );
    // Nobody within 8 blocks: nothing followed.
    let mut alone = floor_world();
    alone.add_player(PlayerFacts::standing(100, Vec3::new(14.0, -60.0, 4.5)));
    let id = add_orb(&mut alone, 7, 1, Vec3::new(4.5, -60.0, 4.5));
    tick_entities(&mut alone, &mut crate::entity::players::NoPlayers);
    assert_eq!(orb(&alone, id).unwrap().following, None);
}

#[test]
fn falls_and_bounces_with_the_orb_constants() {
    let mut world = floor_world();
    let id = add_orb(&mut world, 9, 1, Vec3::new(2.5, -58.0, 2.5));
    tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    // Gravity 0.03 then the 0.98 drag.
    assert!((base.motion.y - (-0.03 * f64::from(0.98_f32))).abs() < 1e-12);
    // It lands, bounces with −0.4 × the fall speed while that beats gravity, and rests.
    let mut bounced = false;
    for _ in 0..80 {
        let before = world.context_ref().entities.get(id).unwrap().base.motion.y;
        tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
        let after = world.context_ref().entities.get(id).unwrap().base.motion.y;
        bounced |= before < -0.03 && after > 0.0;
    }
    assert!(bounced);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert!(base.on_ground && (base.pos.y - -60.0).abs() < 1e-9);
    assert_eq!(orb(&world, id).unwrap().age, 81);
}

#[test]
fn mending_recursion() {
    let mut random = JavaRandom::new(5);
    let mut pickaxe = tool("minecraft:diamond_pickaxe", &[("mending", 1)]);
    pickaxe.set(ComponentType::DAMAGE, ComponentValue::Int(100));
    let mut equipment = vec![ItemStack::EMPTY; 8];
    equipment[0] = pickaxe;
    let mut changed = [false; 8];
    // S6: an orb of 5 repairs 10 and leaves nothing.
    assert_eq!(
        repair_player_items(&mut equipment, 5, &mut random, &mut changed),
        0
    );
    assert_eq!(equipment[0].damage(), 90);
    assert_eq!(
        changed,
        [true, false, false, false, false, false, false, false]
    );
    // Damage 3 and an orb of 7: 3 repaired for 3 × 7 / 14 = 1 point, then nothing damaged
    // remains: 6 points for the player.
    equipment[0].set(ComponentType::DAMAGE, ComponentValue::Int(3));
    let mut changed = [false; 8];
    assert_eq!(
        repair_player_items(&mut equipment, 7, &mut random, &mut changed),
        6
    );
    assert_eq!(equipment[0].damage(), 0);
    // Two mended items: the points left over go to the other one (picking the pickaxe first
    // repairs 1 for no point, then 8 on the boots).
    let mut boots = tool("minecraft:diamond_boots", &[("mending", 1)]);
    boots.set(ComponentType::DAMAGE, ComponentValue::Int(50));
    equipment[0].set(ComponentType::DAMAGE, ComponentValue::Int(1));
    equipment[2] = boots;
    let mut changed = [false; 8];
    let left = repair_player_items(&mut equipment, 4, &mut random, &mut changed);
    assert_eq!(left, 0);
    let repaired = (1 - equipment[0].damage()) + (50 - equipment[2].damage());
    assert!(repaired == 8 || repaired == 9, "{repaired}");
    // No Mending, or nothing damaged: every point is left.
    let mut plain = vec![tool("minecraft:diamond_pickaxe", &[("unbreaking", 1)])];
    plain[0].set(ComponentType::DAMAGE, ComponentValue::Int(9));
    assert_eq!(
        repair_player_items(&mut plain, 5, &mut random, &mut [false]),
        5
    );
    assert_eq!(plain[0].damage(), 9);
}

#[test]
fn value_saved_as_int() {
    let mut world = floor_world();
    let id = add_orb(&mut world, 11, 40_000, Vec3::new(1.5, -60.0, 1.5));
    let entity = world.context_ref().entities.get(id).unwrap().clone();
    let saved = nbt::encode(&entity).unwrap();
    // Paper keeps the value an int (vanilla's short would wrap 40000).
    assert_eq!(saved.get("Value"), Some(&Tag::Int(40_000)));
    assert_eq!(saved.get("Count"), Some(&Tag::Int(1)));
    assert_eq!(saved.get("Health"), Some(&Tag::Short(5)));
    assert_eq!(saved.get("Age"), Some(&Tag::Short(0)));
}

/// MV-B2: in lava, 26.4 draws the pop from a random seeded with the orb's UUID and the game
/// time (so the client predicts it and the orb syncs); 26.3 draws the four floats from the
/// entity random.
#[test]
fn mv_b2_lava_pop_uses_the_synchronized_random_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let uuid = 0x1234_5678_9abc_def0_1122_3344_5566_7788_u128;
    let mut world = floor_world();
    world.set_game_time(99);
    let mut expected = world.context_ref().entity_random.clone();
    let ex = (expected.next_float() - expected.next_float()) * 0.2;
    let ez = (expected.next_float() - expected.next_float()) * 0.2;
    let before = format!("{:?}", world.context_ref().entity_random);
    let (x, z, synced) = lava_pop(&mut world, uuid);
    assert!(!synced);
    assert_eq!((x, z), (ex, ez));
    assert_ne!(format!("{:?}", world.context_ref().entity_random), before);

    game_data::with_version(GameVersion::V26_4, || {
        let mut world = floor_world();
        world.set_game_time(99);
        let before = format!("{:?}", world.context_ref().entity_random);
        let (x, z, synced) = lava_pop(&mut world, uuid);
        assert!(synced);
        assert_eq!(
            format!("{:?}", world.context_ref().entity_random),
            before,
            "the entity random is left alone"
        );
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            reason = "the low 64 bits of the UUID, as Java's long"
        )]
        let seed = uuid as u64 as i64 ^ 0x63;
        let mut random = JavaRandom::new(seed);
        let ex = (random.next_float() - random.next_float()) * 0.2;
        let ez = (random.next_float() - random.next_float()) * 0.2;
        assert_eq!((x, z), (ex, ez));
    });
}

/// Each piece is offered to the orbs around before it spawns, so a later piece of the same
/// value can join the orb an earlier piece of the same award just made.
#[test]
fn a_piece_can_join_the_orb_the_same_award_spawned() {
    let mut world = floor_world();
    let pos = Vec3::new(2.5, -59.5, 2.5);
    let seed = 99;
    let mut preview = LegacyRandom::new(seed);
    preview.next_int_bounded(40);
    let second_group = preview.next_int_bounded(40);
    // An id the second merge draw picks, for the first orb spawned.
    let first = 40 + second_group;
    while world.context().entity_ids.next() + 1 < first {}
    world.context().random = LegacyRandom::new(seed);
    award(&mut world, pos, 6);
    assert_eq!(orbs(&world), [(first, 3, 2)]);
}

#[test]
fn a_directed_award_turns_every_orb_along_the_direction() {
    let mut world = floor_world();
    let pos = Vec3::new(2.5, -59.5, 2.5);
    let direction = Vec3::new(-1.0, 0.0, 0.0);
    award_with_direction(&mut world, pos, direction, 10);
    let made = orbs(&world);
    assert_eq!(made.iter().map(|o| o.1).collect::<Vec<_>>(), [7, 3]);
    for (id, _, _) in made {
        let base = &world.context_ref().entities.get(id).unwrap().base;
        assert_eq!(base.pos, Vec3::new(2.25, -59.5, 2.5));
        assert!(base.motion.x <= 0.0);
    }
}
