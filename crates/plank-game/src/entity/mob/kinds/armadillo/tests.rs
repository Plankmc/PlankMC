//! CC's armadillo tests: the constructor draws, the brain spec, rolling up and out with their
//! timings, the scare predicate, the scared damage and sounds, brushing, feeding and scutes.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::ItemId;
use plank_types::{BlockPos, Vec3};

use super::super::super::species::{ArmadilloState, Species};
use super::{
    can_stay_rolled_up, interact, is_scary, max_head_yaw, rolling_out_trigger, scared_damage,
    sounds,
};
use crate::entity::ai::Navigator;
use crate::entity::ai::brain::activity::Activity;
use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::entity::mob::living::hurt_stored;
use crate::entity::mob::spawn::SoundKind;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn type_id() -> i32 {
    crate::entity::types::type_id("minecraft:armadillo").unwrap()
}

fn harness() -> Harness {
    Harness::new("minecraft:armadillo", Vec3::new(0.5, 64.0, 0.5))
}

#[test]
fn a_lead_lava_or_a_vehicle_end_the_roll_up() {
    let mut h = harness();
    let id = h.id;
    assert!(h.mob(|cx| can_stay_rolled_up(cx, false)));
    let holder = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(2.5, 64.0, 0.5));
    assert!(crate::entity::mob::leash::set_leashed_to(
        &mut h.world,
        id,
        crate::entity::EntityRef::Stored(holder),
    ));
    assert!(!h.mob(|cx| can_stay_rolled_up(cx, false)), "leashed");
    mob_in(&mut h.world, id).mob.leash = None;
    h.world.context().entities.get_mut(id).unwrap().base.vehicle = Some(holder);
    assert!(!h.mob(|cx| can_stay_rolled_up(cx, false)), "riding");
    h.world.context().entities.get_mut(id).unwrap().base.vehicle = None;
    let lava = plank_data::blocks::default_state("minecraft:lava").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 64, 0), lava);
    assert!(!h.mob(|cx| can_stay_rolled_up(cx, false)), "in lava");
}

fn mob_in(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn state_of(world: &mut MemoryWorld, id: i32) -> ArmadilloState {
    super::state(mob_in(world, id))
}

fn set_state(world: &mut MemoryWorld, id: i32, state: ArmadilloState) {
    if let Species::Armadillo(data) = &mut mob_in(world, id).species {
        data.state = state;
    }
}

fn give(world: &mut MemoryWorld, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    world.set_players(vec![facts]);
}

fn sound_events(world: &MemoryWorld, name: &str) -> usize {
    let id = crate::entity::mob::sounds::sound_id(name).unwrap();
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|e| matches!(e, EntityEvent::Sound { sound, .. } if *sound == id))
        .count()
}

/// Design D5: the constructor draws the UUID, the yaw, the five sensor delays in list order,
/// then the scute time, all from the entity random.
#[test]
fn constructor_draws_in_order() {
    let mut world = MemoryWorld::new();
    world.context().entity_random = JavaRandom::new(31);
    let id = world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, 0.5));
    let mut e = JavaRandom::new(31);
    let (_, _) = (e.next_long(), e.next_long());
    let _yaw = e.next_float();
    let delays: Vec<i64> = [20, 20, 20, 20, 5]
        .iter()
        .map(|&rate| i64::from(e.next_int(rate)))
        .collect();
    let scute = e.next_int(6000) + 6000;
    let mob = mob_in(&mut world, id);
    let brain = mob.ai.as_deref().unwrap().brain.as_deref().unwrap();
    let got: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(got, delays);
    match &mob.species {
        Species::Armadillo(data) => assert_eq!(data.scute_time, scute),
        _ => unreachable!(),
    }
    assert!(mob.ai.as_deref().unwrap().navigation.can_float());
}

