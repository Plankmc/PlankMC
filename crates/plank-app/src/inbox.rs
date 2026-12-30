//! The game loop's inbox: one channel that carries adapter messages and storage completions
//! (`Inbound::Io`), so storage results are handled between ticks in arrival order like any
//! other message. The storage side holds only a weak sender, so it never keeps the loop alive.
//!
//! The channel itself is unbounded, so storage completions, console and RCON lines, the
//! shutdown message and anything the game thread itself completes inline never wait on it.
//! Only network-originated messages (play packets and joins) are bounded, by credits: a
//! sender takes a credit before queueing one and the loop hands it back as it receives the
//! message, so at most [`NETWORK_CREDITS`] network messages can be waiting ahead of the
//! game thread.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use plank_ports::{IoCompletion, IoCompletionSink, PacketHold};

use crate::Inbound;

/// How many network-originated messages (packets and joins) may wait in the game loop's
/// inbox at once.
pub(crate) const NETWORK_CREDITS: usize = 4096;

/// The [`PacketHold`]s of the network packets waiting in the inbox, in the order the packets
/// were queued: one entry per [`Inbound::Packet`] a frontend sends.
#[derive(Debug, Default)]
pub(crate) struct PacketHolds(Mutex<VecDeque<Option<PacketHold>>>);

impl PacketHolds {
    /// Runs `send`, which queues one packet, and records `hold` for it when it succeeds. The
    /// lock is held across both, so entries stay in the queue's order.
    pub(crate) fn queue<E>(
        &self,
        hold: &mut Option<PacketHold>,
        send: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let mut holds = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        send()?;
        holds.push_back(hold.take());
        Ok(())
    }

    /// Drops the oldest entry: the game loop has received its packet.
    pub(crate) fn release_one(&self) {
        let hold = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        drop(hold);
    }
}

/// The channel into the game loop, created before the storage adapter so the adapter can be
/// handed [`GameInbox::io_sink`] and then passed to [`Server::new`](crate::Server::new)
/// together with the inbox.
#[derive(Debug)]
pub struct GameInbox {
    pub(crate) tx: flume::Sender<Inbound>,
    pub(crate) rx: flume::Receiver<Inbound>,
    /// Network credits to take before queueing a packet or a join (the frontend side).
    pub(crate) credit_rx: flume::Receiver<()>,
    /// Hands a credit back; held by the game loop, which returns one per network
    /// message it receives.
    pub(crate) credit_tx: flume::Sender<()>,
}

impl GameInbox {
    /// A new, empty inbox with a full set of network credits.
    pub fn new() -> Self {
        let (tx, rx) = flume::unbounded();
        let (credit_tx, credit_rx) = flume::bounded(NETWORK_CREDITS);
        for _ in 0..NETWORK_CREDITS {
            // The channel holds exactly this many, so filling it cannot block.
            let _ = credit_tx.send(());
        }
        Self {
            tx,
            rx,
            credit_rx,
            credit_tx,
        }
    }

    /// The completion sink for the storage adapter.
    ///
    /// It holds a **weak** sender: storage threads outlive nothing they should not, and when
    /// the server and every frontend are dropped the loop still sees its channel disconnect
    /// and stops (storage must not keep the game alive).
    pub fn io_sink(&self) -> Arc<dyn IoCompletionSink> {
        Arc::new(IoInbox(self.tx.downgrade()))
    }
}

impl Default for GameInbox {
    fn default() -> Self {
        Self::new()
    }
}

/// Pushes completions into the game loop's inbox as [`Inbound::Io`].
struct IoInbox(flume::WeakSender<Inbound>);

impl IoCompletionSink for IoInbox {
    fn complete(&self, completion: IoCompletion) {
        // The channel is unbounded and storage completions take no network credit, so
        // this never waits (the game thread itself completes inline when a worker is
        // gone, and it must never block on its own inbox). When the loop is gone the
        // completion has nobody to act on it and is dropped.
        if let Some(tx) = self.0.upgrade() {
            let _ = tx.send(Inbound::Io(completion));
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_ports::{ChunkKey, ChunkLoadResult};
    use plank_types::ChunkPos;

    use super::*;

    #[test]
    fn completions_arrive_as_inbound_io() {
        let inbox = GameInbox::new();
        let sink = inbox.io_sink();
        let key = ChunkKey::overworld(ChunkPos::new(1, 2));
        sink.complete(IoCompletion::ChunkLoaded {
            key,
            result: ChunkLoadResult::Missing,
            entities: plank_ports::EntityLoadResult::Missing,
            poi: plank_ports::PoiLoadResult::Missing,
        });
        match inbox.rx.try_recv() {
            Ok(Inbound::Io(IoCompletion::ChunkLoaded { key: k, result, .. })) => {
                assert_eq!(k, key);
                assert_eq!(result, ChunkLoadResult::Missing);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn storage_completions_never_wait_behind_network_packets() {
        // Fill every network credit with packets, the way the frontend sends them. A
        // completion handed over now (the game thread does this inline when a storage
        // worker is gone) must still go straight through: storage work never waits on
        // the network bound.
        use plank_protocol::packets::play::{Punch, Serverbound};

        let inbox = GameInbox::new();
        let sink = inbox.io_sink();
        for _ in 0..NETWORK_CREDITS {
            inbox.credit_rx.recv().expect("network credit");
            inbox
                .tx
                .send(Inbound::Packet {
                    connection: 1,
                    packet: Serverbound::Punch(Punch),
                })
                .expect("queue packet");
        }
        sink.complete(IoCompletion::Flushed { token: 9 });
        for _ in 0..NETWORK_CREDITS {
            assert!(matches!(inbox.rx.recv(), Ok(Inbound::Packet { .. })));
        }
        assert!(matches!(
            inbox.rx.recv(),
            Ok(Inbound::Io(IoCompletion::Flushed { token: 9 }))
        ));
    }

    #[test]
    fn the_sink_does_not_keep_the_channel_alive() {
        let inbox = GameInbox::new();
        let sink = inbox.io_sink();
        let GameInbox { tx, rx, .. } = inbox;
        drop(tx);
        // Only the weak sender is left: the receiver sees a disconnected channel.
        assert!(matches!(
            rx.try_recv(),
            Err(flume::TryRecvError::Disconnected)
        ));
        // Completing afterwards is a silent no-op.
        sink.complete(IoCompletion::Flushed { token: 1 });
        assert!(rx.is_empty());
    }
}
