//! M4 W1-B end to end: server-side movement validation seen by a real client (`Session`) on
//! in-process Plank (M4 design D18).
//!
//! Each case is an `async fn` that takes only the server address and checks what any server
//! following vanilla and Paper must answer, relative to the spawn the server chose, so the
//! differential tests can run the same cases against a throwaway Paper.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_app::ServerSettings;
use plank_protocol::packets::play::{ClientTickEnd, MovePlayerPos, PlayerPosition, move_flags};
use plank_protocol::{State, ids};
use plank_testkit::client::{Kicked, Session, decode};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, reference_settings, reference_world, start_plank_in,
};
use plank_types::GameMode;

const WAIT: Duration = Duration::from_secs(60);
const INVALID: &str = "multiplayer.disconnect.invalid_player_movement";
const FLYING: &str = "multiplayer.disconnect.flying";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn start(settings: ServerSettings) -> PlankUnderTest {
    let world = TempWorld::empty().unwrap();
    let config = reference_world(world.path());
    start_plank_in(world, settings, config, None).unwrap()
}

/// Runs `case` against a fresh Plank with `settings`.
fn on_plank<F>(settings: ServerSettings, case: impl FnOnce(SocketAddr) -> F)
where
    F: std::future::Future<Output = Result<()>>,
{
    let plank = start(settings);
    let result = runtime().block_on(case(plank.local_addr()));
    plank.shutdown();
    result.unwrap();
}

/// A joined player standing at the spawn with chunks around it, its join teleport confirmed
/// and `player_loaded` sent.
struct Ready {
    session: Session,
    /// The join teleport.
    spawn: PlayerPosition,
}

impl Ready {
    async fn join(addr: SocketAddr, name: &str) -> Result<Self> {
        let mut session = Session::join(addr, name).await?;
        // Every chunk of view distance 10, so the server is idle when the case starts.
        session.wait_chunks(441, WAIT).await?;
        session.wait_ready().await?;
        let first = session
            .trace()
            .first(State::Play, ids::play::clientbound::PLAYER_POSITION)
            .context("no join teleport")?;
        let spawn: PlayerPosition = decode(first)?;
        // Paper counts every move packet of one server tick together (the confirmation's echo
        // is one) and allows (10 × packets)² squared blocks, so the case's move must come
        // ticks after the confirmation.
        session.pump_for(Duration::from_secs(1)).await?;
        Ok(Self { session, spawn })
    }

    async fn send_move(&mut self, dx: f64, dy: f64, dz: f64, flags: u8) -> Result<()> {
        self.session
            .send(&MovePlayerPos {
                x: self.spawn.x + dx,
                y: self.spawn.y + dy,
                z: self.spawn.z + dz,
                flags,
            })
            .await
    }

    /// One client tick: a move by `(dx, dy, dz)` from the spawn, then `client_tick_end`.
    async fn move_tick(&mut self, dx: f64, dy: f64, dz: f64, flags: u8) -> Result<()> {
        self.send_move(dx, dy, dz, flags).await?;
        self.session.send(&ClientTickEnd).await
    }

    /// Index of the next packet to be recorded.
    fn mark(&self) -> usize {
        self.session.trace().packets.len()
    }

    /// The `player_position` packets recorded since `mark`.
    fn positions_since(&self, mark: usize) -> Vec<PlayerPosition> {
        self.session.trace().packets[mark..]
            .iter()
            .filter(|p| p.state == State::Play && p.id == ids::play::clientbound::PLAYER_POSITION)
            .map(|p| decode(p).unwrap())
            .collect()
    }

    /// Reads for up to `timeout`, expecting a kick; returns its reason and when it came.
    async fn expect_kick(&mut self, timeout: Duration) -> Result<(String, Duration)> {
        let started = Instant::now();
        match self.session.pump_for(timeout).await {
            Ok(()) => bail!("not kicked within {timeout:?}"),
            Err(error) => {
                let kicked = error
                    .downcast_ref::<Kicked>()
                    .with_context(|| format!("expected a kick, got {error:#}"))?;
                Ok((kicked.reason.clone(), started.elapsed()))
            }
        }
    }
}

