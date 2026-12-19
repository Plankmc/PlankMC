//! WPS's witch tests: goals, the raider codec, the finalize fields, the resistance, drinking
//! and the potion choice of the throw.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::Tag;
use plank_types::{BlockPos, Vec3};

use super::super::super::species::{RaiderData, Species, WitchData};
use super::{DRINKING_MODIFIER, after_magic, ai_step_pre};
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::entity::nbt::{Decoded, decode_with, encode};
use crate::entity::projectile::ProjectileKind;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::recording::{Answer, Call, RecordingHooks};
use crate::hooks::{HookId, SpawnReason};
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

fn harness() -> Harness {
    Harness::new("minecraft:witch", Vec3::new(0.5, 64.0, 0.5))
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    mob_of(h, h.id)
}

fn mob_of(h: &mut Harness, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn witch(h: &mut Harness) -> WitchData {
    plank_mojang::testing::install_registries().expect("official server jar");
    match &mob(h).species {
        Species::Witch(witch) => *witch,
        _ => unreachable!(),
    }
}

fn hooked(h: &mut Harness) -> Arc<RecordingHooks> {
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks
}

/// The witch's goals and target goals in insertion order.
#[test]
fn goals_in_insertion_order() {
    let mut h = harness();
    let ai = mob(&mut h).ai.as_deref().unwrap();
    let names = |selector: &crate::entity::ai::goal::selector::GoalSelector| {
        selector
            .goals
            .iter()
            .map(|g| (g.priority, g.goal.java_name()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&ai.goals),
        [
            // M11c1 IP: `PatrollingMonster`'s and `Raider`'s goals come first.
            (4, "LongDistancePatrolGoal"),
            (1, "ObtainRaidLeaderBannerGoal"),
            (3, "PathfindToRaidGoal"),
            (4, "RaiderMoveThroughVillageGoal"),
            (5, "RaiderCelebration"),
            (1, "FloatGoal"),
            (2, "RangedAttackGoal"),
            (2, "WaterAvoidingRandomStrollGoal"),
            (3, "LookAtPlayerGoal"),
            (3, "RandomLookAroundGoal"),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        [
            (1, "HurtByTargetGoal"),
            (2, "NearestHealableRaiderTargetGoal"),
            (3, "NearestAttackableWitchTargetGoal"),
        ]
    );
}

/// The patrol and raid keys round-trip (`patrol_target` and `RaidId` only when set).
#[test]
fn raider_codec() {
    let mut h = harness();
    if let Species::Witch(witch) = &mut mob(&mut h).species {
        witch.raider = RaiderData {
            patrol_target: Some(BlockPos::new(1, 2, 3)),
            patrol_leader: false,
            patrolling: true,
            wave: 4,
            can_join_raid: true,
            raid: Some(7),
        };
    }
    let entity = h.world.context_ref().entities.get(h.id).unwrap().clone();
    let stored = encode(&entity).unwrap();
    assert_eq!(
        stored.get("patrol_target"),
        Some(&Tag::IntArray(vec![1, 2, 3]))
    );
    assert_eq!(stored.int("Wave"), Some(4));
    assert_eq!(stored.boolean("CanJoinRaid"), Some(true));
    assert_eq!(stored.int("RaidId"), Some(7));
    let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
        panic!("a witch decodes into a record");
    };
    let EntityKind::Mob(record) = &loaded.kind else {
        panic!("a mob");
    };
    let Species::Witch(witch) = &record.species else {
        panic!("a witch");
    };
    assert_eq!(witch.raider.patrol_target, Some(BlockPos::new(1, 2, 3)));
    assert!(witch.raider.patrolling);
    assert_eq!(witch.raider.wave, 4);
    assert_eq!(witch.raider.raid, Some(7));
    assert_eq!(encode(&loaded).unwrap().int("RaidId"), Some(7));

    let fresh = harness();
    let entity = fresh.world.context_ref().entities.get(fresh.id).unwrap();
    assert_eq!(encode(entity).unwrap().get("patrol_target"), None);
}

/// `finalizeSpawn`: `CanJoinRaid` for any reason but natural; the leader roll draws one
/// level float before the mob part.
#[test]
fn finalize_raid_flag_and_leader_roll() {
    for (reason, can_join) in [(SpawnReason::Natural, false), (SpawnReason::Spawner, true)] {
        let mut h = harness();
        let mut entity = h.world.context_ref().entities.get(h.id).unwrap().clone();
        crate::entity::mob::spawn::finalize_spawn(
            &mut h.world,
            &mut entity,
            reason,
            &mut crate::entity::mob::spawn::SpawnGroupData::default(),
        );
        let EntityKind::Mob(record) = &entity.kind else {
            panic!("a mob");
        };
        assert!(
            matches!(&record.species, Species::Witch(w) if w.raider.can_join_raid == can_join),
            "{reason:?}"
        );
        assert!(!matches!(&record.species, Species::Witch(w) if w.raider.patrol_leader));
    }
}

/// Its own damage is 0; `#witch_resistant_to` deals 15%; others are unchanged.
#[test]
fn magic_resistance() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut own = DamageSource::of("minecraft:mob_attack");
    own.causing = Some(EntityRef::Stored(7));
    assert_eq!(after_magic(7, &own, 4.0), 0.0);
    assert_eq!(after_magic(8, &own, 4.0), 4.0);
    assert_eq!(
        after_magic(7, &DamageSource::of("minecraft:magic"), 10.0),
        1.5
    );
    assert_eq!(
        after_magic(7, &DamageSource::of("minecraft:generic"), 10.0),
        10.0
    );
}

/// A seed whose entity random's first three floats fail, fail and pass `< 0.05` (the third is
/// the healing roll).
fn healing_seed() -> i64 {
    (0..1_000_000_i64)
        .find(|seed| {
            let mut e = JavaRandom::new(*seed);
            let (a, b, c) = (e.next_float(), e.next_float(), e.next_float());
            a >= 0.15 && b >= 0.15 && c < 0.05
        })
        .unwrap()
}

/// A hurt witch picks healing (the hook, the potion in hand for 32 ticks, the slowdown, the
/// drink sound); the drink then counts down and ends (the consume hook, the hand emptied, the
/// slowdown gone). The healing goal's cooldown counts down every step, and `Raider` adds 2 to
/// the no-action time.
#[test]
fn drinking_a_healing_potion() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    mob(&mut h).living.health = 10.0;
    h.world.context().entity_random = JavaRandom::new(healing_seed());
    let before = mob(&mut h).mob.body.no_action_time;
    h.mob(ai_step_pre);
    let state = witch(&mut h);
    assert!(state.drinking);
    assert_eq!(state.using_time, 32);
    assert_eq!(state.heal_cooldown, -1);
    assert!(state.can_attack);
    assert_eq!(mob(&mut h).mob.body.no_action_time, before + 2);
    let hand = mob(&mut h)
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .clone();
    assert_eq!(hand.item().name(), "minecraft:potion");
    assert_eq!(super::base_potion(&hand), Some("minecraft:healing"));
    assert!(
        mob(&mut h)
            .living
            .attributes
            .has_modifier("minecraft:movement_speed", DRINKING_MODIFIER)
    );
    assert_eq!(hooks.calls_of(HookId::WitchReadyPotion).len(), 1);
    let drink = crate::entity::mob::sounds::sound_id("minecraft:entity.witch.drink").unwrap();
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(e, EntityEvent::Sound { sound, .. } if *sound == drink))
    );
    for _ in 0..33 {
        h.mob(ai_step_pre);
    }
    assert!(!witch(&mut h).drinking);
    assert_eq!(hooks.calls_of(HookId::WitchConsumePotion).len(), 1);
    assert!(
        !mob(&mut h)
            .living
            .attributes
            .has_modifier("minecraft:movement_speed", DRINKING_MODIFIER)
    );
    let effects = &mob(&mut h).living.effects;
    let healed = effects.has(crate::living::effects::effect_id(
        "minecraft:instant_health",
    )) || mob(&mut h).living.health > 10.0;
    assert!(healed, "the potion's effect was added");
}

