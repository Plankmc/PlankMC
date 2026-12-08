//! CS's spider tests: goals, `finalizeSpawn` draws (effects, the jockey roll), climbing,
//! daylight targeting, the leap and the immunities.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::{BlockPos, Vec3};

use super::{can_be_affected, climbable_override, ignores_cobweb, random_effect};
use crate::entity::ai::goal::combat::{LeapAtTargetGoal, MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::target::{EntityClass, NearestAttackableTargetGoal};
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::spawn::{SpawnGroupData, create, finalize_with};
use crate::entity::players::NoPlayers;
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::hooks::{SpawnReason, TargetReason};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn st(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(name).unwrap()
}

fn mob_of(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn record(entity: &Entity) -> &crate::entity::mob::Mob {
    match &entity.kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

/// Whether two randoms are at the same point of their sequence.
fn same(a: &JavaRandom, b: &JavaRandom) -> bool {
    let (mut a, mut b) = (a.clone(), b.clone());
    a.next_long() == b.next_long()
}

/// Hard, with the special multiplier at 1.
fn hard() -> DifficultyInstance {
    DifficultyInstance::new(3, 3_600_000, 3_600_000, 1.0)
}

/// The goals and targets in insertion order, the wall climber's navigation.
#[test]
fn goals_in_insertion_order() {
    for name in ["minecraft:spider", "minecraft:cave_spider"] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(name, AT);
        let mob = mob_of(&mut world, id);
        let ai = mob.ai.as_deref().unwrap();
        let goals: Vec<(i32, &str)> = ai
            .goals
            .goals
            .iter()
            .map(|g| (g.priority, g.goal.java_name()))
            .collect();
        assert_eq!(
            goals,
            [
                (1, "FloatGoal"),
                (2, "AvoidEntityGoal"),
                (3, "LeapAtTargetGoal"),
                (4, "SpiderAttackGoal"),
                (5, "WaterAvoidingRandomStrollGoal"),
                (6, "LookAtPlayerGoal"),
                (6, "RandomLookAroundGoal"),
            ]
        );
        let targets: Vec<(i32, &str)> = ai
            .targets
            .goals
            .iter()
            .map(|g| (g.priority, g.goal.java_name()))
            .collect();
        assert_eq!(
            targets,
            [
                (1, "HurtByTargetGoal"),
                (2, "SpiderTargetGoal"),
                (3, "SpiderTargetGoal"),
            ]
        );
        assert!(matches!(
            ai.navigation.kind,
            crate::entity::ai::navigation::NavKind::WallClimber { .. }
        ));
    }
}

/// The draws `Spider.finalizeSpawn` makes from `l` without a jockey: `Mob`'s part, the jockey
/// roll, and for an empty group on hard the effect rolls. Returns the jockey roll and the
/// effect.
fn replay(l: &mut LegacyRandom, hard: bool, empty_group: bool) -> (i32, Option<&'static str>) {
    l.triangle(0.0, 0.114_850_000_000_000_01);
    l.next_float();
    let jockey = l.next_int_bounded(100);
    let mut effect = None;
    if empty_group && hard && l.next_float() < 0.1 {
        effect = Some(random_effect(l.next_int_bounded(5)));
    }
    (jockey, effect)
}

/// A level seeded with `seed` and a fresh spider (not added).
fn spider_in(seed: i64, difficulty: i32) -> (MemoryWorld, Entity) {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = difficulty;
    world.seed_randoms(7, seed, 3);
    let spider = create(&mut world, type_of("minecraft:spider"), AT);
    (world, spider)
}

/// The first level seed whose replay passes `accept`.
fn seed_where(hard: bool, accept: impl Fn(i32, Option<&'static str>) -> bool) -> i64 {
    (0..100_000)
        .find(|&seed| {
            let (jockey, effect) = replay(&mut LegacyRandom::new(seed), hard, true);
            accept(jockey, effect)
        })
        .unwrap()
}

/// On normal: `Mob`'s part and the jockey roll only; the group gets no effect.
#[test]
fn finalize_on_normal_draws_no_effect() {
    let seed = seed_where(false, |jockey, _| jockey != 0);
    let (mut world, mut spider) = spider_in(seed, 2);
    let mut expected = world.context_ref().random.clone();
    replay(&mut expected, false, true);
    let e = world.context_ref().entity_random.clone();
    let mut group = SpawnGroupData::default();
    finalize_with(
        &mut world,
        &mut spider,
        SpawnReason::Natural,
        &mut group,
        hard(),
    );
    assert_eq!(world.context_ref().random, expected);
    assert!(same(&world.context_ref().entity_random, &e));
    assert_eq!(group.spider, Some(None));
    assert!(record(&spider).living.effects.is_empty());
}

/// On hard a group's first spider may roll an endless effect; the group's next spider gets
/// it without the effect rolls.
#[test]
fn finalize_on_hard_shares_the_group_effect() {
    let seed = seed_where(true, |jockey, effect| jockey != 0 && effect.is_some());
    let (mut world, mut spider) = spider_in(seed, 3);
    let mut expected = world.context_ref().random.clone();
    let (_, effect) = replay(&mut expected, true, true);
    let mut group = SpawnGroupData::default();
    finalize_with(
        &mut world,
        &mut spider,
        SpawnReason::Natural,
        &mut group,
        hard(),
    );
    assert_eq!(world.context_ref().random, expected);
    assert_eq!(group.spider, Some(effect));
    let id = u32::from(plank_data::effects::mob_effect_id(effect.unwrap()).unwrap());
    let instance = record(&spider).living.effects.get(id).unwrap();
    assert_eq!(
        (instance.duration, instance.amplifier),
        (crate::living::effects::INFINITE_DURATION, 0)
    );

    let mut second = create(&mut world, type_of("minecraft:spider"), AT);
    let mut expected = world.context_ref().random.clone();
    replay(&mut expected, true, false);
    finalize_with(
        &mut world,
        &mut second,
        SpawnReason::Natural,
        &mut group,
        hard(),
    );
    if world.context_ref().random == expected {
        assert!(record(&second).living.effects.has(id));
    } else {
        // This seed rolled a jockey for the second spider: its skeleton drew more.
        assert_ne!(world.context_ref().random, expected);
    }
    assert_eq!(
        [
            random_effect(0),
            random_effect(1),
            random_effect(2),
            random_effect(3),
            random_effect(4)
        ],
        [
            "minecraft:speed",
            "minecraft:speed",
            "minecraft:strength",
            "minecraft:regeneration",
            "minecraft:invisibility"
        ]
    );
}

/// The skeleton jockey roll creates and finalizes a skeleton (from `E` its constructor, from
/// `L` its `finalizeSpawn`) that waits for its spider: neither is stored until `add_mob`.
#[test]
fn jockey_roll_keeps_the_skeleton_draws() {
    let (world, spider) = jockey_spider();
    assert_eq!(world.context_ref().entities.iter().count(), 0);
    assert_eq!(spider.base.passenger_ids.len(), 1);
    let rider = &world.context_ref().mob_tick.jockey_riders;
    assert_eq!(rider.len(), 1);
    assert_eq!(rider[0].base.vehicle, Some(spider.base.id));
    assert_eq!(rider[0].base.id, spider.base.passenger_ids[0]);
}

/// A spider whose `finalizeSpawn` rolled the skeleton jockey (on normal), not added.
fn jockey_spider() -> (MemoryWorld, Entity) {
    let seed = seed_where(false, |jockey, _| jockey == 0);
    let (mut world, mut spider) = spider_in(seed, 2);
    let mut without_skeleton = world.context_ref().random.clone();
    replay(&mut without_skeleton, false, true);
    let e = world.context_ref().entity_random.clone();
    let mut group = SpawnGroupData::default();
    finalize_with(
        &mut world,
        &mut spider,
        SpawnReason::Natural,
        &mut group,
        hard(),
    );
    assert_ne!(world.context_ref().random, without_skeleton);
    assert!(!same(&world.context_ref().entity_random, &e));
    (world, spider)
}

/// `addFreshEntityWithPassengers`: the spider joins first, then its skeleton riding it.
#[test]
fn the_skeleton_jockey_joins_after_its_spider_and_rides_it() {
    let (mut world, spider) = jockey_spider();
    let skeleton = spider.base.passenger_ids[0];
    let id = crate::entity::mob::spawn::add_mob(&mut world, spider, SpawnReason::Natural).unwrap();
    assert!(world.context_ref().mob_tick.jockey_riders.is_empty());
    let rider = world.context_ref().entities.get(skeleton).unwrap();
    assert_eq!(crate::entity::mount::vehicle(rider), Some(id));
    assert!(crate::entity::mount::carries(&world, id, skeleton));
}

/// Cancels `entity.spawn` for one entity type.
#[derive(Debug)]
struct CancelType(&'static str);

impl crate::hooks::GameHooks for CancelType {
    fn active(&self) -> bool {
        true
    }

    fn entity_spawn(
        &self,
        _scope: crate::hooks::Scope,
        event: &crate::hooks::EntitySpawn,
    ) -> crate::hooks::Decision {
        if event.entity_type == self.0 {
            crate::hooks::Decision::Cancel
        } else {
            crate::hooks::Decision::Allow
        }
    }
}

/// A cancelled half of a spider jockey discards the pair.
#[test]
fn a_cancelled_half_of_a_spider_jockey_discards_the_pair() {
    for cancelled in ["minecraft:spider", "minecraft:skeleton"] {
        let (mut world, spider) = jockey_spider();
        world.context().hooks = std::sync::Arc::new(CancelType(cancelled));
        assert_eq!(
            crate::entity::mob::spawn::add_mob(&mut world, spider, SpawnReason::Natural),
            None,
            "{cancelled}"
        );
        assert_eq!(
            world.context_ref().entities.iter().count(),
            0,
            "{cancelled}"
        );
        assert!(world.context_ref().mob_tick.jockey_riders.is_empty());
    }
}

/// A cave spider's `finalizeSpawn` draws nothing.
#[test]
fn cave_spider_finalize_draws_nothing() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 3;
    let mut cave = create(&mut world, type_of("minecraft:cave_spider"), AT);
    let l = world.context_ref().random.clone();
    let e = world.context_ref().entity_random.clone();
    let mut group = SpawnGroupData::default();
    finalize_with(
        &mut world,
        &mut cave,
        SpawnReason::Natural,
        &mut group,
        hard(),
    );
    assert_eq!(world.context_ref().random, l);
    assert!(same(&world.context_ref().entity_random, &e));
    assert!(group.is_empty());
}

/// Poison never affects spiders; cobwebs never hold them.
#[test]
fn immunities() {
    let poison = u32::from(plank_data::effects::mob_effect_id("minecraft:poison").unwrap());
    let speed = u32::from(plank_data::effects::mob_effect_id("minecraft:speed").unwrap());
    assert!(!can_be_affected("minecraft:spider", poison));
    assert!(!can_be_affected("minecraft:cave_spider", poison));
    assert!(can_be_affected("minecraft:spider", speed));
    assert!(can_be_affected("minecraft:zombie", poison));
    assert!(ignores_cobweb(type_of("minecraft:cave_spider")));
    assert!(!ignores_cobweb(type_of("minecraft:zombie")));

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:spider", AT);
    let added = crate::entity::mob::living::with_living(&mut world, id, |state, ctx| {
        crate::living::effects::add_effect(
            state,
            ctx,
            crate::living::effects::MobEffectInstance::new(poison, 100, 0),
        )
    });
    assert_eq!(added, Some(false));
    assert!(!mob_of(&mut world, id).living.effects.has(poison));
}

/// A spider pushing into a wall sets its climbing flag (synched) and climbs it.
#[test]
fn climbs_walls() {
    let mut world = MemoryWorld::new();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), st("stone"));
            for y in 64..72 {
                if x == 2 {
                    world.put(BlockPos::new(x, y, z), st("stone"));
                }
            }
        }
    }
    let id = world.add_mob("minecraft:spider", Vec3::new(1.2, 64.0, 0.5));
    {
        let mob = mob_of(&mut world, id);
        let ai = mob.ai.as_deref_mut().unwrap();
        ai.goals.goals.clear();
        ai.targets.goals.clear();
    }
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    let flags = index(type_of("minecraft:spider"), "DATA_FLAGS_ID").unwrap();
    let mut climbed = false;
    for tick in 0..6 {
        {
            let base = &mut world.context().entities.get_mut(id).unwrap().base;
            base.motion = Vec3::new(0.3, base.motion.y, 0.0);
        }
        crate::entity::mob::tick::tick(&mut world, &mut NoPlayers, id);
        let entity = world.context_ref().entities.get(id).unwrap();
        assert!(entity.base.horizontal_collision, "tick {tick}");
        assert_eq!(climbable_override(record(entity)), Some(true));
        assert_eq!(entity.base.data.get(flags), Some(&DataValue::Byte(1)));
        climbed |= entity.base.pos.y > 64.1;
    }
    assert!(climbed, "the spider climbs the wall");
}