/// The corrective teleport: the next id, back at the spawn, no delta, the current rotation,
/// no relative flags.
fn check_correction(packet: &PlayerPosition, spawn: &PlayerPosition) -> Result<()> {
    ensure!(
        packet.teleport_id.0 == spawn.teleport_id.0 + 1,
        "{packet:?}"
    );
    ensure!(
        (packet.x, packet.y, packet.z) == (spawn.x, spawn.y, spawn.z),
        "{packet:?}"
    );
    ensure!(
        (packet.delta_x, packet.delta_y, packet.delta_z) == (0.0, 0.0, 0.0),
        "{packet:?}"
    );
    ensure!(
        (packet.yaw, packet.pitch) == (spawn.yaw, spawn.pitch),
        "{packet:?}"
    );
    ensure!(packet.relative == 0, "{packet:?}");
    Ok(())
}

/// +11 blocks in one tick: corrected back to the spawn, not kicked.
async fn eleven_blocks_are_corrected(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "Quick").await?;
    let mark = player.mark();
    player
        .move_tick(11.0, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    let corrected = player
        .session
        .pump_until(Duration::from_secs(5), &mut |t| {
            t.packets[mark..]
                .iter()
                .any(|p| p.id == ids::play::clientbound::PLAYER_POSITION)
        })
        .await?;
    ensure!(corrected, "no corrective player_position");
    let positions = player.positions_since(mark);
    ensure!(positions.len() == 1, "{positions:?}");
    check_correction(&positions[0], &player.spawn)?;
    // Still online after the confirmation.
    player.session.pump_for(Duration::from_millis(500)).await?;
    player.session.disconnect().await?;
    Ok(())
}

/// +10 blocks in one tick (exactly 100 squared blocks): accepted.
async fn ten_blocks_are_accepted(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "Steady").await?;
    let mark = player.mark();
    player
        .move_tick(10.0, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    player.session.pump_for(Duration::from_secs(1)).await?;
    let positions = player.positions_since(mark);
    ensure!(positions.is_empty(), "{positions:?}");
    player.session.disconnect().await?;
    Ok(())
}

/// A NaN coordinate kicks.
async fn nan_kicks(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "NotANumber").await?;
    player
        .move_tick(f64::NAN, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    let (reason, _) = player.expect_kick(Duration::from_secs(5)).await?;
    ensure!(reason == INVALID, "{reason}");
    Ok(())
}

/// Two position packets without `client_tick_end` in between kick.
async fn two_positions_in_one_client_tick_kick(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "Double").await?;
    player
        .send_move(0.5, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    player
        .send_move(1.0, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    let (reason, _) = player.expect_kick(Duration::from_secs(5)).await?;
    ensure!(reason == INVALID, "{reason}");
    Ok(())
}

/// +2 blocks up, then idle: kicked for flying after 80 floating ticks (4 s).
async fn floating_kicks(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "Floater").await?;
    player.move_tick(0.0, 2.0, 0.0, 0).await?;
    // 81 ticks are 4.05 s, but a server catching up after a stalled tick runs them faster,
    // so only the reason is checked here (the tick count is a unit test).
    let (reason, after) = player.expect_kick(Duration::from_secs(10)).await?;
    ensure!(reason == FLYING, "{reason} after {after:?}");
    Ok(())
}

/// +2 blocks up, then idle for 5 s: a player who may fly stays.
async fn floating_is_allowed(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "Flyer").await?;
    player.move_tick(0.0, 2.0, 0.0, 0).await?;
    player.session.pump_for(Duration::from_secs(5)).await?;
    player.session.disconnect().await?;
    Ok(())
}

#[test]
fn eleven_blocks_in_one_tick_are_corrected() {
    on_plank(reference_settings(), eleven_blocks_are_corrected);
}

#[test]
fn ten_blocks_in_one_tick_are_accepted() {
    on_plank(reference_settings(), ten_blocks_are_accepted);
}

#[test]
fn a_nan_position_kicks() {
    on_plank(reference_settings(), nan_kicks);
}

#[test]
fn two_positions_without_client_tick_end_kick() {
    on_plank(reference_settings(), two_positions_in_one_client_tick_kick);
}

#[test]
fn floating_survival_players_are_kicked_for_flying() {
    on_plank(reference_settings(), floating_kicks);
}

#[test]
fn creative_players_are_not_kicked_for_flying() {
    let settings = ServerSettings {
        game_mode: GameMode::Creative,
        ..reference_settings()
    };
    on_plank(settings, floating_is_allowed);
}

#[test]
fn allow_flight_keeps_floating_players() {
    let settings = ServerSettings {
        allow_flight: true,
        ..reference_settings()
    };
    on_plank(settings, floating_is_allowed);
}
