//! A lean scripted client for server benchmarks (`worldlab bench`).
//!
//! [`BenchBot`] answers the server like a vanilla client (keep-alives, teleports, chunk batches,
//! `player_loaded`, `client_tick_end` every 50 ms and a position reminder every second) but
//! records nothing: it only counts the packets and bytes it received, so a run of many minutes
//! with thousands of moving entities keeps its memory flat. Once told to walk
//! ([`BotControl::walk`]) it paces a straight line along +x and back at a fixed height, so mobs
//! tempted by the item it holds keep pathing after it.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    self, AcceptTeleportation, ChunkBatchReceived, PlayerLoaded, PlayerPosition,
};
use plank_protocol::{State, decode_exact};

use crate::client::{JoinTrace, KnownPacks, TestClient, teleported};

/// One client tick.
const CLIENT_TICK: Duration = Duration::from_millis(50);
/// Client ticks between two position reminders of a still client.
const POSITION_REMINDER_TICKS: u32 = 20;
/// How long a real client needs to apply a teleport before confirming it.
const TELEPORT_CONFIRM_DELAY: Duration = Duration::from_millis(100);
/// How long the join may take (login to `player_loaded`).
const JOIN_TIMEOUT: Duration = Duration::from_secs(60);

/// Where a bot walks once told to: from `start` to `start + length` along +x and back, at
/// `speed` blocks per client tick, at the fixed height `start[1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Walk {
    /// The first end of the line (feet position).
    pub start: [f64; 3],
    /// The line's length along +x, in blocks.
    pub length: f64,
    /// Blocks per client tick.
    pub speed: f64,
}

impl Walk {
    /// The position `ticks` client ticks after the walk started (a triangle wave along x).
    pub fn at(&self, ticks: u64) -> [f64; 3] {
        let [x, y, z] = self.start;
        if self.length <= 0.0 || self.speed <= 0.0 {
            return self.start;
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "tick counts stay far below 2^52"
        )]
        let travelled = ticks as f64 * self.speed;
        let period = 2.0 * self.length;
        let phase = travelled % period;
        let offset = if phase <= self.length {
            phase
        } else {
            period - phase
        };
        [x + offset, y, z]
    }
}

/// Shared switches and counters of a running bot.
#[derive(Debug, Default)]
pub struct BotControl {
    /// Set to start walking (the bot must have been teleported to the walk's start first).
    pub walk: AtomicBool,
    /// Set to make the bot quit.
    pub stop: AtomicBool,
    /// Packets received in the play state.
    pub packets: AtomicU64,
    /// Bytes of packet bodies received in the play state.
    pub bytes: AtomicU64,
    /// Teleports received after walking started (server corrections).
    pub corrections: AtomicU64,
    /// Teleports received in the play state (the join's counts as one).
    pub teleports: AtomicU64,
    /// The bot's horizontal position (x and z, `f64` bits): where the last teleport put it or
    /// its last walking step took it.
    x_bits: AtomicU64,
    z_bits: AtomicU64,
}

impl BotControl {
    /// Where the bot stands horizontally (`[x, z]`), once a teleport placed it.
    pub fn position(&self) -> Option<[f64; 2]> {
        (self.teleports.load(Ordering::Relaxed) > 0).then(|| {
            [
                f64::from_bits(self.x_bits.load(Ordering::Relaxed)),
                f64::from_bits(self.z_bits.load(Ordering::Relaxed)),
            ]
        })
    }

    /// Records where the bot stands now (the bot calls it on every teleport and walking step).
    pub fn record_position(&self, [x, _, z]: [f64; 3]) {
        self.x_bits.store(x.to_bits(), Ordering::Relaxed);
        self.z_bits.store(z.to_bits(), Ordering::Relaxed);
    }
}

/// A joined benchmark client (see the module documentation).
pub struct BenchBot {
    name: String,
    client: TestClient,
    position: Option<[f64; 3]>,
    confirmed_teleport: bool,
    load_start_seen: bool,
    loaded_sent: bool,
}

