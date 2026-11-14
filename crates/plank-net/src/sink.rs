//! The `ClientSink` handed to the game: a bounded queue drained by the connection's writer.

use plank_ports::{ClientSink, Outbound, SinkClosed};

/// Maximum queued messages per connection before the client is considered too slow.
pub(crate) const QUEUE_CAPACITY: usize = 16_384;

/// Sends outbound messages to a connection's writer task without blocking.
pub(crate) struct QueueSink(pub flume::Sender<Outbound>);

impl ClientSink for QueueSink {
    fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
        self.0.try_send(message).map_err(|_| SinkClosed)
    }
}
