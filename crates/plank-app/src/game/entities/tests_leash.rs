//! The pairing of a leashed entity (tracking review 1): `sendPairingData` ends every pairing
//! with the entity link of a leashed entity, so a viewer that starts tracking it after the
//! leash was attached (a late joiner, a relog, a return) still sees the lead. The link goes
//! out with the pairing bundle, after the entity's own packets, like vanilla's.

use std::time::Instant;

use plank_game::entity::EntityKind;
use plank_game::entity::leash::{Holder, LeashData};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::SetEntityLink;
use plank_types::Vec3;

use super::super::ServerState;
use super::super::tests::Recorder;
use super::tests::{decode, packets, ready};

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn entity_links(recorder: &Recorder) -> Vec<SetEntityLink> {
    packets(recorder)
        .iter()
        .filter(|(kind, _)| *kind == cb::SET_ENTITY_LINK)
        .map(|(_, body)| decode(body))
        .collect()
}

/// Forgets the tracker of `id` and pairs it again on the next tick, giving the (only) viewer
/// a fresh pairing bundle as a late joiner would get.
fn re_pair(state: &mut ServerState, id: i32, recorder: &Recorder) {
    state.tracking.remove_entity(id, &mut state.players);
    state.entities.store_tracked.swap_remove(&id);
    clear(recorder);
}

#[test]
fn a_late_viewer_sees_the_leash_of_a_mob() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let cow = state
        .summon_entity("minecraft:cow", Vec3::new(at.x + 3.0, at.y, at.z), None)
        .unwrap();
    let (uuid, player_id) = (state.players[&1].uuid(), state.players[&1].entity_id());
    {
        let entity = state
            .block_changes
            .context
            .entities
            .get_mut(cow)
            .expect("the cow");
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.mob.leash = Some(LeashData::new(Holder::Entity(uuid.as_u128())));
    }
    state.tick(Instant::now());
    re_pair(&mut state, cow, &recorder);
    state.tick(Instant::now());
    let links = entity_links(&recorder);
    assert_eq!(
        links,
        vec![SetEntityLink {
            source: cow,
            dest: player_id
        }],
        "the re-pairing bundle carries the leash link to the holder"
    );
}

#[test]
fn a_late_viewer_sees_the_leash_of_a_boat() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let boat = state
        .summon_entity(
            "minecraft:oak_boat",
            Vec3::new(at.x + 3.0, at.y, at.z),
            None,
        )
        .unwrap();
    let (uuid, player_id) = (state.players[&1].uuid(), state.players[&1].entity_id());
    {
        let entity = state
            .block_changes
            .context
            .entities
            .get_mut(boat)
            .expect("the boat");
        let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
            panic!("a vehicle");
        };
        vehicle.leash = Some(LeashData::new(Holder::Entity(uuid.as_u128())));
    }
    state.tick(Instant::now());
    re_pair(&mut state, boat, &recorder);
    state.tick(Instant::now());
    let links = entity_links(&recorder);
    assert_eq!(
        links,
        vec![SetEntityLink {
            source: boat,
            dest: player_id
        }],
        "the re-pairing bundle carries the boat's leash link to the holder"
    );
}