/// The spider's target goal searches only in the dark (no draw in the light).
#[test]
fn targets_only_in_the_dark() {
    let mut h = Harness::new("minecraft:spider", AT);
    h.world.put(BlockPos::new(0, 63, 0), st("stone"));
    let mut goal = NearestAttackableTargetGoal::spider(EntityClass::Player);
    let e = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(
        same(&h.world.context_ref().entity_random, &e),
        "no draw in the light"
    );
    h.world.fill_sky_light(0);
    let mut expected = h.world.context_ref().entity_random.clone();
    expected.next_int(5);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(same(&h.world.context_ref().entity_random, &expected));
}

/// In the light the spider's melee may forget its target (`E.nextInt(100) == 0`); in the
/// dark it does not draw.
#[test]
fn attack_forgets_targets_in_the_light() {
    let seed = (0..100_000_i64)
        .find(|&seed| JavaRandom::new(seed).next_int(100) == 0)
        .unwrap();
    let mut h = Harness::new("minecraft:spider", AT);
    h.world.put(BlockPos::new(0, 63, 0), st("stone"));
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(2.5, 64.0, 0.5));
    h.mob(|cx| cx.set_target(Some(EntityRef::Stored(cow)), TargetReason::Unknown));
    h.world.seed_randoms(seed, 1, 1);
    let mut goal = MeleeAttackGoal::new(MeleeKind::Spider, 1.0, true);
    assert!(!h.run(|cx| goal.can_continue(cx)));
    assert_eq!(mob_of(&mut h.world, h.id).mob.target, None);

    h.mob(|cx| cx.set_target(Some(EntityRef::Stored(cow)), TargetReason::Unknown));
    h.world.fill_sky_light(0);
    h.world.seed_randoms(seed, 1, 1);
    let e = h.world.context_ref().entity_random.clone();
    assert!(h.run(|cx| goal.can_continue(cx)));
    assert!(same(&h.world.context_ref().entity_random, &e));
}

