//! M7/M8 W5: block interaction end to end on an in-process Plank (no Docker).
//!
//! The same paths as `differential_blocks.rs` (game loop, block world, broadcast, light,
//! storage), pinned to what Paper showed there and in the spikes, so a regression is caught
//! without a Paper container:
//!
//! * [`edits_and_light_survive_a_rejoin_and_a_restart`]: a creative player places glowstone,
//!   places and breaks stone and writes a sign; a rejoining player (same server, then after a
//!   clean restart) receives the edited chunk with the sign's text and the glowstone's light.
//! * [`survival_stone_by_hand_follows_the_wall_clock`]: digging stone by hand in survival
//!   (spike S3): STOP after 5.6 s breaks it at once; STOP after 4.0 s (progress 0.53) is only
//!   acknowledged and the block breaks as Paper's delayed destroy, 150 ticks of wall time
//!   (7.5 s) after START; the observer sees the crack stages and the break effect.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use plank_config::PlankConfig;
use plank_net::RconSettings;
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockChangedAck, BlockDestruction, BlockEntityData, BlockUpdate, LevelEvent, OpenSignEditor,
};
use plank_protocol::types::direction;
use plank_testkit::blocks_cases::{block_at, canon, light_at, state_name};
use plank_testkit::client::Session;
use plank_testkit::compare::{OVERWORLD_SECTIONS, chunk_views};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::stacks;
use plank_types::BlockPos;

const PASSWORD: &str = "e2e-secret";
const QUIET: Duration = Duration::from_millis(600);
const MAX: Duration = Duration::from_secs(5);
/// Player feet height on the flat world (grass top at -61).
const FLOOR: i32 = -60;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Plank on `world` with RCON on 127.0.0.1 (view distance 2).
fn start(world: TempWorld) -> (PlankUnderTest, Rcon) {
    let mut settings = reference_settings();
    settings.view_distance = 2;
    settings.simulation_distance = 2;
    let config = reference_world(world.path());
    let mut launch =
        launch_config_with(&world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: PASSWORD.to_owned(),
    });
    let plank = start_plank_launch(world, launch).unwrap();
    let rcon = RconTarget::new(plank.rcon_addr().expect("RCON is enabled"), PASSWORD)
        .wait_ready(Duration::from_secs(30))
        .unwrap();
    (plank, rcon)
}

