//! `edit_book`: the pages and title typed in a book and quill.
//!
//! Only the hotbar (0..=8) and the off hand (40) are accepted; another slot changes nothing.
//! Like Paper's book event (`CraftEventFactory.handleEditBookEvent`), the stack is changed
//! only when it IS a `minecraft:writable_book` and still carries `writable_book_content`:
//! another item that merely carries the components stays as it was. Without a title the
//! pages replace `writable_book_content`; with one the book is signed: the item becomes a
//! written book with the same count and other components, without `writable_book_content`
//! and with `written_book_content` (title, author = the player's plain name, generation 0,
//! the pages as literal texts, resolved). The changed slot goes out with the player's
//! inventory menu broadcast.
//!
//! Paper's two checks run before anything else, in this order: the size of the pages
//! (UTF-8 bytes against an allowance that starts at `max-page-size` and grows with each
//! page's UTF-16 length, weighted by `max-page-size` and `total-multiplier`, and shrinks by
//! a page's multi-byte characters when it has more than one) kicks with "Book too large!";
//! an edit less than 20 ticks after the last one (or after the join) kicks with "Book
//! edited too quickly!" and passes the delay on, also for a wrong slot.

use std::sync::Arc;

use plank_game::inventory::player::SLOT_OFFHAND;
use plank_game::menu::MenuOutput;
use plank_items::components::book::{Filterable, WritableBookContent, WrittenBookContent};
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::EditBook;
use plank_types::TextComponent;
use plank_types::log_text;
use tracing::warn;

use super::super::ServerState;
use super::super::containers;
use super::super::inventory::deliver_now;

/// `minecraft:writable_book`.
const WRITABLE_BOOK: &str = "minecraft:writable_book";
/// `minecraft:written_book`.
const WRITTEN_BOOK: &str = "minecraft:written_book";
/// Paper's `item-validation.book-size.max-page-size` (default 2560).
const MAX_BOOK_PAGE_SIZE: i32 = 2560;
/// Paper's `item-validation.book-size.total-multiplier` (default 0.98).
const BOOK_TOTAL_MULTIPLIER: f64 = 0.98;
/// The kick text of the size check (a literal in Paper).
const BOOK_TOO_LARGE_KICK: &str = "Book too large!";
/// The kick text of the speed check (a literal in `CraftBukkit`).
const BOOK_EDITED_TOO_QUICKLY_KICK: &str = "Book edited too quickly!";
/// `CraftBukkit`'s minimum delay between two accepted edits, in ticks.
const BOOK_EDIT_DELAY: u64 = 20;

impl ServerState {
    /// `handleEditBook`; see the module documentation.
    pub(in crate::game) fn handle_edit_book(
        &mut self,
        connection: ConnectionId,
        packet: &EditBook,
    ) {
        let tick = self.tick_count;
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        // Paper's book size check, before everything else.
        let (total, allowed) = book_size(&packet.pages);
        if total > allowed {
            warn!(
                "{} tried to send a book too large. Book size: {total} - Allowed: {allowed} - Pages: {}",
                log_text(player.name()),
                packet.pages.len()
            );
            player.kick(TextComponent::text(BOOK_TOO_LARGE_KICK));
            return;
        }
        // CraftBukkit's book edit rate limit; the tick is kept even for a wrong slot.
        if player.book_tick().saturating_add(BOOK_EDIT_DELAY) > tick {
            player.kick(TextComponent::text(BOOK_EDITED_TOO_QUICKLY_KICK));
            return;
        }
        player.set_book_tick(tick);
        let Ok(slot) = usize::try_from(packet.slot.0) else {
            return;
        };
        if slot >= 9 && slot != SLOT_OFFHAND {
            return;
        }
        let author = player.name().to_owned();
        let mut out = MenuOutput::default();
        containers::with_menus(self, connection, |menus, items, _external, _valid| {
            let Some(stack) = items.stack(slot) else {
                return;
            };
            let Some(edited) =
                edited_stack(&stack, &packet.pages, packet.title.as_deref(), &author)
            else {
                return;
            };
            items.set_stack(slot, edited);
            menus.broadcast_inventory_changes(items, &mut out);
        });
        // The held stack changed: the trackers see the new equipment (the next tracker pass
        // in vanilla), and the attribute modifiers of the old and new stacks swap.
        self.detect_equipment_updates(connection);
        deliver_now(self, connection, out);
    }
}