/// The leap: a target 2 to 4 blocks away from the ground, `E.nextInt(3) == 0`; the motion
/// toward it.
#[test]
fn leaps_at_close_targets() {
    let seed = (0..100_000_i64)
        .find(|&seed| JavaRandom::new(seed).next_int(3) == 0)
        .unwrap();
    let mut h = Harness::new("minecraft:spider", AT);
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
    h.mob(|cx| cx.set_target(Some(EntityRef::Stored(cow)), TargetReason::Unknown));
    let mut goal = LeapAtTargetGoal::new(0.4);
    h.mob(|cx| cx.base_mut().on_ground = false);
    assert!(!h.run(|cx| goal.can_use(cx)), "not from the air");
    h.mob(|cx| cx.base_mut().on_ground = true);
    h.world.seed_randoms(seed, 1, 1);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    let motion = h.mob(|cx| cx.base().motion);
    assert_eq!(motion, Vec3::new(0.4, f64::from(0.4_f32), 0.0));
    assert!(!h.run(|cx| goal.can_continue(cx)), "on the ground");

    let far = h.world.add_mob("minecraft:cow", Vec3::new(5.5, 64.0, 0.5));
    h.mob(|cx| cx.set_target(Some(EntityRef::Stored(far)), TargetReason::Unknown));
    assert!(!h.run(|cx| goal.can_use(cx)), "beyond 4 blocks");
}

