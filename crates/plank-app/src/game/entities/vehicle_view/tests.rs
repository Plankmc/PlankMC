//! The vehicle view on the wire (M11d SK-V): the record's synched hurt values reach the
//! tracker after a hit, and the M10 boat capture stays a bare `add_entity`.

use std::time::Instant;

use plank_game::living::damage::DamageSource;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{EntityDataValue, SetEntityData};
use plank_types::Vec3;

use super::super::super::tests::Recorder;
use super::super::tests::{decode, packets, ready};

/// The `set_entity_data` items about entity `id`, in index order.
fn data_about(recorder: &Recorder, id: i32) -> Vec<(u8, EntityDataValue)> {
    packets(recorder)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
        .map(|(_, body)| decode::<SetEntityData>(&body))
        .filter(|packet| packet.entity_id.0 == id)
        .flat_map(|packet| packet.items)
        .map(|item| (item.index, item.value))
        .collect()
}

/// A hit on a live boat changes the synched hurt values; the next tracker pass sends them
/// (the record is the source, the base carries the dirty mark).
#[test]
fn m11d_seam_vehicle_hurt_syncs_the_metadata() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = state
        .summon_entity("minecraft:oak_boat", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    recorder.0.lock().unwrap().clear();
    {
        let mut world = state.level_blocks();
        plank_game::entity::vehicle::tick::hurt(
            &mut world,
            id,
            &DamageSource::of("minecraft:player_attack"),
            1.0,
            false,
        );
    }
    state.tick(Instant::now());
    // The tracker pass runs before the entity phase in a tick: it sends the values the hit
    // set (the base carries the dirty mark, the record is the source).
    assert_eq!(
        data_about(&recorder, id),
        [
            (8, EntityDataValue::Int(10)),
            (9, EntityDataValue::Int(-1)),
            (10, EntityDataValue::Float(10.0)),
        ]
    );
    // The vehicle's tick then decays them, but without a new hit nothing is dirty again.
    recorder.0.lock().unwrap().clear();
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert!(data_about(&recorder, id).is_empty());
}
