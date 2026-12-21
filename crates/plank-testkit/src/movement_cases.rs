//! Server-side movement validation cases (M4 design D18), shared by the in-process end-to-end
//! tests (`tests/movement_e2e.rs`) and the differential tests against a throwaway Paper
//! (`tests/differential_multiplayer.rs`).
//!
//! Each case is an `async fn` that takes only the server address, joins a fresh player and
//! returns what the server answered, relative to the spawn the server chose, so the same case
//! can be checked against fixed expectations and compared between Plank and Paper.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_protocol::packets::play::{
    ChatCommand, ClientTickEnd, MovePlayerPos, PlayerPosition, move_flags,
};
use plank_protocol::types::BoundedString;
use plank_protocol::{State, ids_26_3 as ids};

use crate::client::{Kicked, Session, decode};

/// The translation key of the "Invalid move player packet received" kick.
pub const INVALID_MOVEMENT: &str = "multiplayer.disconnect.invalid_player_movement";

/// The translation key of the flying kick.
pub const FLYING: &str = "multiplayer.disconnect.flying";

/// How long [`Ready::join`] waits for the join to settle.
const JOIN_TIMEOUT: Duration = Duration::from_secs(60);

/// How long without a new chunk counts as "every chunk of the view arrived".
const CHUNKS_QUIET: Duration = Duration::from_millis(700);

/// A joined player standing at the spawn with every chunk of its view, its join teleport
/// confirmed and `player_loaded` sent.
pub struct Ready {
    /// The connection.
    pub session: Session,
    /// The join teleport.
    pub spawn: PlayerPosition,
}

impl Ready {
    /// Joins as `name` and waits until the chunks stopped arriving, so the server is idle when
    /// the case starts.
    pub async fn join(addr: SocketAddr, name: &str) -> Result<Self> {
        Self::ready(Session::join(addr, name).await?).await
    }

    /// Joins as an operator named `name` (the server's `ops.json` lists it at level 4), then
    /// as [`Ready::join`].
    pub async fn join_op(addr: SocketAddr, name: &str) -> Result<Self> {
        Self::ready(Session::join_op(addr, name, 4).await?).await
    }