/// A cancelled ready hook drinks an empty hand for 0 ticks.
#[test]
fn cancelled_ready_potion_drinks_nothing() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    hooks.answer(HookId::WitchReadyPotion, Answer::Cancel);
    mob(&mut h).living.health = 10.0;
    h.world.context().entity_random = JavaRandom::new(healing_seed());
    h.mob(ai_step_pre);
    assert!(witch(&mut h).drinking);
    assert_eq!(witch(&mut h).using_time, 0);
    assert!(
        mob(&mut h)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty()
    );
    h.mob(ai_step_pre);
    assert!(!witch(&mut h).drinking);
    assert!(hooks.calls_of(HookId::WitchConsumePotion).is_empty());
}

/// The potion thrown at a stored target and the hooks' order: slowness from 8 blocks, poison
/// nearer at 8 health or more, healing or regeneration for a raider (which the witch forgets);
/// a cancelled throw adds nothing.
#[test]
fn potion_choice_and_throw() {
    let thrown = |h: &mut Harness, target: i32| -> Option<&'static str> {
        let id = h.run(|cx| {
            cx.mob.set_target(
                Some(EntityRef::Stored(target)),
                crate::hooks::TargetReason::Unknown,
            );
            super::perform_ranged_attack(cx, EntityRef::Stored(target), 1.0)
        })?;
        match &h.world.context_ref().entities.get(id)?.kind {
            EntityKind::Projectile(p) => match &p.kind {
                ProjectileKind::SplashPotion(potion) => super::base_potion(&potion.stack),
                _ => None,
            },
            _ => None,
        }
    };
    let mut h = harness();
    let hooks = hooked(&mut h);
    let far = h.world.add_mob("minecraft:cow", Vec3::new(10.5, 64.0, 0.5));
    assert_eq!(thrown(&mut h, far), Some("minecraft:slowness"));
    let near = h.world.add_mob("minecraft:cow", Vec3::new(5.5, 64.0, 0.5));
    assert_eq!(thrown(&mut h, near), Some("minecraft:poison"));
    let calls = hooks.calls();
    let throw = calls
        .iter()
        .position(|c| matches!(c, Call::WitchThrowPotion(..)))
        .unwrap();
    let launch = calls
        .iter()
        .position(|c| matches!(c, Call::ProjectileLaunch(..)))
        .unwrap();
    assert!(throw < launch);

    let raider = h
        .world
        .add_mob("minecraft:witch", Vec3::new(5.5, 64.0, 0.5));
    assert_eq!(thrown(&mut h, raider), Some("minecraft:regeneration"));
    assert_eq!(mob(&mut h).mob.target, None, "the witch forgot the raider");
    mob_of(&mut h, raider).living.health = 4.0;
    assert_eq!(thrown(&mut h, raider), Some("minecraft:healing"));

    hooks.answer(HookId::WitchThrowPotion, Answer::Cancel);
    assert_eq!(thrown(&mut h, far), None);
}

