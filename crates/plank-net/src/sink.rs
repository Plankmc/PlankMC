//! The `ClientSink` handed to the game: a bounded queue drained by the connection's writer.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use plank_ports::{ClientSink, Outbound, SinkClosed};
use plank_protocol::frame::{MAX_FRAME_LEN, MAX_UNCOMPRESSED_LEN, split_packet_id};
use plank_protocol::ids::play::clientbound as cb;
use tokio::sync::oneshot;
use tracing::warn;

/// Maximum messages per connection that are unflushed or queued in the channel before the
/// client is considered too slow: the same bound the queue had when every message was its
/// own queue item.
pub(crate) const QUEUE_CAPACITY: usize = 16_384;

/// Maximum encoded packet bytes of earlier flushes that the writer has not taken before the
/// client is considered too slow and is removed. A healthy client drains the queue
/// concurrently, so the budget never binds for it; it binds when the writer stops taking
/// batches because the socket is not being read. What is sent since the last flush is not
/// counted against it: one tick may carry more than this (a full inventory and an open
/// container), and that is not the client's lateness.
pub(crate) const QUEUE_BYTES_CAPACITY: usize = 16 * 1024 * 1024;

/// The most encoded packet bytes a connection may hold that are not yet written to the
/// socket, the current tick included, so that the memory of a reader that does not read
/// stays bounded.
///
/// The largest join is below it. Window 0 goes twice within one tick, 84 stacks with the off
/// hand: those that fit a frame are at most 84 frames, about 176 MB, and the larger ones are
/// held only up to [`QUEUE_BYTES_LARGE_SLOTS`] (64 MiB), 232 MiB together.
pub(crate) const QUEUE_BYTES_CEILING: usize = 256 * 1024 * 1024;

/// The held bytes past which a slot packet over the frame limit ([`MAX_FRAME_LEN`]) is left
/// out instead of queued. Only packets of a single slot are left out.
const QUEUE_BYTES_LARGE_SLOTS: usize = 64 * 1024 * 1024;

/// The most messages one queue item carries without a flush: a burst is handed over as it
/// grows, so a healthy client never hits [`QUEUE_CAPACITY`] within one tick and its encoding
/// still starts during the tick. The writer writes only on a flush, a close or its own soft
/// limit, so handing over early changes no byte and no order.
pub(crate) const BATCH_MESSAGES: usize = 512;

/// The writer's queue item: the messages handed over together, in order. A batch ends at a
/// flush (or a close), or at [`BATCH_MESSAGES`] during a burst, so the queue's cost (a
/// lock-free send and a possible wake of the writer) is paid once per flush rather than once
/// per packet, while the writer still walks the messages one by one in the same order.
pub(crate) type Batch = Vec<Outbound>;

/// Whether the packet carries the stack of one slot: the menu packets that can be left out.
fn is_slot_packet(packet: &[u8]) -> bool {
    split_packet_id(packet).is_ok_and(|(id, _)| {
        matches!(
            id,
            cb::CONTAINER_SET_SLOT | cb::SET_CURSOR_ITEM | cb::SET_PLAYER_INVENTORY
        )
    })
}

