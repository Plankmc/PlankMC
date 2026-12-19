//! The game loop's inbox: one channel that carries adapter messages and storage completions
//! (`Inbound::Io`), so storage results are handled between ticks in arrival order like any
//! other message. The storage side holds only a weak sender, so it never keeps the loop alive.

use std::sync::Arc;

use plank_ports::{IoCompletion, IoCompletionSink};

use crate::Inbound;

/// How many messages may wait in the game loop's inbox before senders wait: the bound that
/// keeps a flooding connection (or a burst of storage completions) from queueing without
/// limit ahead of the game thread. The loop drains it between ticks, so a full inbox only
/// paces its senders for a moment.
pub(crate) const INBOX_CAPACITY: usize = 16_384;

/// The channel into the game loop, created before the storage adapter so the adapter can be
/// handed [`GameInbox::io_sink`] and then passed to [`Server::new`](crate::Server::new)
/// together with the inbox.
#[derive(Debug)]
pub struct GameInbox {
    pub(crate) tx: flume::Sender<Inbound>,
    pub(crate) rx: flume::Receiver<Inbound>,
}

impl GameInbox {
    /// A new, empty inbox.
    pub fn new() -> Self {
        let (tx, rx) = flume::bounded(INBOX_CAPACITY);
        Self { tx, rx }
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
        // The inbox is bounded: when it is full this waits until the game loop drains a
        // slot (it never waits on storage to make progress). When the loop is gone the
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
    fn the_sink_does_not_keep_the_channel_alive() {
        let inbox = GameInbox::new();
        let sink = inbox.io_sink();
        let GameInbox { tx, rx } = inbox;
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
