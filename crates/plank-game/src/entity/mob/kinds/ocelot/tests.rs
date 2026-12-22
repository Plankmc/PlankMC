//! CT's ocelot tests: the record codec, the trusting synched value and trusting by feeding.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_nbt::Compound;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::MobCtx;
use crate::entity::players::NoPlayers;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:ocelot", Vec3::new(0.5, 64.0, 0.5))
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = plank_items::ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn trusting(h: &mut Harness) -> bool {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => match &mob.species {
            Species::Ocelot(data) => data.trusting,
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

#[test]
fn m11d_ct_ocelot_trusting_round_trips_and_syncs() {
    let mut data = OcelotData::default();
    data.load(&Compound::new().with("Trusting", true));
    assert!(data.trusting);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out, Compound::new().with("Trusting", true));

    let h = harness();
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &OcelotData::default(), &mut synched);
    assert_eq!(synched.get(index(type_id, "DATA_TRUSTING").unwrap()), None);
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(index(type_id, "DATA_TRUSTING").unwrap()),
        Some(&DataValue::Boolean(true))
    );
}

#[test]
fn m11d_ct_ocelot_trust_is_one_in_three() {
    let seed = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(3) == 0)
        .unwrap();
    let mut h = harness();
    give(&mut h, "minecraft:cod");
    h.world.context().entity_random = JavaRandom::new(seed);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(crate::interaction::use_on::SwingSource::Server)
    );
    assert!(trusting(&mut h));

    let seed = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(3) != 0)
        .unwrap();
    let mut h = harness();
    give(&mut h, "minecraft:cod");
    h.world.context().entity_random = JavaRandom::new(seed);
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert!(!trusting(&mut h));
}

#[test]
fn m11d_ct_ocelot_trust_needs_food_and_three_blocks() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:ocelot", Vec3::new(0.5, 64.0, 0.5));
    let mut far = PlayerFacts::standing(PLAYER, Vec3::new(30.5, 64.0, 0.5));
    far.hands[0] = plank_items::ItemId::from_name("minecraft:cod").unwrap();
    world.set_players(vec![far]);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    // Too far: no draw.
    let before = cx.e().clone();
    assert_eq!(
        interact(&mut cx, PLAYER, Hand::Main),
        InteractionResult::Pass
    );
    let mut untouched = before;
    assert_eq!(cx.e().next_int(1000), untouched.next_int(1000));
    // Close enough: exactly the trust roll.
    let mut close = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    close.hands[0] = plank_items::ItemId::from_name("minecraft:cod").unwrap();
    world.set_players(vec![close]);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        interact(&mut cx, PLAYER, Hand::Main),
        InteractionResult::Success(crate::interaction::use_on::SwingSource::Server)
    );
    untouched.next_int(3);
    assert_eq!(cx.e().next_int(1000), untouched.next_int(1000));
}

#[test]
fn m11d_ct_ocelot_at_exactly_three_blocks_just_misses_the_roll() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:ocelot", Vec3::new(0.5, 64.0, 0.5));
    let mut edge = PlayerFacts::standing(PLAYER, Vec3::new(3.5, 64.0, 0.5));
    edge.hands[0] = plank_items::ItemId::from_name("minecraft:cod").unwrap();
    world.set_players(vec![edge]);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    // Squared distance 9 is not inside the boundary: no draw, no trust.
    let mut reference = cx.e().clone();
    assert_eq!(
        interact(&mut cx, PLAYER, Hand::Main),
        InteractionResult::Pass
    );
    assert_eq!(cx.e().next_int(1000), reference.next_int(1000));
}

#[test]
fn m11d_ct_ocelot_trust_events_follow_the_roll() {
    for (want_success, event) in [(true, 41_u8), (false, 40_u8)] {
        let seed = (0..1000)
            .find(|seed| (JavaRandom::new(*seed).next_int(3) == 0) == want_success)
            .unwrap();
        let mut h = harness();
        give(&mut h, "minecraft:cod");
        h.world.context().entity_random = JavaRandom::new(seed);
        h.mob(|cx| interact(cx, PLAYER, Hand::Main));
        assert_eq!(trusting(&mut h), want_success);
        let events = h.world.context_ref().events.entities.events();
        assert!(
            events.iter().any(|e| matches!(e,
                crate::entity::events::EntityEvent::EntityEvent { id, event: code }
                if *id == h.id && *code == i8::try_from(event).unwrap())),
            "event {event} for the roll"
        );
    }
}

/// The prey each target goal of the mob finds over many interval draws.
fn hunted(h: &mut Harness) -> Vec<Option<crate::entity::EntityRef>> {
    use crate::entity::ai::goal::GoalKind;

    let entity = h.world.context().entities.get_mut(h.id).unwrap();
    let crate::entity::EntityKind::Mob(record) = &mut entity.kind else {
        panic!("a mob");
    };
    let ai = record.ai.take().unwrap();
    ai.targets
        .goals
        .iter()
        .map(|entry| {
            let mut goal = entry.goal.clone();
            if !(0..200).any(|_| h.run(|cx| goal.can_use(cx))) {
                return None;
            }
            match goal {
                GoalKind::NonTameRandomTarget(goal) => goal.inner.target,
                GoalKind::NearestAttackableTarget(goal) => goal.target,
                _ => None,
            }
        })
        .collect()
}

/// A level with the hunter and one `prey` three blocks away, a baby when `baby`, in water
/// when `wet`; returns the harness and the prey.
fn with_prey(prey: &str, baby: bool, wet: bool) -> (Harness, crate::entity::EntityRef) {
    let mut h = harness();
    let id = h.world.add_mob(prey, Vec3::new(3.5, 64.0, 0.5));
    if baby {
        crate::entity::mob::breeding::set_age(&mut h.world, id, -24_000);
    }
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = wet;
    (h, crate::entity::EntityRef::Stored(id))
}

/// `Ocelot.registerGoals`: chickens, and baby turtles on land.
#[test]
fn an_ocelot_hunts_chickens_and_baby_turtles_on_land() {
    let (mut h, chicken) = with_prey("minecraft:chicken", false, false);
    assert_eq!(hunted(&mut h), [Some(chicken), None]);
    let (mut h, turtle) = with_prey("minecraft:turtle", true, false);
    assert_eq!(hunted(&mut h), [None, Some(turtle)]);
    for (baby, wet) in [(false, false), (true, true)] {
        let (mut h, _) = with_prey("minecraft:turtle", baby, wet);
        assert_eq!(hunted(&mut h), [None, None], "{baby} {wet}");
    }
}