async fn join(addr: SocketAddr, name: &str) -> Session {
    let mut session = Session::join(addr, name).await.unwrap();
    session.wait_ready().await.unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    session
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn state(name: &str) -> i32 {
    i32::from(plank_data::blocks::default_state(name).unwrap())
}

/// The `block_update`s `session` received since `mark` for `pos`, as state ids.
fn updates_at(session: &Session, mark: usize, pos: BlockPos) -> Vec<i32> {
    session
        .trace()
        .play_since(mark, cb::BLOCK_UPDATE)
        .filter_map(|p| decode_exact::<BlockUpdate>(&p.body).ok())
        .filter(|u| u.pos == pos)
        .map(|u| u.state.0)
        .collect()
}

/// The acknowledged sequences `session` received since `mark`.
fn acks(session: &Session, mark: usize) -> Vec<i32> {
    session
        .trace()
        .play_since(mark, cb::BLOCK_CHANGED_ACK)
        .map(|p| decode_exact::<BlockChangedAck>(&p.body).unwrap().sequence.0)
        .collect()
}

/// Joins `name` and returns its view of chunk (0, 0) after the join settled.
async fn chunk_after_join(
    addr: SocketAddr,
    name: &str,
) -> (Session, plank_testkit::compare::ChunkView) {
    let session = join(addr, name).await;
    let mut views = chunk_views(session.trace(), OVERWORLD_SECTIONS).unwrap();
    let view = views.remove(&(0, 0)).expect("chunk (0, 0) was sent");
    (session, view)
}

/// What a rejoining player must see of the edits: glowstone, air where stone was broken, the
/// sign with its text, and the glowstone's block light around it.
fn check_edited_chunk(view: &plank_testkit::compare::ChunkView, when: &str) {
    let at = |pos| block_at(view, pos).map(|s| state_name(i32::try_from(s).unwrap()));
    assert_eq!(
        at(p(0, FLOOR, 2)).as_deref(),
        Some("glowstone"),
        "{when}: glowstone"
    );
    assert_eq!(
        at(p(1, FLOOR, 2)).as_deref(),
        Some("air"),
        "{when}: broken stone"
    );
    let sign = at(p(2, FLOOR, 2)).unwrap();
    assert!(sign.starts_with("oak_sign["), "{when}: sign {sign}");
    // The sign's update tag in the chunk (key: local x << 4 | local z, y).
    let entity = view
        .block_entities
        .get(&(2 << 4 | 2, i16::try_from(FLOOR).unwrap()))
        .unwrap_or_else(|| panic!("{when}: no sign block entity in {:?}", view.block_entities));
    let text = canon(entity.data.as_ref().unwrap());
    assert!(
        text.contains("\"Hello\"") && text.contains("\"M7\""),
        "{when}: {text}"
    );
    // Glowstone emits 15: 14 next to it, 13 two blocks away, through air.
    assert_eq!(
        light_at(&view.light, p(0, FLOOR + 1, 2), false),
        Some(14),
        "{when}: block light above the glowstone"
    );
    assert_eq!(
        light_at(&view.light, p(0, FLOOR + 2, 2), false),
        Some(13),
        "{when}: block light two above the glowstone"
    );
    // Open sky above the edits.
    assert_eq!(
        light_at(&view.light, p(0, FLOOR + 1, 2), true),
        Some(15),
        "{when}: sky light"
    );
}

#[test]
fn edits_and_light_survive_a_rejoin_and_a_restart() {
    let world = TempWorld::empty().unwrap();
    let (plank, mut rcon) = start(world);
    let addr = plank.local_addr();
    runtime().block_on(async {
        let mut alpha = join(addr, "Alpha").await;
        for command in ["gamemode creative Alpha", "tp Alpha 0.5 -60 0.5 0 0"] {
            rcon.command(command).unwrap();
        }
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();

        // Glowstone on the floor: the next broadcast carries it, then the ack.
        alpha
            .creative_slot(36, &stacks::stack("glowstone", 64).unwrap())
            .await
            .unwrap();
        alpha.set_carried_item(0).await.unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let mark = alpha.mark();
        let seq = alpha
            .place_against(p(0, FLOOR - 1, 2), direction::UP)
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert!(
            updates_at(&alpha, mark, p(0, FLOOR, 2)).contains(&state("minecraft:glowstone")),
            "glowstone placed"
        );
        assert_eq!(acks(&alpha, mark).last(), Some(&seq));

        // Stone placed, then broken in creative (START alone).
        alpha
            .creative_slot(36, &stacks::stack("stone", 64).unwrap())
            .await
            .unwrap();
        alpha
            .place_against(p(1, FLOOR - 1, 2), direction::UP)
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let mark = alpha.mark();
        let seq = alpha
            .start_dig(p(1, FLOOR, 2), direction::NORTH)
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert_eq!(
            updates_at(&alpha, mark, p(1, FLOOR, 2)),
            [0],
            "stone broken"
        );
        assert_eq!(acks(&alpha, mark), [seq]);

        // A standing sign opens the editor (S1: before the resyncs); the text comes back to
        // the writer as block entity data.
        alpha
            .creative_slot(36, &stacks::stack("oak_sign", 16).unwrap())
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let mark = alpha.mark();
        alpha
            .place_against(p(2, FLOOR - 1, 2), direction::UP)
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let editor: OpenSignEditor = decode_exact(
            &alpha
                .trace()
                .play_since(mark, cb::OPEN_SIGN_EDITOR)
                .next()
                .expect("open_sign_editor")
                .body,
        )
        .unwrap();
        assert_eq!(editor.pos, p(2, FLOOR, 2));
        let mark = alpha.mark();
        alpha
            .sign_update(p(2, FLOOR, 2), true, ["Hello", "Plank", "", "M7"])
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let data: BlockEntityData = decode_exact(
            &alpha
                .trace()
                .play_since(mark, cb::BLOCK_ENTITY_DATA)
                .last()
                .expect("block_entity_data after the edit")
                .body,
        )
        .unwrap();
        let text = canon(data.data.0.as_ref().unwrap());
        assert!(
            text.contains("\"Hello\"") && text.contains("\"Plank\""),
            "{text}"
        );

        // A second player joining now receives the edited chunk.
        let (bravo, view) = chunk_after_join(addr, "Bravo").await;
        check_edited_chunk(&view, "join");
        bravo.disconnect().await.unwrap();
        alpha.disconnect().await.unwrap();
    });

    // After a clean restart (light is not written as trusted by default, so it is relit on
    // load) the chunk is the same.
    let world = plank.shutdown();
    let (plank, _rcon) = start(world);
    runtime().block_on(async {
        let (bravo, view) = chunk_after_join(plank.local_addr(), "Bravo").await;
        check_edited_chunk(&view, "after a restart");
        bravo.disconnect().await.unwrap();
    });
}

#[test]
fn survival_stone_by_hand_follows_the_wall_clock() {
    let (plank, mut rcon) = start(TempWorld::empty().unwrap());
    let addr = plank.local_addr();
    runtime().block_on(async {
        let mut alpha = join(addr, "Alpha").await;
        let mut bravo = join(addr, "Bravo").await;
        for command in [
            "gamemode survival Alpha",
            "tp Alpha 0.5 -60 0.5 0 0",
            "tp Bravo 0.5 -60 -3.5 0 0",
            "setblock 0 -60 3 minecraft:stone",
            "setblock 1 -60 3 minecraft:stone",
        ] {
            rcon.command(command).unwrap();
        }
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        bravo.pump_until_quiet(QUIET, MAX).await.unwrap();
        // On the ground (digging in the air is five times slower).
        alpha.look(0.0, 30.0).await.unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let alpha_id = alpha.trace().own_entity_id().unwrap();

        // STOP after 5.6 s: progress 0.75 >= 0.7, broken at once with the ack.
        let stone = p(0, FLOOR, 3);
        let (a_mark, b_mark) = (alpha.mark(), bravo.mark());
        let stop = alpha
            .dig_for(stone, direction::NORTH, Duration::from_millis(5600))
            .await
            .unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        bravo.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert_eq!(updates_at(&alpha, a_mark, stone), [0], "broken on STOP");
        assert_eq!(acks(&alpha, a_mark), [stop - 1, stop]);
        // The digger sees its own dig particles; the observer the crack stages (0 to 7 in
        // 5.6 s, one stage per 15 ticks), their removal, the break effect and the update.
        assert!(
            alpha
                .trace()
                .play_since(a_mark, cb::LEVEL_EVENT)
                .filter_map(|p| decode_exact::<LevelEvent>(&p.body).ok())
                .any(|e| e.event == 2020 && e.pos == stone)
        );
        let stages: Vec<u8> = bravo
            .trace()
            .play_since(b_mark, cb::BLOCK_DESTRUCTION)
            .map(|p| decode_exact::<BlockDestruction>(&p.body).unwrap())
            .filter(|d| d.entity_id.0 == alpha_id && d.pos == stone)
            .map(|d| d.progress)
            .collect();
        assert_eq!(stages.first(), Some(&0), "{stages:?}");
        assert_eq!(stages.last(), Some(&255), "{stages:?}");
        assert!(stages.contains(&6), "{stages:?}");
        let broken = bravo
            .trace()
            .play_since(b_mark, cb::LEVEL_EVENT)
            .filter_map(|p| decode_exact::<LevelEvent>(&p.body).ok())
            .find(|e| e.event == 2001 && e.pos == stone)
            .expect("level_event 2001 for the observer");
        assert_eq!(broken.data, state("minecraft:stone"));
        assert_eq!(updates_at(&bravo, b_mark, stone), [0]);

        // STOP after 4.0 s: progress 0.53, only acknowledged; Paper's delayed destroy breaks
        // the block when the wall clock reaches progress 1.0, 7.5 s after START.
        let stone = p(1, FLOOR, 3);
        let a_mark = alpha.mark();
        let started = Instant::now();
        let start = alpha.start_dig(stone, direction::NORTH).await.unwrap();
        alpha.pump_for(Duration::from_millis(4000)).await.unwrap();
        let stop = alpha.stop_dig(stone, direction::NORTH).await.unwrap();
        let mut broken_at = None;
        let deadline = Duration::from_secs(10);
        alpha
            .pump_until(deadline, &mut |trace| {
                let broken = trace
                    .play_since(a_mark, cb::BLOCK_UPDATE)
                    .filter_map(|p| decode_exact::<BlockUpdate>(&p.body).ok())
                    .any(|u| u.pos == stone && u.state.0 == 0);
                if broken && broken_at.is_none() {
                    broken_at = Some(started.elapsed());
                }
                broken
            })
            .await
            .unwrap();
        let broken_at = broken_at.expect("the delayed destroy broke the stone");
        assert!(
            broken_at >= Duration::from_millis(7000) && broken_at <= Duration::from_millis(9000),
            "broken {broken_at:?} after START (Paper: 7.5 s)"
        );
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert_eq!(updates_at(&alpha, a_mark, stone), [0]);
        // START and STOP acknowledged; the delayed destroy itself has no sequence.
        assert_eq!(acks(&alpha, a_mark), [start, stop]);

        bravo.disconnect().await.unwrap();
        alpha.disconnect().await.unwrap();
    });
}