/// No throw while drinking.
#[test]
fn no_throw_while_drinking() {
    let mut h = harness();
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(5.5, 64.0, 0.5));
    if let Species::Witch(witch) = &mut mob(&mut h).species {
        witch.drinking = true;
    }
    let thrown = h.run(|cx| super::perform_ranged_attack(cx, EntityRef::Stored(cow), 1.0));
    assert_eq!(thrown, None);
}

/// The ranged attack goal: the first attack time is the interval (60 for the witch), then
/// the throw when it runs out with the target in sight.
#[test]
fn ranged_attack_goal_timing() {
    use crate::entity::ai::goal::ranged::RangedAttackGoal;
    let mut h = harness();
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(5.5, 64.0, 0.5));
    let mut goal = RangedAttackGoal::new(1.0, 60, 10.0);
    h.run(|cx| {
        cx.mob.set_target(
            Some(EntityRef::Stored(cow)),
            crate::hooks::TargetReason::Unknown,
        );
        assert!(goal.can_use(cx));
        goal.start(cx);
        goal.tick(cx);
    });
    assert_eq!(goal.attack_time, 60);
    let before = h.world.context_ref().entities.len();
    for _ in 0..60 {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(
        h.world.context_ref().entities.len(),
        before + 1,
        "one potion thrown"
    );
}

/// Throws at the real (port) player `player` and returns the thrown potion.
fn throw_at_player(h: &mut Harness, player: i32) -> Option<&'static str> {
    let mut players = std::mem::take(h.world.memory_players_mut());
    let id = {
        let mut mob = crate::entity::mob::MobCtx {
            world: &mut h.world,
            players: &mut players,
            id: h.id,
        };
        let mut cx = crate::entity::ai::AiCx {
            mob: &mut mob,
            nav: &mut h.nav,
            moves: &mut h.moves,
            look: &mut h.look,
            jump: &mut h.jump,
            sensing: &mut h.sensing,
        };
        super::perform_ranged_attack(&mut cx, EntityRef::Player(player), 1.0)
    };
    *h.world.memory_players_mut() = players;
    match &h.world.context_ref().entities.get(id?)?.kind {
        EntityKind::Projectile(p) => match &p.kind {
            ProjectileKind::SplashPotion(potion) => super::base_potion(&potion.stack),
            _ => None,
        },
        _ => None,
    }
}