/// Sends outbound messages to a connection's writer task without blocking.
pub(crate) struct QueueSink {
    tx: flume::Sender<Batch>,
    /// The messages since the last flush. `RefCell` because `send` takes `&self`; a
    /// connection's sink is used from one thread at a time (`ClientSink` is `Send`, not
    /// `Sync`).
    queued: RefCell<Vec<Outbound>>,
    /// The encoded packet bytes in `queued` (Flush and Close carry none).
    queued_bytes: RefCell<usize>,
    /// The encoded packet bytes accepted since the last flush.
    tick_bytes: Cell<usize>,
    /// The messages unflushed (in `queued`) or handed to the channel, shared with the writer,
    /// which subtracts a batch when it takes it. The bound is on this sum, so a batch of any
    /// size still counts as its messages.
    pending: Arc<AtomicUsize>,
    /// The packet bytes handed to the channel but not yet taken by the writer, subtracted
    /// by the writer with each batch. Together with `queued_bytes` this is what the reader
    /// is late by.
    pending_bytes: Arc<AtomicUsize>,
    /// The packet bytes handed to the channel and neither written to the socket nor dropped,
    /// subtracted by the writer after each write: a batch it is working on still counts.
    /// Together with `queued_bytes` this is what the connection holds.
    held_bytes: Arc<AtomicUsize>,
    /// Whether a packet over the protocol's limit was already logged.
    warned_oversized: Cell<bool>,
    /// Whether a slot packet left out for [`QUEUE_BYTES_LARGE_SLOTS`] was already logged.
    warned_left_out: Cell<bool>,
    /// Dropped with the sink: what [`QueueSink::removed`] waits for.
    dropping: Option<oneshot::Sender<()>>,
}

impl QueueSink {
    /// The one rule of [`QUEUE_BYTES_LARGE_SLOTS`], for [`ClientSink::send`] and
    /// [`ClientSink::has_room`] alike: whether a slot packet of `len` bytes is queued with
    /// `held` bytes held.
    const fn large_slot_fits(held: usize, len: usize) -> bool {
        len <= MAX_FRAME_LEN || held + len <= QUEUE_BYTES_LARGE_SLOTS
    }

    pub(crate) fn new(
        tx: flume::Sender<Batch>,
        pending: Arc<AtomicUsize>,
        pending_bytes: Arc<AtomicUsize>,
        held_bytes: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            tx,
            queued: RefCell::new(Vec::new()),
            queued_bytes: RefCell::new(0),
            tick_bytes: Cell::new(0),
            pending,
            pending_bytes,
            held_bytes,
            warned_oversized: Cell::new(false),
            warned_left_out: Cell::new(false),
            dropping: None,
        }
    }

    /// Resolves once the sink is dropped: the game removed the player.
    /// What was queued is handed over first. For one caller.
    pub(crate) fn removed(&mut self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.dropping = Some(tx);
        rx
    }

    /// Hands the locally queued messages to the channel, moving both counts with them.
    fn hand_over(&self, queued: &mut Vec<Outbound>, queued_bytes: &mut usize) -> bool {
        let batch = std::mem::take(queued);
        let bytes = std::mem::take(queued_bytes);
        self.pending.fetch_add(batch.len(), Ordering::Relaxed);
        self.pending_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.held_bytes.fetch_add(bytes, Ordering::Relaxed);
        if let Err(err) = self.tx.try_send(batch) {
            let rejected = err.into_inner();
            self.pending.fetch_sub(rejected.len(), Ordering::Relaxed);
            self.pending_bytes.fetch_sub(bytes, Ordering::Relaxed);
            self.held_bytes.fetch_sub(bytes, Ordering::Relaxed);
            return false;
        }
        true
    }
}

impl ClientSink for QueueSink {
    fn has_room(&self, packet_len: usize) -> bool {
        let held = self.held_bytes.load(Ordering::Relaxed) + *self.queued_bytes.borrow();
        Self::large_slot_fits(held, packet_len)
    }

    fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
        // The writer is gone: fail on this packet, as a per-message queue did, instead of
        // only at the next flush.
        if self.tx.is_disconnected() {
            return Err(SinkClosed);
        }
        let mut queued = self.queued.borrow_mut();
        let mut queued_bytes = self.queued_bytes.borrow_mut();
        // The shared count only moves when a batch is handed over or taken, so this is one
        // relaxed load per message and no atomic of its own.
        if self.pending.load(Ordering::Relaxed) + queued.len() >= QUEUE_CAPACITY {
            return Err(SinkClosed);
        }
        // The byte bound counts encoded packets only; Flush and Close carry no bytes and
        // must reach the writer (a kick at the bound still closes cleanly).
        let message_bytes = match &message {
            Outbound::Packet(bytes) => bytes.len(),
            Outbound::Flush | Outbound::Close => 0,
        };
        // A packet no client accepts is left out alone, before it counts: the connection
        // stays. (One that is only too large once compressed is left out by the writer.)
        if message_bytes > MAX_UNCOMPRESSED_LEN {
            if !self.warned_oversized.replace(true) {
                warn!("dropping a packet of {message_bytes} bytes: over the protocol's limit");
            }
            return Ok(());
        }
        if message_bytes > 0 {
            let untaken = self.pending_bytes.load(Ordering::Relaxed) + *queued_bytes;
            // The writer takes batches in order, so what is untaken beyond this tick's bytes
            // is what it has not taken of earlier flushes.
            let earlier = untaken.saturating_sub(self.tick_bytes.get());
            let held = self.held_bytes.load(Ordering::Relaxed) + *queued_bytes;
            if earlier > QUEUE_BYTES_CAPACITY {
                return Err(SinkClosed);
            }
            if matches!(&message, Outbound::Packet(packet) if is_slot_packet(packet))
                && !Self::large_slot_fits(held, message_bytes)
            {
                // The game asks first: this is for what reaches the sink unasked.
                if !self.warned_left_out.replace(true) {
                    warn!("leaving a slot of {message_bytes} bytes out: too much is queued");
                }
                return Ok(());
            }
            if held + message_bytes > QUEUE_BYTES_CEILING {
                return Err(SinkClosed);
            }
        }
        // Flush and Close must reach the writer; a full batch goes early so one big tick
        // keeps the old backlog bound instead of filling it by itself.
        let boundary = matches!(message, Outbound::Flush | Outbound::Close);
        self.tick_bytes.set(if matches!(message, Outbound::Flush) {
            0
        } else {
            self.tick_bytes.get() + message_bytes
        });
        queued.push(message);
        *queued_bytes += message_bytes;
        if (boundary || queued.len() >= BATCH_MESSAGES)
            && !self.hand_over(&mut queued, &mut queued_bytes)
        {
            // The writer is gone (the count cannot fill the channel, see above).
            return Err(SinkClosed);
        }
        Ok(())
    }
}