/// A8.4: the brain starts in CORE and IDLE with the danger memory registered (by the
/// rolling-out one-shot) and every behavior filed by priority.
#[test]
fn brain_spec_wiring() {
    let spec = super::brain_spec(type_id());
    assert_eq!(spec.sensors.len(), 5);
    let core = &spec.activities[0];
    assert_eq!(core.activity, Activity::Core);
    assert_eq!(core.behaviors.len(), 7);
    assert_eq!(
        core.behaviors.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
        (0..7).collect::<Vec<_>>()
    );
    assert_eq!(spec.activities[1].behaviors.len(), 5);
    assert_eq!(spec.activities[2].activity, Activity::Panic);
    assert_eq!(spec.activities[2].requirements.len(), 2);
    let brain = crate::entity::ai::brain::Brain::new(&spec, &mut JavaRandom::new(0));
    assert!(
        brain
            .memories
            .is_registered(MemoryId::DangerDetectedRecently)
    );
    assert!(brain.memories.is_registered(MemoryId::IsPanicking));
    let active: Vec<Activity> = brain.active().collect();
    assert_eq!(active, [Activity::Core, Activity::Idle]);
}

/// M3.6: hurt by a player, the armadillo rolls up at once (roll sound with the voice pitch),
/// turns scared after the 10-tick roll (tick 12: the brain sees `inStateTicks` 11), unrolls
/// when the danger has under 30 ticks left (tick 51) and rolls out once it is forgotten (tick
/// 81, the core one-shot).
#[test]
fn roll_up_and_unroll_timings() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -12..=12 {
        for z in -12..=12 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.set_players(vec![PlayerFacts::standing(
        PLAYER,
        Vec3::new(10.5, 64.0, 0.5),
    )]);
    world.seed_randoms(5, 6, 7);
    let id = world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, 0.5));
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(PLAYER)),
        causing: Some(EntityRef::Player(PLAYER)),
        position: None,
    };
    let outcome = hurt_stored(&mut world, id, &source, 1.0);
    assert!(outcome.hurt);
    assert_eq!(state_of(&mut world, id), ArmadilloState::Rolling);
    assert_eq!(sound_events(&world, "minecraft:entity.armadillo.roll"), 1);
    let mut changes = Vec::new();
    let mut last = ArmadilloState::Rolling;
    for tick in 1..=100 {
        world.step(1);
        let now = state_of(&mut world, id);
        if now != last {
            changes.push((tick, now));
            last = now;
        }
    }
    assert_eq!(
        changes,
        [
            (12, ArmadilloState::Scared),
            (51, ArmadilloState::Unrolling),
            (81, ArmadilloState::Idle),
        ]
    );
    assert_eq!(sound_events(&world, "minecraft:entity.armadillo.land"), 1);
    assert_eq!(
        sound_events(&world, "minecraft:entity.armadillo.unroll_start"),
        1
    );
    assert_eq!(
        sound_events(&world, "minecraft:entity.armadillo.unroll_finish"),
        1
    );
}

/// M3.6: an environmental panic cause rolls a scared armadillo out; a scared armadillo takes
/// `(amount − 1) / 2`.
#[test]
fn environmental_damage_rolls_out_and_scared_damage_halves() {
    let mut h = harness();
    let id = h.id;
    set_state(&mut h.world, id, ArmadilloState::Scared);
    assert_eq!(scared_damage(mob_in(&mut h.world, id), 5.0), 2.0);
    let health = mob_in(&mut h.world, id).living.health;
    let source = DamageSource {
        kind: "minecraft:cactus".to_owned(),
        direct: None,
        causing: None,
        position: None,
    };
    assert!(hurt_stored(&mut h.world, id, &source, 3.0).hurt);
    assert_eq!(mob_in(&mut h.world, id).living.health, health - 1.0);
    assert_eq!(state_of(&mut h.world, id), ArmadilloState::Idle);
    assert_eq!(
        sound_events(&h.world, "minecraft:entity.armadillo.unroll_finish"),
        1
    );
}

/// The rolling-out one-shot needs the danger forgotten and a scared armadillo.
#[test]
fn rolling_out_one_shot() {
    let mut h = harness();
    let id = h.id;
    let mut memories = crate::entity::ai::brain::memory::Memories::default();
    memories.register(MemoryId::DangerDetectedRecently);
    assert!(
        !h.run(|cx| rolling_out_trigger(cx, &mut memories, 0)),
        "idle"
    );
    set_state(&mut h.world, id, ArmadilloState::Scared);
    memories.set_with_expiry(MemoryId::DangerDetectedRecently, MemoryValue::Bool(true), 5);
    assert!(!h.run(|cx| rolling_out_trigger(cx, &mut memories, 0)));
    memories.erase(MemoryId::DangerDetectedRecently);
    assert!(h.run(|cx| rolling_out_trigger(cx, &mut memories, 0)));
    assert_eq!(state_of(&mut h.world, id), ArmadilloState::Idle);
}

