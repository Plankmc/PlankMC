//! `edit_book`: the pages and title typed in a book and quill.
//!
//! Only the hotbar (0..=8) and the off hand (40) are accepted; another slot changes nothing.
//! Like Paper's book event (`CraftEventFactory.handleEditBookEvent`), the stack is changed
//! only when it IS a `minecraft:writable_book`: another item that merely carries the
//! components stays as it was. Without a title the pages replace `writable_book_content`;
//! with one the book is signed: the item becomes a written book with the same count and
//! other components, without `writable_book_content` and with `written_book_content` (title,
//! author = the player's plain name, generation 0, the pages as literal texts, resolved).
//! The changed slot goes out with the player's inventory menu broadcast.

use std::sync::Arc;

use plank_game::inventory::player::SLOT_OFFHAND;
use plank_game::menu::MenuOutput;
use plank_items::components::book::{Filterable, WritableBookContent, WrittenBookContent};
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::EditBook;

use super::super::ServerState;
use super::super::containers;
use super::super::inventory::deliver_now;

/// `minecraft:writable_book`.
const WRITABLE_BOOK: &str = "minecraft:writable_book";
/// `minecraft:written_book`.
const WRITTEN_BOOK: &str = "minecraft:written_book";

impl ServerState {
    /// `handleEditBook`; see the module documentation.
    pub(in crate::game) fn handle_edit_book(
        &mut self,
        connection: ConnectionId,
        packet: &EditBook,
    ) {
        let Ok(slot) = usize::try_from(packet.slot.0) else {
            return;
        };
        if slot >= 9 && slot != SLOT_OFFHAND {
            return;
        }
        let Some(player) = self.players.get(&connection) else {
            return;
        };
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
        deliver_now(self, connection, out);
    }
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
    use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
    use plank_protocol::Decode;
    use plank_protocol::ids::play::clientbound as ids;
    use plank_protocol::packets::play;
    use plank_protocol::types::VarInt;
    use plank_types::{BlockPos, Difficulty, GameProfile};

    use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
    use super::super::super::{Inbound, ServerState};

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

    fn join(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) -> Recorder {
        let recorder = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 1,
                profile: GameProfile::offline("Writer"),
                client_info: None,
                address: None,
                sink: Box::new(recorder.clone()),
            }),
            Instant::now(),
        );
        pump(state, storage, channel);
        state.handle(
            Inbound::Packet {
                connection: 1,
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
        let (mut state, storage, channel) =
            state_full(1, |_| {}, world_info(), |_| {}, test_ports());
        let recorder = join(&mut state, &storage, &channel);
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

    fn stack_of(item: &str, count: i32) -> ItemStack {
        ItemStack::of(plank_items::ItemId::from_name(item).unwrap(), count)
    }

    fn edit_book(state: &mut ServerState, slot: i32, pages: &[&str], title: Option<&str>) {
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::EditBook(play::EditBook {
                    slot: VarInt(slot),
                    pages: pages.iter().map(|page| (*page).to_owned()).collect(),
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
        edit_book(&mut state, 9, &["a"], None);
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
}