impl BenchBot {
    /// Logs in offline as `name`, completes the configuration and reads until the client sent
    /// `player_loaded`.
    pub async fn join(addr: SocketAddr, name: &str) -> Result<Self> {
        let mut trace = JoinTrace::default();
        let client = TestClient::login_and_configure(addr, name, &mut trace, KnownPacks::Echo)
            .await
            .with_context(|| format!("{name}: login"))?;
        let mut bot = Self {
            name: name.to_owned(),
            client,
            position: None,
            confirmed_teleport: false,
            load_start_seen: false,
            loaded_sent: false,
        };
        let control = BotControl::default();
        let deadline = tokio::time::Instant::now() + JOIN_TIMEOUT;
        while !bot.loaded_sent {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                bail!("{name}: not loaded within {JOIN_TIMEOUT:?}");
            }
            match tokio::time::timeout(deadline - now, bot.client.read()).await {
                Err(_) => {}
                Ok(Err(e)) if is_read_timeout(&e) => {}
                Ok(Err(e)) => return Err(e.context(format!("{name}: reading"))),
                Ok(Ok((id, body))) => bot.answer(id, &body, &control, false).await?,
            }
        }
        Ok(bot)
    }

    /// The bot's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Runs the client until `control.stop` is set: answers every packet, sends
    /// `client_tick_end` every 50 ms, a position reminder every second while standing, and one
    /// move per tick along `walk` once `control.walk` is set.
    pub async fn run(mut self, walk: Walk, control: Arc<BotControl>) -> Result<()> {
        let mut ticker = tokio::time::interval(CLIENT_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut reminder = 0u32;
        let mut walked: Option<u64> = None;
        // Where the join placed the bot (a later `tp` to the same spot may send nothing).
        if let Some(position) = self.position {
            control.record_position(position);
            control.teleports.fetch_add(1, Ordering::Relaxed);
        }
        loop {
            if control.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            tokio::select! {
                read = self.client.read() => match read {
                    Ok((id, body)) => {
                        self.answer(id, &body, &control, walked.is_some()).await?;
                    }
                    Err(e) if is_read_timeout(&e) => {}
                    Err(e) => return Err(e.context(format!("{}: reading", self.name))),
                },
                _ = ticker.tick() => {
                    if control.walk.load(Ordering::Relaxed) && self.confirmed_teleport {
                        let ticks = walked.map_or(0, |t| t + 1);
                        walked = Some(ticks);
                        let [x, y, z] = walk.at(ticks);
                        self.client
                            .send(&play::MovePlayerPos { x, y, z, flags: 0 })
                            .await?;
                        self.position = Some([x, y, z]);
                        control.record_position([x, y, z]);
                    } else {
                        reminder += 1;
                        if reminder >= POSITION_REMINDER_TICKS
                            && self.loaded_sent
                            && self.confirmed_teleport
                            && let Some([x, y, z]) = self.position
                        {
                            reminder = 0;
                            self.client
                                .send(&play::MovePlayerPos { x, y, z, flags: 0 })
                                .await?;
                        }
                    }
                    self.client.send(&play::ClientTickEnd).await?;
                }
            }
        }
    }

    async fn answer(
        &mut self,
        id: i32,
        body: &[u8],
        control: &BotControl,
        walking: bool,
    ) -> Result<()> {
        control.packets.fetch_add(1, Ordering::Relaxed);
        control
            .bytes
            .fetch_add(u64::try_from(body.len()).unwrap_or(0), Ordering::Relaxed);
        match id {
            cb::KEEP_ALIVE => {
                let keep_alive: i64 = decode_exact(body)?;
                self.client
                    .send(&play::KeepAliveResponse { id: keep_alive })
                    .await?;
            }
            cb::PLAYER_POSITION => {
                let p: PlayerPosition = decode_exact(body)?;
                let position = teleported(self.position, &p);
                self.position = Some(position);
                control.record_position(position);
                control.teleports.fetch_add(1, Ordering::Relaxed);
                if walking {
                    control.corrections.fetch_add(1, Ordering::Relaxed);
                }
                tokio::time::sleep(TELEPORT_CONFIRM_DELAY).await;
                self.client
                    .send(&AcceptTeleportation {
                        teleport_id: p.teleport_id,
                        x: p.x,
                        y: p.y,
                        z: p.z,
                        yaw: p.yaw,
                        pitch: p.pitch,
                    })
                    .await?;
                self.confirmed_teleport = true;
            }
            cb::CHUNK_BATCH_FINISHED => {
                self.client
                    .send(&ChunkBatchReceived {
                        desired_chunks_per_tick: 64.0,
                    })
                    .await?;
            }
            cb::GAME_EVENT => {
                if body.first() == Some(&play::game_event::LEVEL_CHUNKS_LOAD_START) {
                    self.load_start_seen = true;
                }
            }
            cb::DISCONNECT => {
                let kicked = crate::client::Kicked::from_body(State::Play, body);
                return Err(anyhow::Error::new(kicked).context(format!("{} kicked", self.name)));
            }
            _ => {}
        }
        if self.load_start_seen && self.confirmed_teleport && !self.loaded_sent {
            self.client.send(&PlayerLoaded).await?;
            self.loaded_sent = true;
        }
        Ok(())
    }
}

fn is_read_timeout(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(<dyn std::error::Error>::is::<tokio::time::error::Elapsed>)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_is_a_triangle_wave_along_x() {
        let walk = Walk {
            start: [10.0, 70.0, -5.0],
            length: 8.0,
            speed: 0.5,
        };
        assert_eq!(walk.at(0), [10.0, 70.0, -5.0]);
        assert_eq!(walk.at(8), [14.0, 70.0, -5.0]);
        assert_eq!(walk.at(16), [18.0, 70.0, -5.0]);
        assert_eq!(walk.at(24), [14.0, 70.0, -5.0]);
        assert_eq!(walk.at(32), [10.0, 70.0, -5.0]);
        let still = Walk {
            length: 0.0,
            ..walk
        };
        assert_eq!(still.at(100), [10.0, 70.0, -5.0]);
    }
}
