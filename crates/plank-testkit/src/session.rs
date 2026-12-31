//! A client session that stays online after joining: it keeps answering the server like a real
//! client (keep-alives, teleports, chunk batches, `player_loaded`), records every packet, and
//! can move, so chunks can be captured at several positions.
//!
//! The world lab uses it for its network comparison: Paper moves the player with RCON `tp`
//! (the session confirms the teleport), Plank with [`PlaySession::walk_to`] (steps short
//! enough for the "moved too quickly" check).

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Result, bail};
use plank_protocol::packets::play::{self, AcceptTeleportation, ChunkBatchReceived, PlayerLoaded};
use plank_protocol::{State, decode_exact, ids_26_3 as ids};
use tokio::time::Instant;

use crate::client::{
    Captured, JoinTrace, KnownPacks, LoginOptions, TestClient, WALK_PACE, teleported, walk_step,
};

/// How long a real client needs to apply a teleport before confirming it (see
/// `TestClient::play`): answering before the server's next tick trips vanilla's checks.
const TELEPORT_CONFIRM_DELAY: Duration = Duration::from_millis(100);

/// How long [`PlaySession::walk_to`] waits for the client to be ready to move.
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// Steps after which [`PlaySession::walk_to`] gives up.
const MAX_WALK_STEPS: usize = 10_000;

/// An online client in the play state.
pub struct PlaySession {
    client: TestClient,
    trace: JoinTrace,
    confirmed_teleport: bool,
    load_start_seen: bool,
    player_loaded: bool,
    /// The last teleport received or the last move sent.
    position: Option<[f64; 3]>,
}

impl PlaySession {
    /// Logs in offline as `name`, completes configuration and enters play (no packet of the
    /// play state is read yet).
    pub async fn join(addr: SocketAddr, name: &str, known_packs: KnownPacks) -> Result<Self> {
        Self::join_as(addr, name, known_packs, plank_data::GameVersion::V26_3).await
    }

    /// [`PlaySession::join`] with a client of `version`.
    pub async fn join_as(
        addr: SocketAddr,
        name: &str,
        known_packs: KnownPacks,
        version: plank_data::GameVersion,
    ) -> Result<Self> {
        let mut trace = JoinTrace::default();
        let login = LoginOptions::for_version(addr, version);
        let client =
            TestClient::login_and_configure_with(addr, name, &mut trace, known_packs, &login)
                .await?;
        Ok(Self {
            client,
            trace,
            confirmed_teleport: false,
            load_start_seen: false,
            player_loaded: false,
            position: None,
        })
    }