/// `isScaredBy`: within (7, 2, 7) of the box, an undead or a sprinting non-spectator player.
#[test]
fn scare_predicate() {
    let mut h = harness();
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(6.0, 64.0, 0.5));
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(3.0, 64.0, 0.5));
    let far = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(9.0, 64.0, 0.5));
    let facts = |h: &mut Harness, id: i32| {
        crate::entity::mob::mob_facts(h.world.context_ref().entities.get(id).unwrap()).unwrap()
    };
    let (z, c, f) = (
        facts(&mut h, zombie),
        facts(&mut h, cow),
        facts(&mut h, far),
    );
    assert!(h.mob(|cx| is_scary(cx, &z)));
    assert!(!h.mob(|cx| is_scary(cx, &c)));
    assert!(!h.mob(|cx| is_scary(cx, &f)));
    let mut player = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    let walking = crate::entity::mob::player_facts(&player);
    assert!(!h.mob(|cx| is_scary(cx, &walking)));
    player.sprinting = true;
    let sprinting = crate::entity::mob::player_facts(&player);
    assert!(h.mob(|cx| is_scary(cx, &sprinting)));
    player.spectator = true;
    let spectator = crate::entity::mob::player_facts(&player);
    assert!(!h.mob(|cx| is_scary(cx, &spectator)));
    // The last attacker scares too.
    let id = h.id;
    mob_in(&mut h.world, id).mob.last_hurt_by_mob = Some((EntityRef::Stored(cow), 0));
    assert!(h.mob(|cx| is_scary(cx, &c)));
}

/// While scared: no ambient sound (no fallback), the reduced hurt sound, head yaw 0.
#[test]
fn scared_sounds_and_head() {
    let mut h = harness();
    let id = h.id;
    let ty = type_id();
    let mob = mob_in(&mut h.world, id);
    assert!(crate::entity::mob::living::species_sound(mob, ty, SoundKind::Ambient).is_some());
    assert_eq!(max_head_yaw(mob), 32.0);
    set_state(&mut h.world, id, ArmadilloState::Scared);
    let mob = mob_in(&mut h.world, id);
    assert_eq!(
        crate::entity::mob::living::species_sound(mob, ty, SoundKind::Ambient),
        None
    );
    assert_eq!(
        sounds(mob, ty).hurt,
        crate::entity::mob::sounds::sound_id("minecraft:entity.armadillo.hurt_reduced")
    );
    assert_eq!(max_head_yaw(mob), 0.0);
}

/// Brushing drops a scute from an adult; a pup passes it on; a scared armadillo refuses other
/// items; food makes it fall in love with the eat sound.
#[test]
fn brushing_scared_and_feeding() {
    let mut h = harness();
    let id = h.id;
    give(&mut h.world, "minecraft:brush");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    let scutes = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(&e.kind, EntityKind::Item(i) if i.stack().item().name() == "minecraft:armadillo_scute"))
        .count();
    assert_eq!(scutes, 1);
    assert_eq!(
        sound_events(&h.world, "minecraft:entity.armadillo.brush"),
        1
    );

    mob_in(&mut h.world, id).mob.ageable.as_mut().unwrap().age = -24000;
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
    mob_in(&mut h.world, id).mob.ageable.as_mut().unwrap().age = 0;

    give(&mut h.world, "minecraft:spider_eye");
    set_state(&mut h.world, id, ArmadilloState::Scared);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Fail
    );
    set_state(&mut h.world, id, ArmadilloState::Idle);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(mob_in(&mut h.world, id).mob.ageable.unwrap().in_love > 0);
    assert_eq!(sound_events(&h.world, "minecraft:entity.armadillo.eat"), 1);
}