/// `Monster.updateNoActionTime`: a monster in the light (value above 0.5) idles two more ticks
/// per `aiStep`, none in the dark; animals add nothing and the witch only its raider's 2.
#[test]
fn monsters_in_the_light_idle_faster() {
    use crate::entity::mob::kinds::pre_ai_step;
    for (name, lit, dark) in [
        ("minecraft:zombie", 2, 0),
        ("minecraft:husk", 2, 0),
        ("minecraft:skeleton", 2, 0),
        ("minecraft:creeper", 2, 0),
        ("minecraft:spider", 2, 0),
        ("minecraft:cave_spider", 2, 0),
        ("minecraft:enderman", 2, 0),
        ("minecraft:witch", 2, 2),
        ("minecraft:cow", 0, 0),
        ("minecraft:slime", 0, 0),
    ] {
        let mut h = Harness::new(name, AT);
        h.world.put(BlockPos::new(0, 63, 0), st("stone"));
        let before = mob_of(&mut h.world, h.id).mob.body.no_action_time;
        h.mob(pre_ai_step);
        let after = mob_of(&mut h.world, h.id).mob.body.no_action_time;
        assert_eq!(after - before, lit, "{name} in the light");
        h.world.fill_sky_light(0);
        h.mob(pre_ai_step);
        let dark_after = mob_of(&mut h.world, h.id).mob.body.no_action_time;
        assert_eq!(dark_after - after, dark, "{name} in the dark");
    }
}