    /// Reads and answers packets until `done(trace)` holds (checked before the first read and
    /// after every packet) or `timeout` elapses. Returns whether `done` was reached.
    ///
    /// A quiet connection is not an error: the client's own 20 s read timeout only counts as
    /// "no packet yet" and the overall deadline decides. A disconnect is an error carrying
    /// the server's reason.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        done: &mut dyn FnMut(&JoinTrace) -> bool,
    ) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        if done(&self.trace) {
            return Ok(true);
        }
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(done(&self.trace));
            }
            // `TestClient::read` is cancel safe: it only awaits the socket read, which loses no
            // data when dropped, and queues the bytes synchronously afterwards.
            let (id, body) = match tokio::time::timeout(deadline - now, self.client.read()).await {
                Err(_) => return Ok(done(&self.trace)),
                Ok(Err(e)) if is_read_timeout(&e) => continue,
                Ok(Err(e)) => return Err(e),
                Ok(Ok(packet)) => packet,
            };
            self.handle(id, body).await?;
            if done(&self.trace) {
                return Ok(true);
            }
        }
    }

    /// Reads and answers packets for `duration`.
    pub async fn pump_for(&mut self, duration: Duration) -> Result<()> {
        self.pump_until(duration, &mut |_| false).await?;
        Ok(())
    }

    /// Sends one client tick of movement to `(x, y, z)`: `move_player_pos` (on ground) and
    /// `client_tick_end`. Servers correct moves of more than 10 blocks per tick; see
    /// [`PlaySession::walk_to`].
    pub async fn move_to(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        self.client
            .send(&play::MovePlayerPos {
                x,
                y,
                z,
                flags: play::move_flags::ON_GROUND,
            })
            .await?;
        self.client.send(&play::ClientTickEnd).await?;
        self.position = Some([x, y, z]);
        Ok(())
    }

    /// Walks to `(x, y, z)` on the ground like `Session::walk_to`: it waits until the client
    /// is loaded and its teleport confirmed, then moves in short steps one client tick apart,
    /// continuing from any position the server corrects it to.
    /// Standing at the target already returns at once, reading nothing.
    pub async fn walk_to(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        if self.position == Some([x, y, z]) {
            return Ok(());
        }
        let deadline = Instant::now() + READY_TIMEOUT;
        while !(self.confirmed_teleport && self.player_loaded) {
            if Instant::now() >= deadline {
                bail!("no confirmed teleport and player_loaded within {READY_TIMEOUT:?}");
            }
            self.pump_for(Duration::from_millis(20)).await?;
        }
        let target = [x, y, z];
        for _ in 0..MAX_WALK_STEPS {
            let from = self.position.unwrap_or(target);
            #[allow(clippy::float_cmp, reason = "the target is copied, not computed")]
            if from == target {
                self.pump_for(WALK_PACE * 3).await?;
                if self.position == Some(target) {
                    return Ok(());
                }
                continue;
            }
            let [sx, sy, sz] = walk_step(from, target);
            self.move_to(sx, sy, sz).await?;
            self.pump_for(WALK_PACE).await?;
        }
        bail!("did not reach ({x}, {y}, {z}) within {MAX_WALK_STEPS} steps")
    }

    /// Sends `client_information` again in play with `view_distance`, as a vanilla client does
    /// when its render distance option changes; the other settings are the join's.
    pub async fn set_view_distance(&mut self, view_distance: u8) -> Result<()> {
        use plank_protocol::packets::configuration::ClientInformation;
        use plank_protocol::types::{BoundedString, VarInt};
        self.client
            .send(&play::ClientInformationPacket(ClientInformation {
                language: BoundedString("en_us".into()),
                view_distance: i8::try_from(view_distance).unwrap_or(i8::MAX),
                chat_visibility: VarInt(0),
                chat_colors: true,
                skin_parts: 0x7F,
                main_hand: VarInt(1),
                text_filtering: false,
                allows_listing: true,
                particle_status: VarInt(0),
            }))
            .await
    }

    /// Where the client stands: its last move, or the last server teleport after it.
    pub fn position(&self) -> Option<[f64; 3]> {
        self.position
    }

    /// Whether the client confirmed at least one server teleport (`player_position`). Servers
    /// ignore movement while a teleport is unconfirmed.
    pub fn teleport_confirmed(&self) -> bool {
        self.confirmed_teleport
    }

    /// Everything received so far (login and configuration included).
    pub fn trace(&self) -> &JoinTrace {
        &self.trace
    }

    /// `level_chunk_with_light` packets received so far, in order.
    pub fn chunk_packets(&self) -> impl Iterator<Item = &Captured> {
        let id = plank_protocol::ids_26_3::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        self.trace
            .in_state(plank_protocol::State::Play)
            .filter(move |p| p.id == id)
    }

    /// Ends the session, returning the trace (the connection is dropped).
    pub fn into_trace(self) -> JoinTrace {
        self.trace
    }

    /// Records one play packet and answers it like `TestClient::play`.
    async fn handle(&mut self, id: i32, body: Vec<u8>) -> Result<()> {
        use ids::play::clientbound as cb;
        self.trace.packets.push(Captured {
            state: State::Play,
            id,
            body: body.clone(),
            version: self.client.version(),
        });
        match id {
            cb::KEEP_ALIVE => {
                let keep_alive: i64 = decode_exact(&body)?;
                self.client
                    .send(&play::KeepAliveResponse { id: keep_alive })
                    .await?;
            }
            cb::PLAYER_POSITION => {
                let p: play::PlayerPosition = decode_exact(&body)?;
                self.position = Some(teleported(self.position, &p));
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
            cb::LEVEL_CHUNK_WITH_LIGHT => self.trace.chunks += 1,
            cb::CHUNK_BATCH_FINISHED => {
                self.client
                    .send(&ChunkBatchReceived {
                        desired_chunks_per_tick: 64.0,
                    })
                    .await?;
            }
            cb::RESPAWN => {
                // A new level (or a respawn): the real client loads it afresh and
                // answers with `player_loaded` again once it has started.
                self.player_loaded = false;
                self.load_start_seen = false;
            }
            cb::GAME_EVENT => {
                if body.first() == Some(&play::game_event::LEVEL_CHUNKS_LOAD_START) {
                    self.load_start_seen = true;
                }
            }
            cb::DISCONNECT => {
                bail!("disconnected during play: {}", nbt_text(&body));
            }
            _ => {}
        }
        // Like a vanilla client: "loaded" once the level started loading and the position is
        // known, whichever of the two packets came first; again after each respawn packet.
        if self.load_start_seen && self.confirmed_teleport && !self.player_loaded {
            self.client.send(&PlayerLoaded).await?;
            self.player_loaded = true;
        }
        Ok(())
    }
}