impl Drop for QueueSink {
    fn drop(&mut self) {
        // What was queued but never flushed still goes, as it did when every packet was its
        // own queue item: the writer drains the queue after the sink is dropped.
        let mut queued = std::mem::take(self.queued.get_mut());
        let mut queued_bytes = *self.queued_bytes.get_mut();
        if !queued.is_empty() {
            let _ = self.hand_over(&mut queued, &mut queued_bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    fn packet(byte: u8) -> Outbound {
        Outbound::Packet(Bytes::from(vec![byte]))
    }

    fn sink() -> (QueueSink, flume::Receiver<Batch>, Arc<AtomicUsize>) {
        let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
        let pending = Arc::new(AtomicUsize::new(0));
        let pending_bytes = Arc::new(AtomicUsize::new(0));
        let held_bytes = Arc::new(AtomicUsize::new(0));
        (
            QueueSink::new(tx, Arc::clone(&pending), pending_bytes, held_bytes),
            rx,
            pending,
        )
    }

    /// What `write_loop` does with a batch: its messages and packet bytes leave the
    /// shared counts.
    fn writer_takes(rx: &flume::Receiver<Batch>, pending: &AtomicUsize) -> Option<Batch> {
        let batch = rx.try_recv().ok()?;
        pending.fetch_sub(batch.len(), Ordering::Relaxed);
        Some(batch)
    }

    #[test]
    fn one_queue_item_per_flush_in_order() {
        let (sink, rx, _pending) = sink();
        sink.send(packet(1)).unwrap();
        sink.send(packet(2)).unwrap();
        // Nothing reaches the writer before a flush.
        assert!(rx.try_recv().is_err());
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            vec![packet(1), packet(2), Outbound::Flush]
        );
        // Close is a boundary too, and the packets before it go first.
        sink.send(packet(3)).unwrap();
        sink.send(Outbound::Close).unwrap();
        assert_eq!(rx.try_recv().unwrap(), vec![packet(3), Outbound::Close]);
    }

    #[test]
    fn every_flush_ends_its_queue_item() {
        let (sink, rx, _pending) = sink();
        sink.send(packet(1)).unwrap();
        sink.send(Outbound::Flush).unwrap();
        sink.send(packet(2)).unwrap();
        sink.send(Outbound::Flush).unwrap();
        // Each flush is its own item, in order: the writer sees the same message sequence it
        // saw when every message was an item.
        assert_eq!(rx.try_recv().unwrap(), vec![packet(1), Outbound::Flush]);
        assert_eq!(rx.try_recv().unwrap(), vec![packet(2), Outbound::Flush]);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_batch_goes_early_at_the_size_cap() {
        let (sink, rx, pending) = sink();
        for _ in 0..BATCH_MESSAGES - 1 {
            sink.send(packet(1)).unwrap();
        }
        // 511 messages stay local.
        assert!(rx.try_recv().is_err());
        assert_eq!(pending.load(Ordering::Relaxed), 0);
        // The 512th hands the batch over, without a flush.
        sink.send(packet(1)).unwrap();
        assert_eq!(rx.try_recv().unwrap().len(), BATCH_MESSAGES);
        assert_eq!(pending.load(Ordering::Relaxed), BATCH_MESSAGES);
        // The next message starts a new batch.
        sink.send(packet(2)).unwrap();
        assert!(rx.try_recv().is_err());
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(rx.try_recv().unwrap(), vec![packet(2), Outbound::Flush]);
    }

    #[test]
    fn a_big_tick_survives_a_writer_that_drains() {
        let (sink, rx, pending) = sink();
        let mut taken: Vec<Outbound> = Vec::new();
        for i in 0..40_000_usize {
            sink.send(packet(u8::try_from(i % 251).unwrap())).unwrap();
            // A writer that keeps up: every handed-over batch is consumed at once.
            if let Some(batch) = writer_takes(&rx, &pending) {
                taken.extend(batch);
            }
        }
        sink.send(Outbound::Flush).unwrap();
        while let Some(batch) = writer_takes(&rx, &pending) {
            taken.extend(batch);
        }
        // Everything arrives, in order, with the single flush at the end.
        assert_eq!(taken.len(), 40_001);
        for (i, message) in taken[..40_000].iter().enumerate() {
            assert_eq!(
                *message,
                packet(u8::try_from(i % 251).unwrap()),
                "message {i}"
            );
        }
        assert_eq!(taken.last(), Some(&Outbound::Flush));
        assert_eq!(taken.iter().filter(|m| **m == Outbound::Flush).count(), 1);
        assert_eq!(pending.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_big_tick_is_dropped_at_the_bound_without_a_writer() {
        let (sink, _rx, pending) = sink();
        let mut sent = 0;
        for i in 0..40_000_usize {
            if sink.send(packet(u8::try_from(i % 251).unwrap())).is_err() {
                break;
            }
            sent += 1;
        }
        // The old per-message bound: 16,384 messages not yet taken by the writer.
        assert_eq!(sent, QUEUE_CAPACITY);
        assert_eq!(pending.load(Ordering::Relaxed), QUEUE_CAPACITY);
    }

    #[test]
    fn the_bound_holds_across_batches() {
        let (sink, rx, pending) = sink();
        // One message per batch: the channel holds them all, up to the same bound.
        for _ in 0..QUEUE_CAPACITY {
            sink.send(Outbound::Flush).unwrap();
        }
        assert_eq!(pending.load(Ordering::Relaxed), QUEUE_CAPACITY);
        assert_eq!(sink.send(Outbound::Flush), Err(SinkClosed));
        // A writer that takes one batch makes room for exactly one more message.
        writer_takes(&rx, &pending).unwrap();
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(sink.send(packet(1)), Err(SinkClosed));
    }

    #[test]
    fn close_fits_at_the_bound_and_closes_it() {
        let (sink, rx, pending) = sink();
        for _ in 0..QUEUE_CAPACITY - 1 {
            sink.send(packet(1)).unwrap();
        }
        // Close is the 16,384th message: it goes out with the 511 packets before it.
        sink.send(Outbound::Close).unwrap();
        let mut last = Vec::new();
        while let Some(batch) = writer_takes(&rx, &pending) {
            last = batch;
        }
        assert_eq!(last.len(), BATCH_MESSAGES);
        assert_eq!(last.last(), Some(&Outbound::Close));
        // The writer has every batch, so the count is back to zero; the sink keeps working.
        assert_eq!(pending.load(Ordering::Relaxed), 0);
        sink.send(packet(2)).unwrap();
    }

    #[test]
    fn the_count_returns_to_zero_when_the_writer_drains() {
        let (sink, rx, pending) = sink();
        for i in 0..3 {
            sink.send(packet(1)).unwrap();
            if i == 1 {
                sink.send(Outbound::Flush).unwrap();
            }
        }
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(pending.load(Ordering::Relaxed), 5);
        while writer_takes(&rx, &pending).is_some() {}
        assert_eq!(pending.load(Ordering::Relaxed), 0);
    }

    const MIB: usize = 1024 * 1024;

    fn sized(len: usize) -> Outbound {
        thread_local! {
            static BUFFER: Bytes = Bytes::from(vec![7u8; 9 * 1024 * 1024]);
        }
        BUFFER.with(|buffer| Outbound::Packet(buffer.slice(..len)))
    }

    fn sink_counting_bytes() -> (
        QueueSink,
        flume::Receiver<Batch>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
    ) {
        let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
        let pending = Arc::new(AtomicUsize::new(0));
        let pending_bytes = Arc::new(AtomicUsize::new(0));
        let held_bytes = Arc::new(AtomicUsize::new(0));
        let sink = QueueSink::new(
            tx,
            Arc::clone(&pending),
            Arc::clone(&pending_bytes),
            Arc::clone(&held_bytes),
        );
        (sink, rx, pending, pending_bytes, held_bytes)
    }

    /// What `write_loop` does when it takes a batch, before writing it: its messages and
    /// bytes are no longer untaken. Returns the batch's packet bytes.
    fn writer_takes_bytes(
        rx: &flume::Receiver<Batch>,
        pending: &AtomicUsize,
        pending_bytes: &AtomicUsize,
    ) -> Option<usize> {
        let batch = writer_takes(rx, pending)?;
        let bytes: usize = batch
            .iter()
            .map(|message| match message {
                Outbound::Packet(bytes) => bytes.len(),
                Outbound::Flush | Outbound::Close => 0,
            })
            .sum();
        pending_bytes.fetch_sub(bytes, Ordering::Relaxed);
        Some(bytes)
    }

    /// The writer takes and writes everything handed over so far.
    fn writer_drains(
        rx: &flume::Receiver<Batch>,
        pending: &AtomicUsize,
        pending_bytes: &AtomicUsize,
        held_bytes: &AtomicUsize,
    ) {
        while let Some(bytes) = writer_takes_bytes(rx, pending, pending_bytes) {
            held_bytes.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    /// A packet of `len` bytes that carries one slot of a menu. Clones share the bytes.
    fn slot(len: usize) -> Bytes {
        let mut bytes = vec![0; len];
        bytes[0] = u8::try_from(cb::CONTAINER_SET_SLOT).expect("a one-byte id");
        Bytes::from(bytes)
    }

    /// The packets of `len` bytes among the batches the writer is handed.
    fn arrived(rx: &flume::Receiver<Batch>, len: usize) -> usize {
        rx.try_iter()
            .flatten()
            .filter(|message| matches!(message, Outbound::Packet(bytes) if bytes.len() == len))
            .count()
    }

    /// The stacks of a join that fit a frame always go, however many large ones share the
    /// tick, before or after them.
    #[test]
    fn stacks_that_fit_a_frame_go_beside_any_number_of_large_ones() {
        let (small, large) = (slot(MAX_FRAME_LEN), slot(5_090_047));
        for large_first in [false, true] {
            let (sink, rx, _pending) = sink();
            let mut loads = [(&small, 84), (&large, 91)];
            if large_first {
                loads.reverse();
            }
            for (packet, count) in loads {
                for _ in 0..count {
                    sink.send(Outbound::Packet(packet.clone())).unwrap();
                }
            }
            sink.send(Outbound::Flush).unwrap();
            assert_eq!(
                arrived(&rx, MAX_FRAME_LEN),
                84,
                "large first: {large_first}"
            );
        }
    }

    /// Large slot packets are held up to 64 MiB and the rest are left out; what follows
    /// still goes.
    #[test]
    fn large_slot_packets_are_held_only_up_to_their_budget() {
        let (sink, rx, pending, pending_bytes, held_bytes) = sink_counting_bytes();
        let large = slot(5_090_047);
        for _ in 0..91 {
            sink.send(Outbound::Packet(large.clone())).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
        let held = held_bytes.load(Ordering::Relaxed);
        assert!(held <= 64 * MIB, "held {held}");
        // The writer takes the tick, so the reader is not late.
        writer_takes_bytes(&rx, &pending, &pending_bytes).unwrap();
        sink.send(packet(1)).unwrap();
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(arrived(&rx, 1), 1);
    }

    #[test]
    fn the_question_for_room_answers_as_the_send_rule_does() {
        let (sink, rx, pending, pending_bytes, _held_bytes) = sink_counting_bytes();
        let large = slot(5_090_047);
        let mut queued = 0;
        for _ in 0..20 {
            let room = sink.has_room(large.len());
            sink.send(Outbound::Packet(large.clone())).unwrap();
            sink.send(Outbound::Flush).unwrap();
            // The writer takes each tick, so the reader is not late, and writes nothing.
            let taken = writer_takes_bytes(&rx, &pending, &pending_bytes).unwrap();
            assert_eq!(room, taken == large.len(), "after {queued}");
            queued += usize::from(room);
        }
        assert!(queued < 20);
        assert!(sink.has_room(MAX_FRAME_LEN));
    }

    #[test]
    fn one_large_slot_packet_on_an_empty_queue_arrives() {
        let (sink, rx, _pending) = sink();
        sink.send(Outbound::Packet(slot(MAX_UNCOMPRESSED_LEN)))
            .unwrap();
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(arrived(&rx, MAX_UNCOMPRESSED_LEN), 1);
    }

    /// A chunk can be as large as a box of books and must not be missing: only slot packets
    /// are left out.
    #[test]
    fn a_large_packet_that_is_no_slot_is_not_left_out() {
        let (sink, rx, _pending) = sink();
        for _ in 0..20 {
            sink.send(sized(5_090_047)).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(arrived(&rx, 5_090_047), 20);
    }

    /// The bound counts bytes as well as messages: a client that stops reading is refused,
    /// however few messages the bytes are. Within one tick only the ceiling binds, exactly;
    /// Flush and Close carry no bytes and still go.
    #[test]
    fn a_slow_reader_is_bounded_by_bytes_not_only_by_messages() {
        let (sink, _rx, _pending) = sink();
        let mut sent = 0;
        while sink.send(sized(MIB)).is_ok() {
            sent += 1;
        }
        assert_eq!(sent * MIB, QUEUE_BYTES_CEILING);
        assert!(sink.send(Outbound::Flush).is_ok());
        assert!(sink.send(Outbound::Close).is_ok());
    }

    /// After a flush a reader is refused exactly when more than the budget of earlier
    /// flushes is untaken.
    #[test]
    fn what_earlier_flushes_left_untaken_is_bounded_exactly() {
        let (sink, _rx, _pending) = sink();
        for _ in 0..QUEUE_BYTES_CAPACITY / MIB {
            sink.send(sized(MIB)).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
        // Exactly the budget is untaken: the next tick still goes, however large.
        sink.send(sized(1)).unwrap();
        for _ in 0..2 * QUEUE_BYTES_CAPACITY / MIB {
            sink.send(sized(MIB)).unwrap();
        }
        let (sink, _rx, _pending) = self::sink();
        for _ in 0..QUEUE_BYTES_CAPACITY / MIB {
            sink.send(sized(MIB)).unwrap();
        }
        sink.send(sized(1)).unwrap();
        sink.send(Outbound::Flush).unwrap();
        // One byte more than the budget.
        assert_eq!(sink.send(sized(1)), Err(SinkClosed));
        assert!(sink.send(Outbound::Flush).is_ok());
    }

    /// A reader that takes each tick before the next but one is never refused by a large
    /// tick; one that stops is refused at the next tick that has something to send.
    #[test]
    fn a_steady_reader_takes_large_ticks_and_a_stopped_one_is_refused() {
        let (sink, rx, pending, pending_bytes, held_bytes) = sink_counting_bytes();
        for _ in 0..5 {
            for _ in 0..40 {
                sink.send(sized(MIB)).unwrap();
            }
            sink.send(Outbound::Flush).unwrap();
            // The reader has the large tick before the next one.
            writer_drains(&rx, &pending, &pending_bytes, &held_bytes);
            sink.send(sized(1)).unwrap();
            sink.send(Outbound::Flush).unwrap();
        }
        for _ in 0..20 {
            sink.send(sized(MIB)).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(sink.send(sized(1)), Err(SinkClosed));
    }

    /// The most stacks a menu sends in a tick, all large, refuse nobody.
    #[test]
    fn the_largest_menu_of_a_tick_fits_below_the_ceiling() {
        let (sink, _rx, _pending) = sink();
        let large = slot(5_090_047);
        for _ in 0..=54 + 36 {
            sink.send(Outbound::Packet(large.clone())).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
    }

    /// The join of a player who carries 41 shulker boxes full of books (window 0 is sent
    /// twice, each time the boxes and the off hand again) is accepted, the large ones past
    /// the budget left out, and the reader is not refused while the writer is busy with it.
    #[test]
    fn the_join_of_an_inventory_of_books_fits_and_the_reader_stays() {
        let (sink, rx, pending, pending_bytes, _held_bytes) = sink_counting_bytes();
        let shulker = slot(5_090_047);
        for _ in 0..2 * 42 {
            sink.send(Outbound::Packet(shulker.clone())).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
        // The writer has the batch and is writing it.
        writer_takes_bytes(&rx, &pending, &pending_bytes).unwrap();
        for _ in 0..100 {
            sink.send(sized(1024)).unwrap();
            sink.send(Outbound::Flush).unwrap();
            writer_takes_bytes(&rx, &pending, &pending_bytes).unwrap();
        }
    }

    /// A packet over the protocol's limit is left out alone and counts for nothing.
    #[test]
    fn a_packet_over_the_limit_is_left_out_and_the_connection_stays() {
        let (sink, rx, _pending) = sink();
        for _ in 0..100 {
            sink.send(sized(MAX_UNCOMPRESSED_LEN + 1)).unwrap();
        }
        sink.send(packet(1)).unwrap();
        sink.send(Outbound::Flush).unwrap();
        assert_eq!(rx.try_recv().unwrap(), vec![packet(1), Outbound::Flush]);
    }

    #[test]
    fn a_send_after_the_writer_is_gone_fails_at_once() {
        let (sink, rx, _pending) = sink();
        drop(rx);
        assert_eq!(sink.send(packet(1)), Err(SinkClosed));
    }

    #[test]
    fn a_dropped_sink_hands_over_what_was_queued() {
        let (sink, rx, pending) = sink();
        sink.send(packet(1)).unwrap();
        drop(sink);
        assert_eq!(pending.load(Ordering::Relaxed), 1);
        assert_eq!(writer_takes(&rx, &pending).unwrap(), vec![packet(1)]);
        assert_eq!(pending.load(Ordering::Relaxed), 0);
    }
}
