//! Multiplayer e2e tests (M4 W1-A): two test clients on an in-process Plank server see each
//! other join, walk and quit. No Docker needed.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use plank_protocol::State;
use plank_protocol::ids_26_3::play::{clientbound as cb, serverbound as sb};
use plank_protocol::packets::play::{
    AddEntity, EntityPositionSync, MoveEntityPos, PlayerPosition, RemoveEntities, VecDelta,
};
use plank_protocol::types::VarInt;
use plank_testkit::client::{JoinTrace, Session, decode};
use plank_testkit::harness::start_plank;
use plank_types::offline_uuid;

const TIMEOUT: Duration = Duration::from_secs(30);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The `add_entity` packets of `trace` for the player called `name`.
fn spawned(trace: &JoinTrace, name: &str) -> Option<AddEntity> {
    let uuid = offline_uuid(name);
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::ADD_ENTITY)
        .map(|p| decode::<AddEntity>(p).unwrap())
        .find(|spawn| spawn.uuid == uuid)
}

/// The first `move_entity_pos` of `entity_id` that moves it (the tracker also resends the
/// position every 60 ticks as a zero delta).
fn moved(trace: &JoinTrace, entity_id: i32) -> Option<MoveEntityPos> {
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::MOVE_ENTITY_POS)
        .map(|p| decode::<MoveEntityPos>(p).unwrap())
        .find(|m| m.entity_id.0 == entity_id && moves(&m.delta))
}

fn moves(delta: &VecDelta) -> bool {
    match delta {
        VecDelta::Linear { xa, ya, za } => (*xa, *ya, *za) != (0, 0, 0),
        VecDelta::Stepped { steps, .. } => steps.iter().any(|s| (s.xa, s.ya, s.za) != (0, 0, 0)),
    }
}

/// Whether `trace` has an `entity_position_sync` putting `entity_id` on the ground.
fn landed(trace: &JoinTrace, entity_id: i32) -> bool {
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::ENTITY_POSITION_SYNC)
        .map(|p| decode::<EntityPositionSync>(p).unwrap())
        .any(|s| s.entity_id.0 == entity_id && s.on_ground)
}

fn removed(trace: &JoinTrace, entity_id: i32) -> bool {
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::REMOVE_ENTITIES)
        .map(|p| decode::<RemoveEntities>(p).unwrap())
        .any(|r| r.entity_ids.contains(&VarInt(entity_id)))
}

#[test]
fn players_see_each_other_join_walk_and_quit() {
    let server = start_plank(None).unwrap();
    let addr = server.local_addr();
    runtime().block_on(async {
        let mut alpha = Session::join(addr, "Alpha").await.unwrap();
        alpha.wait_chunks(9, TIMEOUT).await.unwrap();

        // Bravo joins next to Alpha: Alpha gets Bravo's `add_entity` once Bravo is tracked.
        let mut bravo = Session::join(addr, "Bravo").await.unwrap();
        let paired = alpha
            .pump_until(TIMEOUT, &mut |t| spawned(t, "Bravo").is_some())
            .await
            .unwrap();
        assert!(paired, "Alpha never saw Bravo");
        let spawn = spawned(alpha.trace(), "Bravo").unwrap();
        let entity_id = spawn.entity_id.0;

        // Bravo reports standing on the ground (the change is relayed as a position sync), then
        // walks 0.3 blocks in one client tick: a stepped delta of 1229/4096 blocks.
        let teleported = bravo
            .pump_until(TIMEOUT, &mut |t| {
                t.first(State::Play, cb::PLAYER_POSITION).is_some()
            })
            .await
            .unwrap();
        assert!(teleported);
        let at: PlayerPosition = decode(
            bravo
                .trace()
                .first(State::Play, cb::PLAYER_POSITION)
                .unwrap(),
        )
        .unwrap();
        bravo.move_to(at.x, at.y, at.z).await.unwrap();
        bravo.send_raw(sb::CLIENT_TICK_END, &[]).await.unwrap();
        let synced = alpha
            .pump_until(TIMEOUT, &mut |t| landed(t, entity_id))
            .await
            .unwrap();
        assert!(synced, "Alpha never saw Bravo land");
        bravo.move_to(at.x + 0.3, at.y, at.z).await.unwrap();
        bravo.send_raw(sb::CLIENT_TICK_END, &[]).await.unwrap();
        let relayed = alpha
            .pump_until(TIMEOUT, &mut |t| moved(t, entity_id).is_some())
            .await
            .unwrap();
        assert!(relayed, "Alpha never saw Bravo move");
        let step = moved(alpha.trace(), entity_id).unwrap();
        let VecDelta::Stepped { steps, .. } = step.delta else {
            panic!("a linear delta: {step:?}");
        };
        assert_eq!(steps.len(), 1);
        assert_eq!((steps[0].xa, steps[0].ya, steps[0].za), (1229, 0, 0));

        // Bravo quits: Alpha gets `remove_entities`.
        bravo.disconnect().await.unwrap();
        let gone = alpha
            .pump_until(TIMEOUT, &mut |t| removed(t, entity_id))
            .await
            .unwrap();
        assert!(gone, "Alpha never saw Bravo leave");
        alpha.disconnect().await.unwrap();
    });
    server.shutdown();
}