/// A player target (read through the player port: health and effects): slowness from 8
/// blocks unless slowed, then poison at 8 health or more unless poisoned, else harming.
#[test]
fn potion_choice_against_a_player() {
    use crate::living::effects::{MobEffectInstance, effect_id};
    let mut h = harness();
    let far = 901;
    h.world.add_player(crate::world::PlayerFacts::standing(
        far,
        Vec3::new(10.5, 64.0, 0.5),
    ));
    assert_eq!(throw_at_player(&mut h, far), Some("minecraft:slowness"));
    let slowness = MobEffectInstance::new(effect_id("minecraft:slowness"), 200, 0);
    h.world.living_mut(far).unwrap().effects.add(slowness);
    assert_eq!(throw_at_player(&mut h, far), Some("minecraft:poison"));
    let poison = MobEffectInstance::new(effect_id("minecraft:poison"), 200, 0);
    h.world.living_mut(far).unwrap().effects.add(poison);
    assert_eq!(throw_at_player(&mut h, far), Some("minecraft:harming"));
    let near = 902;
    h.world.add_player(crate::world::PlayerFacts::standing(
        near,
        Vec3::new(5.5, 64.0, 0.5),
    ));
    h.world.living_mut(near).unwrap().health = 6.0;
    assert_eq!(throw_at_player(&mut h, near), Some("minecraft:harming"));
}

/// WPS: `NearestHealableRaiderTargetGoal.canUse` draws one boolean first, then needs an active
/// raid and finds the nearest raider (never a witch); without a raid it still draws once and
/// fails; a positive cooldown draws nothing; `start` resets the cooldown to 100.
#[test]
fn healing_goal_finds_raiders_of_an_active_raid() {
    use crate::entity::ai::goal::raider::NearestHealableRaiderTargetGoal;
    use crate::village::raid::RaidData;
    use crate::village::raid_raider::join_raid;
    use crate::village::raid_store::RaidsStore;

    let mut h = harness();
    // The witch nearer than the pillager: the selector still never takes a witch.
    let _other_witch = h
        .world
        .add_mob("minecraft:witch", Vec3::new(2.5, 64.0, 0.5));
    let pillager = h
        .world
        .add_mob("minecraft:pillager", Vec3::new(3.5, 64.0, 0.5));
    let seed = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_boolean())
        .expect("a seed whose first boolean is true");
    let mut goal = NearestHealableRaiderTargetGoal::default();

    // No raid: one draw, then false.
    h.world.context().entity_random = JavaRandom::new(seed);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let mut expected = JavaRandom::new(seed);
    let _ = expected.next_boolean();
    let mut left = h.world.context_ref().entity_random.clone();
    assert_eq!(left.next_int(1000), expected.next_int(1000), "one draw");

    // A cooldown above 0: no draw at all.
    if let Species::Witch(witch) = &mut mob(&mut h).species {
        witch.heal_cooldown = 1;
    }
    h.world.context().entity_random = JavaRandom::new(seed);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let mut left = h.world.context_ref().entity_random.clone();
    let mut fresh = JavaRandom::new(seed);
    assert_eq!(left.next_int(1000), fresh.next_int(1000), "no draw");

    // An active raid: the nearest raider (no witch) is found, then joined.
    if let Species::Witch(witch) = &mut mob(&mut h).species {
        witch.heal_cooldown = 0;
    }
    let mut store = RaidsStore::new();
    store.put(RaidData::create(2, BlockPos::new(0, 64, 0), 2));
    h.world.set_raids(store);
    let uuid = h.world.context_ref().entities.get(h.id).unwrap().base.uuid;
    assert!(join_raid(&mut h.world, 2, 1, uuid, false));
    h.world.context().entity_random = JavaRandom::new(seed);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(witch(&mut h).heal_cooldown, 100, "reducedTickDelay(200)");
    assert_eq!(mob(&mut h).mob.target, Some(EntityRef::Stored(pillager)));

    // The raid turned inactive: the same draw alone no longer passes.
    h.world.raids_mut().unwrap().get_mut(2).unwrap().active = false;
    if let Species::Witch(witch) = &mut mob(&mut h).species {
        witch.heal_cooldown = 0;
    }
    h.world.context().entity_random = JavaRandom::new(seed);
    assert!(!h.run(|cx| goal.can_use(cx)));
}
