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