/// Paper's size check: the UTF-8 bytes of the pages against the allowance described in the
/// module documentation. Returns `(total, allowed)`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "Paper adds a double to a long (the sum is cut) and the book values are small"
)]
fn book_size(pages: &[String]) -> (i64, i64) {
    let mut total: i64 = 0;
    let mut allowed: i64 = i64::from(MAX_BOOK_PAGE_SIZE);
    for page in pages {
        // `page.getBytes(UTF_8).length` and `page.length()` (UTF-16 units).
        let bytes = page.len();
        let length = page.encode_utf16().count();
        total += i64::try_from(bytes).unwrap_or(i64::MAX);
        // Counted only when the page has multi-byte characters at all, as in Paper.
        let multi_byte = if bytes == length {
            0
        } else {
            page.encode_utf16().filter(|unit| *unit > 127).count()
        };
        // `byteAllowed += maxBookPageSize * clamp(length / 255, 0.1, 1) * multiplier`
        let ratio = length as f64 / 255.0;
        let grow = f64::from(MAX_BOOK_PAGE_SIZE) * ratio.clamp(0.1, 1.0) * BOOK_TOTAL_MULTIPLIER;
        allowed = (allowed as f64 + grow) as i64;
        if multi_byte > 1 {
            allowed -= i64::try_from(multi_byte).unwrap_or(i64::MAX);
        }
    }
    (total, allowed)
}

/// Whether Paper kicks the sender of these pages.
#[cfg(test)]
fn book_too_large(pages: &[String]) -> bool {
    let (total, allowed) = book_size(pages);
    total > allowed
}