    async fn ready(mut session: Session) -> Result<Self> {
        session.wait_ready().await?;
        let deadline = Instant::now() + JOIN_TIMEOUT;
        loop {
            let seen = session.trace().chunks;
            session.pump_for(CHUNKS_QUIET).await?;
            if seen > 0 && session.trace().chunks == seen {
                break;
            }
            if Instant::now() > deadline {
                bail!("chunks still arriving after {JOIN_TIMEOUT:?}");
            }
        }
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

    /// Sends a move to `(dx, dy, dz)` from the spawn, without `client_tick_end`.
    pub async fn send_move(&mut self, dx: f64, dy: f64, dz: f64, flags: u8) -> Result<()> {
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
    pub async fn move_tick(&mut self, dx: f64, dy: f64, dz: f64, flags: u8) -> Result<()> {
        self.send_move(dx, dy, dz, flags).await?;
        self.session.send(&ClientTickEnd).await
    }

    /// Index of the next packet to be recorded.
    pub fn mark(&self) -> usize {
        self.session.trace().packets.len()
    }

    /// The `player_position` packets recorded since `mark`.
    pub fn positions_since(&self, mark: usize) -> Result<Vec<PlayerPosition>> {
        self.session.trace().packets[mark..]
            .iter()
            .filter(|p| p.state == State::Play && p.id == ids::play::clientbound::PLAYER_POSITION)
            .map(decode)
            .collect()
    }

    /// Reads for up to `timeout`, expecting a kick; returns its reason and when it came.
    pub async fn expect_kick(&mut self, timeout: Duration) -> Result<(String, Duration)> {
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

/// A teleport relative to the join teleport: every field of `packet`, with the teleport id and
/// the absolute position replaced by their differences from `spawn`'s, so teleports of servers
/// with different spawns compare equal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RelativeTeleport {
    /// Teleport id minus the join teleport's.
    pub id_offset: i32,
    /// Position minus the spawn.
    pub offset: [f64; 3],
    /// Velocity.
    pub delta: [f64; 3],
    /// Yaw minus the spawn's.
    pub yaw: f32,
    /// Pitch minus the spawn's.
    pub pitch: f32,
    /// Relative flags.
    pub relative: i32,
}

impl RelativeTeleport {
    /// `packet` relative to `spawn`.
    pub fn new(packet: &PlayerPosition, spawn: &PlayerPosition) -> Self {
        Self {
            id_offset: packet.teleport_id.0 - spawn.teleport_id.0,
            offset: [packet.x - spawn.x, packet.y - spawn.y, packet.z - spawn.z],
            delta: [packet.delta_x, packet.delta_y, packet.delta_z],
            yaw: packet.yaw - spawn.yaw,
            pitch: packet.pitch - spawn.pitch,
            relative: packet.relative,
        }
    }

    /// The corrective teleport back to the spawn: the next id, no delta, the current rotation
    /// and no relative flags.
    pub const BACK_TO_SPAWN: Self = Self {
        id_offset: 1,
        offset: [0.0; 3],
        delta: [0.0; 3],
        yaw: 0.0,
        pitch: 0.0,
        relative: 0,
    };
}

/// +11 blocks in one tick: returns the corrections received (one, back to the spawn, is
/// expected), after checking the player is still online once it is confirmed.
pub async fn eleven_blocks(addr: SocketAddr) -> Result<Vec<RelativeTeleport>> {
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
    // Still online after the confirmation.
    player.session.pump_for(Duration::from_millis(500)).await?;
    let positions = player.positions_since(mark)?;
    player.session.disconnect().await?;
    Ok(positions
        .iter()
        .map(|p| RelativeTeleport::new(p, &player.spawn))
        .collect())
}

/// +11 blocks in one tick with the speed check off: returns the teleports received in the
/// following second (none is expected) and checks the player stayed online.
pub async fn eleven_blocks_unchecked(addr: SocketAddr) -> Result<Vec<RelativeTeleport>> {
    let mut player = Ready::join(addr, "Unchecked").await?;
    let mark = player.mark();
    player
        .move_tick(11.0, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    player.session.pump_for(Duration::from_secs(1)).await?;
    let positions = player.positions_since(mark)?;
    player.session.disconnect().await?;
    Ok(positions
        .iter()
        .map(|p| RelativeTeleport::new(p, &player.spawn))
        .collect())
}

/// +10 blocks in one tick (exactly 100 squared blocks): returns the teleports received in the
/// following second (none is expected).
pub async fn ten_blocks(addr: SocketAddr) -> Result<Vec<RelativeTeleport>> {
    let mut player = Ready::join(addr, "Steady").await?;
    let mark = player.mark();
    player
        .move_tick(10.0, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    player.session.pump_for(Duration::from_secs(1)).await?;
    let positions = player.positions_since(mark)?;
    player.session.disconnect().await?;
    Ok(positions
        .iter()
        .map(|p| RelativeTeleport::new(p, &player.spawn))
        .collect())
}

/// A NaN coordinate: returns the kick reason.
pub async fn nan_kick(addr: SocketAddr) -> Result<String> {
    let mut player = Ready::join(addr, "NotANumber").await?;
    player
        .move_tick(f64::NAN, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    let (reason, _) = player.expect_kick(Duration::from_secs(5)).await?;
    Ok(reason)
}

/// Two position packets without `client_tick_end` in between: returns the kick reason.
pub async fn two_positions_kick(addr: SocketAddr) -> Result<String> {
    let mut player = Ready::join(addr, "Double").await?;
    player
        .send_move(0.5, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    player
        .send_move(1.0, 0.0, 0.0, move_flags::ON_GROUND)
        .await?;
    let (reason, _) = player.expect_kick(Duration::from_secs(5)).await?;
    Ok(reason)
}

/// +2 blocks up in two client ticks (the second move stays there), then idle: returns the kick
/// reason (flying after 80 floating ticks, 4 s) and how long after the moves it came.
///
/// One move up from the ground is not enough on Paper: `playerStandsOnSomething` is still true
/// for a player who just spawned on the ground, so only the second move counts as floating
/// (Plank too; see `single_float_kicked`).
///
/// 81 ticks are 4.05 s, but a server catching up after a stalled tick runs them faster, so
/// callers should only check the reason (the tick count is a unit test).
pub async fn floating_kick(addr: SocketAddr) -> Result<(String, Duration)> {
    let mut player = Ready::join(addr, "Floater").await?;
    player.move_tick(0.0, 2.0, 0.0, 0).await?;
    player.session.pump_for(Duration::from_millis(120)).await?;
    player.move_tick(0.0, 2.0, 0.0, 0).await?;
    player.expect_kick(Duration::from_secs(10)).await
}

/// A teleport confirmed only after the gamemode has already switched to survival, then
/// idle: returns the kick reason.
///
/// The player is teleported 150 blocks up in creative, but the confirmation is sent only
/// after a survival switch that was sent without reading the teleport first, so the server
/// validates the echo in survival, in the air, with no vertical change: it counts as
/// floating, and with no further move packets it is kicked after 80 ticks. A real client
/// confirms a teleport on its next tick and sends a move every tick, so it never leaves
/// the echo unconfirmed while later commands go out; both servers kick this scripted
/// order the same way.
pub async fn delayed_teleport_echo_kick(addr: SocketAddr) -> Result<String> {
    let mut player = Ready::join_op(addr, "DelayedEcho").await?;
    player.session.send_command("gamemode creative").await?;
    player.session.pump_for(Duration::from_millis(500)).await?;
    player
        .session
        .send_command(&format!(
            "tp @s {} {} {}",
            player.spawn.x,
            player.spawn.y + 150.0,
            player.spawn.z
        ))
        .await?;
    // No pump: the teleport's `player_position` is still unread, so its confirmation goes
    // out only after the mode switch below. The switch is sent as a raw packet, not
    // through `send_command`, so nothing drains the queued teleport first.
    player
        .session
        .send(&ChatCommand {
            command: BoundedString("gamemode survival".to_owned()),
        })
        .await?;
    let (reason, _) = player.expect_kick(Duration::from_secs(10)).await?;
    Ok(reason)
}

/// One move 2 blocks up from the ground, then idle for 6 s: returns whether the player was
/// kicked (with the reason).
pub async fn single_float_kicked(addr: SocketAddr) -> Result<Option<String>> {
    let mut player = Ready::join(addr, "Hopper").await?;
    player.move_tick(0.0, 2.0, 0.0, 0).await?;
    match player.expect_kick(Duration::from_secs(6)).await {
        Ok((reason, _)) => Ok(Some(reason)),
        Err(error) if error.to_string().starts_with("not kicked") => {
            player.session.disconnect().await?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// +2 blocks up, then idle for 5 s: succeeds when the player stays online (a player who may
/// fly).
pub async fn floating_allowed(addr: SocketAddr) -> Result<()> {
    let mut player = Ready::join(addr, "Flyer").await?;
    player.move_tick(0.0, 2.0, 0.0, 0).await?;
    player.session.pump_for(Duration::from_secs(5)).await?;
    player.session.disconnect().await?;
    Ok(())
}