/// The chunk position of a `level_chunk_with_light` (whose body starts with two big-endian
/// `i32`s), read without decoding the rest of the body.
pub fn chunk_pos(packet: &Captured) -> Option<(i32, i32)> {
    let x = packet.body.get(0..4)?.try_into().ok()?;
    let z = packet.body.get(4..8)?.try_into().ok()?;
    Some((i32::from_be_bytes(x), i32::from_be_bytes(z)))
}

/// Whether an error is the client's own read timeout (no packet for 20 s).
fn is_read_timeout(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(<dyn std::error::Error>::is::<tokio::time::error::Elapsed>)
}

/// Renders an NBT text component body for error messages.
fn nbt_text(body: &[u8]) -> String {
    match plank_nbt::from_network_bytes(body) {
        Ok((Some(tag), _)) => format!("{tag:?}"),
        Ok((None, _)) => "<empty>".to_owned(),
        Err(e) => format!("<undecodable: {e}>"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::HashSet;

    use super::*;
    use crate::harness::start_plank;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// Every chunk position received so far.
    fn received(trace: &JoinTrace) -> HashSet<(i32, i32)> {
        trace
            .in_state(State::Play)
            .filter(|p| p.id == ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT)
            .filter_map(chunk_pos)
            .collect()
    }

    #[test]
    fn chunk_pos_reads_the_body_prefix() {
        let mut body = (-3i32).to_be_bytes().to_vec();
        body.extend_from_slice(&20i32.to_be_bytes());
        body.push(7);
        let packet = Captured {
            state: State::Play,
            id: 0,
            body,
            version: plank_data::GameVersion::V26_3,
        };
        assert_eq!(chunk_pos(&packet), Some((-3, 20)));
        let short = Captured {
            state: State::Play,
            id: 0,
            body: vec![0; 7],
            version: plank_data::GameVersion::V26_3,
        };
        assert_eq!(chunk_pos(&short), None);
    }

    #[test]
    fn read_timeouts_are_recognized() {
        let elapsed = runtime().block_on(async {
            tokio::time::timeout(Duration::from_millis(1), std::future::pending::<()>()).await
        });
        let error = anyhow::Result::<()>::Err(elapsed.unwrap_err().into())
            .map_err(|e| e.context("read timed out"))
            .unwrap_err();
        assert!(is_read_timeout(&error));
        assert!(!is_read_timeout(&anyhow::anyhow!(
            "server closed the connection"
        )));
    }

    #[test]
    fn session_stays_online_and_follows_movement() {
        let server = start_plank(Some(256)).unwrap();
        let addr = server.local_addr();
        let result = runtime().block_on(async {
            let mut session = PlaySession::join(addr, "SessionTester", KnownPacks::Echo).await?;
            let spawned = session
                .pump_until(Duration::from_secs(30), &mut |t| t.chunks >= 49)
                .await?;
            anyhow::ensure!(spawned, "only {} chunks at spawn", session.trace().chunks);
            anyhow::ensure!(session.teleport_confirmed(), "spawn teleport not confirmed");
            anyhow::ensure!(!received(session.trace()).contains(&(20, 0)));

            session.walk_to(320.5, -60.0, 0.5).await?;
            let moved = session
                .pump_until(Duration::from_secs(30), &mut |t| {
                    received(t).contains(&(20, 0))
                })
                .await?;
            anyhow::ensure!(moved, "chunk (20, 0) never arrived after moving");
            // Still online: keep-alives keep being answered for a moment.
            session.pump_for(Duration::from_millis(300)).await?;
            Ok(session.into_trace())
        });
        server.shutdown();
        let trace = result.unwrap();
        assert!(trace.chunks > 49);
        assert!(
            trace
                .first(State::Play, ids::play::clientbound::SET_CHUNK_CACHE_CENTER)
                .is_some()
        );
    }
}