/// M3.6: an adult sheds a scute when its timer runs out (`gameplay/armadillo_shed`) with the
/// scute sound, and draws the next time; a pup only counts down.
#[test]
fn scute_shedding() {
    let mut h = harness();
    let id = h.id;
    if let Species::Armadillo(data) = &mut mob_in(&mut h.world, id).species {
        data.scute_time = 1;
    }
    h.run(|cx| super::custom_server_ai_step(cx, None));
    assert_eq!(
        sound_events(&h.world, "minecraft:entity.armadillo.scute_drop"),
        1
    );
    match &mob_in(&mut h.world, id).species {
        Species::Armadillo(data) => {
            assert!((6000..12000).contains(&data.scute_time));
            assert_eq!(data.in_state_ticks, 1);
        }
        _ => unreachable!(),
    }
    mob_in(&mut h.world, id).mob.ageable.as_mut().unwrap().age = -24000;
    if let Species::Armadillo(data) = &mut mob_in(&mut h.world, id).species {
        data.scute_time = 1;
    }
    h.run(|cx| super::custom_server_ai_step(cx, None));
    match &mob_in(&mut h.world, id).species {
        Species::Armadillo(data) => assert_eq!(data.scute_time, 0),
        _ => unreachable!(),
    }
}

/// A scared armadillo's body rotation control does nothing and `Armadillo.tick` puts the head
/// back on the body's yaw; an idle one turns its body as usual.
#[test]
fn scared_body_and_head_rotation_freeze() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.seed_randoms(5, 6, 7);
    let id = world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, 0.5));
    world.step(1);
    // A hit rolls it up (`ROLLING`, scared for 11 ticks).
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(PLAYER)),
        causing: Some(EntityRef::Player(PLAYER)),
        position: None,
    };
    world.set_players(vec![PlayerFacts::standing(
        PLAYER,
        Vec3::new(3.5, 64.0, 0.5),
    )]);
    assert!(hurt_stored(&mut world, id, &source, 1.0).hurt);
    assert_eq!(state_of(&mut world, id), ArmadilloState::Rolling);
    {
        let body = &mut mob_in(&mut world, id).mob.body;
        body.body_yaw = 40.0;
        body.head_yaw = 100.0;
    }
    world.step(1);
    let body = mob_in(&mut world, id).mob.body;
    assert_eq!(body.body_yaw, 40.0, "the body control does nothing");
    assert_eq!(body.head_yaw, 40.0, "the head is clamped onto the body");
    let mut idle = mob_in(&mut world, id).clone();
    if let Species::Armadillo(data) = &mut idle.species {
        data.state = ArmadilloState::Idle;
    }
    let before = idle.mob.body.head_yaw;
    super::clamp_head_rotation_to_body(&mut idle);
    assert_eq!(
        idle.mob.body.head_yaw, before,
        "an idle armadillo keeps its head"
    );
}

/// Rolling up and out are entity actions, a shed scute is a placed entity.
#[test]
fn rolling_and_shedding_post_game_events() {
    use crate::world::game_event::GameEvent;

    let mut h = harness();
    let at = Vec3::new(0.5, 64.0, 0.5);
    let id = h.id;
    h.world.listen(BlockPos::new(0, 64, 0), 16);
    h.world.take_game_events();
    let posted = |h: &mut Harness| -> Vec<GameEvent> {
        h.world
            .take_game_events()
            .iter()
            .map(|post| {
                assert_eq!(post.origin, at);
                assert_eq!(post.context.source, Some(EntityRef::Stored(id)));
                post.event
            })
            .collect()
    };
    h.mob(|cx| super::roll_up(cx, None));
    assert_eq!(posted(&mut h), [GameEvent::ENTITY_ACTION]);
    h.mob(|cx| super::roll_up(cx, None));
    assert_eq!(posted(&mut h), [], "already rolled up");
    h.mob(super::roll_out);
    assert_eq!(posted(&mut h), [GameEvent::ENTITY_ACTION]);
    h.mob(super::roll_out);
    assert_eq!(posted(&mut h), [], "not scared");
    if let Species::Armadillo(data) = &mut mob_in(&mut h.world, id).species {
        data.scute_time = 1;
    }
    h.run(|cx| super::custom_server_ai_step(cx, None));
    assert_eq!(posted(&mut h), [GameEvent::ENTITY_PLACE]);
}