/// The stack after the edit, or `None` when the item is not a book and quill with writable
/// content (Paper's book event leaves it alone; the source also checks the component before
/// changing anything).
fn edited_stack(
    stack: &ItemStack,
    pages: &[String],
    title: Option<&str>,
    author: &str,
) -> Option<ItemStack> {
    if stack.item().name() != WRITABLE_BOOK || !stack.has(ComponentType::WRITABLE_BOOK_CONTENT) {
        return None;
    }
    match title {
        None => {
            let mut stack = stack.clone();
            let pages = pages
                .iter()
                .map(|page| Filterable::pass_through(page.clone()))
                .collect();
            stack.set(
                ComponentType::WRITABLE_BOOK_CONTENT,
                ComponentValue::WritableBook(Arc::new(WritableBookContent { pages })),
            );
            Some(stack)
        }
        Some(title) => {
            let item = ItemId::from_name(WRITTEN_BOOK)?;
            let mut written = ItemStack::new(item, stack.count(), stack.patch().clone());
            written.remove(ComponentType::WRITABLE_BOOK_CONTENT);
            written.set(
                ComponentType::WRITTEN_BOOK_CONTENT,
                ComponentValue::WrittenBook(Arc::new(WrittenBookContent {
                    title: Filterable::pass_through(title.to_owned()),
                    author: author.to_owned(),
                    generation: 0,
                    pages: pages
                        .iter()
                        .map(|page| Filterable::pass_through(Text::literal(page.clone())))
                        .collect(),
                    resolved: true,
                })),
            );
            Some(written)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use bytes::Bytes;
    use plank_items::ItemStack;
    use plank_items::components::book::{Filterable, WritableBookContent};
    use plank_items::components::text::Text;
    use plank_items::components::{ComponentType, ComponentValue};
    use plank_ports::testing::MemoryStorage;
    use plank_ports::{ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
    use plank_protocol::Decode;
    use plank_protocol::ids::play::clientbound as ids;
    use plank_protocol::packets::play;
    use plank_protocol::types::VarInt;
    use plank_types::{BlockPos, Difficulty, GameProfile, TextComponent};

    use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
    use super::super::super::{Inbound, ServerState};
    use super::{book_size, book_too_large};

    fn world_info() -> WorldInfo {
        WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        )
    }

    fn join(
        state: &mut ServerState,
        storage: &MemoryStorage,
        channel: &Channel,
        connection: ConnectionId,
        name: &str,
    ) -> Recorder {
        let recorder = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(name),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(recorder.clone()),
            }),
            Instant::now(),
        );
        pump(state, storage, channel);
        state.handle(
            Inbound::Packet {
                connection,
                packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
            },
            Instant::now(),
        );
        state.tick(Instant::now());
        pump(state, storage, channel);
        state.tick(Instant::now());
        recorder
    }

    /// A settled player with `stack` in the first hotbar slot; the recorder cleared.
    fn setup(stack: ItemStack) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
        plank_mojang::testing::install_registries().expect("official server jar");
        let (mut state, storage, channel, recorder) = setup_early(stack);
        // Paper's book delay starts at the join tick: let it pass before the first edit.
        ticks(&mut state, &storage, &channel, 20);
        recorder.0.lock().unwrap().clear();
        (state, storage, channel, recorder)
    }

    /// Like [`setup`], but right after the join (an edit now is too quick).
    fn setup_early(stack: ItemStack) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
        plank_mojang::testing::install_registries().expect("official server jar");
        let (mut state, storage, channel) =
            state_full(1, |_| {}, world_info(), |_| {}, test_ports());
        let recorder = join(&mut state, &storage, &channel, 1, "Writer");
        state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(0, stack);
        for _ in 0..3 {
            state.tick(Instant::now());
            pump(&mut state, &storage, &channel);
        }
        recorder.0.lock().unwrap().clear();
        (state, storage, channel, recorder)
    }

    /// Runs `n` ticks of the game loop.
    fn ticks(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel, n: usize) {
        for _ in 0..n {
            state.tick(Instant::now());
            pump(state, storage, channel);
        }
    }

    fn stack_of(item: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(plank_items::ItemId::from_name(item).unwrap(), count)
    }

    fn edit_book(state: &mut ServerState, slot: i32, pages: &[&str], title: Option<&str>) {
        let pages: Vec<String> = pages.iter().map(|page| (*page).to_owned()).collect();
        edit_book_pages(state, slot, &pages, title);
    }

    fn edit_book_pages(state: &mut ServerState, slot: i32, pages: &[String], title: Option<&str>) {
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::EditBook(play::EditBook {
                    slot: VarInt(slot),
                    pages: pages.to_vec(),
                    title: title.map(str::to_owned),
                }),
            },
            Instant::now(),
        );
    }

    fn packets(recorder: &Recorder) -> Vec<(i32, Bytes)> {
        recorder
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    Some((id, Bytes::copy_from_slice(body)))
                }
                _ => None,
            })
            .collect()
    }

    /// The window-0 slots sent so far (the menu id, state id and slot of each `set_slot`;
    /// the stack is not decoded, it needs a component reader).
    fn set_slots(recorder: &Recorder) -> Vec<i16> {
        packets(recorder)
            .into_iter()
            .filter(|(id, _)| *id == ids::CONTAINER_SET_SLOT)
            .map(|(_, body)| {
                let mut body: &[u8] = &body;
                VarInt::decode(&mut body).unwrap();
                VarInt::decode(&mut body).unwrap();
                i16::from_be_bytes([body[0], body[1]])
            })
            .collect()
    }

    fn slot_stack(state: &ServerState, slot: usize) -> ItemStack {
        state.players[&1].inventory().items.stack(slot).unwrap()
    }

    /// Whether the player was sent a disconnect with exactly this text.
    fn kicked_with(recorder: &Recorder, reason: &str) -> bool {
        packets(recorder).iter().any(|(id, body)| {
            if *id != ids::DISCONNECT {
                return false;
            }
            let mut body: &[u8] = body;
            play::Disconnect::decode(&mut body)
                .is_ok_and(|packet| packet.reason == TextComponent::text(reason))
        })
    }

    fn writable_pages(stack: &ItemStack) -> Vec<Filterable<String>> {
        match stack.get(ComponentType::WRITABLE_BOOK_CONTENT) {
            Some(ComponentValue::WritableBook(content)) => content.pages.clone(),
            other => panic!("expected writable book content, got {other:?}"),
        }
    }

    fn written(stack: &ItemStack) -> &plank_items::components::book::WrittenBookContent {
        match stack.get(ComponentType::WRITTEN_BOOK_CONTENT) {
            Some(ComponentValue::WrittenBook(content)) => content,
            other => panic!("expected written book content, got {other:?}"),
        }
    }

    #[test]
    fn write_replaces_the_pages_and_sends_the_slot() {
        let (mut state, storage, channel, recorder) = setup(stack_of("minecraft:writable_book", 1));
        edit_book(&mut state, 0, &["first", "second"], None);
        pump(&mut state, &storage, &channel);

        let stack = slot_stack(&state, 0);
        assert_eq!(stack.item().name(), "minecraft:writable_book");
        assert_eq!(
            writable_pages(&stack),
            vec![
                Filterable::pass_through("first".to_owned()),
                Filterable::pass_through("second".to_owned()),
            ]
        );
        assert_eq!(set_slots(&recorder), vec![36]);
    }

    #[test]
    fn sign_makes_a_written_book() {
        let (mut state, storage, channel, _recorder) =
            setup(stack_of("minecraft:writable_book", 1));
        edit_book(&mut state, 0, &["page"], Some("Title"));
        pump(&mut state, &storage, &channel);

        let stack = slot_stack(&state, 0);
        assert_eq!(stack.item().name(), "minecraft:written_book");
        assert!(!stack.has(ComponentType::WRITABLE_BOOK_CONTENT));
        let content = written(&stack);
        assert_eq!(content.title, Filterable::pass_through("Title".to_owned()));
        assert_eq!(content.author, "Writer");
        assert_eq!(content.generation, 0);
        assert!(content.resolved);
        assert_eq!(
            content.pages,
            vec![Filterable::pass_through(Text::literal("page"))]
        );
    }

    #[test]
    fn write_then_sign_keeps_the_latest_pages() {
        let (mut state, storage, channel, _recorder) =
            setup(stack_of("minecraft:writable_book", 1));
        edit_book(&mut state, 0, &["draft"], None);
        pump(&mut state, &storage, &channel);
        assert_eq!(
            writable_pages(&slot_stack(&state, 0)),
            vec![Filterable::pass_through("draft".to_owned())]
        );
        ticks(&mut state, &storage, &channel, 20);
        edit_book(&mut state, 0, &["final"], Some("Signed"));
        pump(&mut state, &storage, &channel);

        let stack = slot_stack(&state, 0);
        assert_eq!(stack.item().name(), "minecraft:written_book");
        assert_eq!(
            written(&stack).pages,
            vec![Filterable::pass_through(Text::literal("final"))]
        );
    }

    #[test]
    fn offhand_is_edited_and_sent_as_slot_45() {
        let (mut state, storage, channel, recorder) = setup(stack_of("minecraft:writable_book", 1));
        state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(40, stack_of("minecraft:writable_book", 1));
        edit_book(&mut state, 40, &["off"], None);
        pump(&mut state, &storage, &channel);

        assert_eq!(
            writable_pages(&slot_stack(&state, 40)),
            vec![Filterable::pass_through("off".to_owned())]
        );
        assert_eq!(set_slots(&recorder), vec![45]);
    }

    #[test]
    fn other_slots_are_ignored() {
        let (mut state, storage, channel, recorder) = setup(stack_of("minecraft:writable_book", 1));
        for slot in [9, 41] {
            state
                .players
                .get_mut(&1)
                .unwrap()
                .inventory_mut()
                .items
                .set_stack(slot, stack_of("minecraft:writable_book", 1));
        }
        let before = [slot_stack(&state, 9), slot_stack(&state, 41)];
        // Let the inventory broadcast the new stacks before the edits under test.
        ticks(&mut state, &storage, &channel, 1);
        recorder.0.lock().unwrap().clear();
        edit_book(&mut state, 9, &["a"], None);
        ticks(&mut state, &storage, &channel, 20);
        edit_book(&mut state, 41, &["b"], Some("T"));
        pump(&mut state, &storage, &channel);

        assert_eq!([slot_stack(&state, 9), slot_stack(&state, 41)], before);
        assert!(set_slots(&recorder).is_empty());
    }

    #[test]
    fn writable_book_without_the_component_is_unchanged() {
        let mut book = stack_of("minecraft:writable_book", 1);
        book.remove(ComponentType::WRITABLE_BOOK_CONTENT);
        assert!(!book.has(ComponentType::WRITABLE_BOOK_CONTENT));
        let (mut state, storage, channel, recorder) = setup(book.clone());
        edit_book(&mut state, 0, &["new"], None);
        ticks(&mut state, &storage, &channel, 20);
        edit_book(&mut state, 0, &["new"], Some("T"));
        pump(&mut state, &storage, &channel);

        assert_eq!(slot_stack(&state, 0), book);
        assert!(set_slots(&recorder).is_empty());
    }

    #[test]
    fn another_item_with_the_component_is_unchanged() {
        let mut book = stack_of("minecraft:written_book", 1);
        book.set(
            ComponentType::WRITABLE_BOOK_CONTENT,
            ComponentValue::WritableBook(Arc::new(WritableBookContent {
                pages: vec![Filterable::pass_through("old".to_owned())],
            })),
        );
        let (mut state, storage, channel, recorder) = setup(book.clone());
        edit_book(&mut state, 0, &["new"], None);
        ticks(&mut state, &storage, &channel, 20);
        edit_book(&mut state, 0, &["new"], Some("T"));
        pump(&mut state, &storage, &channel);

        assert_eq!(slot_stack(&state, 0), book);
        assert!(set_slots(&recorder).is_empty());
    }

    #[test]
    fn custom_name_and_count_are_kept_when_signing() {
        let mut book = stack_of("minecraft:writable_book", 1);
        book.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(Text::literal("Mine"))),
        );
        book.set_count(2);
        let (mut state, storage, channel, _recorder) = setup(book);
        edit_book(&mut state, 0, &["page"], Some("Title"));
        pump(&mut state, &storage, &channel);

        let stack = slot_stack(&state, 0);
        assert_eq!(stack.item().name(), "minecraft:written_book");
        assert_eq!(stack.count(), 2);
        assert_eq!(
            stack.get(ComponentType::CUSTOM_NAME),
            Some(&ComponentValue::Text(Arc::new(Text::literal("Mine"))))
        );
    }

    #[test]
    fn a_signed_book_survives_the_save_and_the_next_load() {
        let (mut state, storage, channel, _recorder) =
            setup(stack_of("minecraft:writable_book", 1));
        edit_book(&mut state, 0, &["saved page"], Some("Saved Title"));
        pump(&mut state, &storage, &channel);
        let signed = slot_stack(&state, 0);
        assert_eq!(signed.item().name(), "minecraft:written_book");

        // Quitting saves through storage; the rejoin's load is served after that save.
        state.handle(Inbound::Leave { connection: 1 }, Instant::now());
        join(&mut state, &storage, &channel, 2, "Writer");

        let loaded = state.players[&2].inventory().items.stack(0).unwrap();
        assert_eq!(loaded, signed);
    }

    #[test]
    fn ascii_book_is_allowed() {
        // The largest book the packet allows: 100 pages of 1024 ASCII characters. Each page
        // adds 2560 * 1 * 0.98 = 2508.8, cut to 2508: allowed 2560 + 100 * 2508 = 253360.
        let pages = vec!["a".repeat(1024); 100];
        assert_eq!(book_size(&pages), (102_400, 253_360));
        assert!(!book_too_large(&pages));
    }

    #[test]
    fn multi_byte_book_just_under_and_just_over() {
        // 1024 two-byte characters: 2048 bytes, length 1024, 1024 penalised. Each page adds
        // 2508.8 (cut) minus 1024: 1484 after the first, from 2560 + 2508 - 1024 = 4044.
        let under = vec!["é".repeat(1024); 4];
        assert_eq!(book_size(&under), (8192, 8496));
        assert!(!book_too_large(&under));
        let over = vec!["é".repeat(1024); 5];
        assert_eq!(book_size(&over), (10240, 9980));
        assert!(book_too_large(&over));
    }

    #[test]
    fn one_multi_byte_character_is_not_penalised() {
        // A one-unit page grows the allowance by 2560 * 0.1 * 0.98 = 250.88, cut to 250.
        assert_eq!(book_size(&["a".to_owned()]), (1, 2810));
        assert_eq!(book_size(&["é".to_owned()]), (2, 2810));
        // Two penalised characters drop it by two.
        assert_eq!(book_size(&["éé".to_owned()]), (4, 2808));
    }

    #[test]
    fn too_large_book_kicks_before_the_speed_check() {
        let (mut state, _storage, _channel, recorder) =
            setup_early(stack_of("minecraft:writable_book", 1));
        let pages = vec!["é".repeat(1024); 5];
        edit_book_pages(&mut state, 0, &pages, None);
        assert!(kicked_with(&recorder, "Book too large!"));
        assert!(!kicked_with(&recorder, "Book edited too quickly!"));
    }

    #[test]
    fn edit_right_after_the_join_is_too_quick() {
        let (mut state, _storage, _channel, recorder) =
            setup_early(stack_of("minecraft:writable_book", 1));
        edit_book(&mut state, 0, &["a"], None);
        assert!(kicked_with(&recorder, "Book edited too quickly!"));
    }

    #[test]
    fn edits_19_ticks_apart_kick_and_20_do_not() {
        for (gap, kicked) in [(19, true), (20, false)] {
            let (mut state, storage, channel, recorder) =
                setup(stack_of("minecraft:writable_book", 1));
            edit_book(&mut state, 0, &["a"], None);
            assert!(
                !kicked_with(&recorder, "Book edited too quickly!"),
                "the first edit is not rate-limited (gap {gap})"
            );
            ticks(&mut state, &storage, &channel, gap);
            edit_book(&mut state, 0, &["b"], None);
            assert_eq!(
                kicked_with(&recorder, "Book edited too quickly!"),
                kicked,
                "gap {gap}"
            );
            if !kicked {
                assert_eq!(
                    writable_pages(&slot_stack(&state, 0)),
                    vec![Filterable::pass_through("b".to_owned())]
                );
            }
        }
    }
}
