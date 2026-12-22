//! Lecterns (M9b design D35; package ST, RS §1.10): the live state (the book and the page), a
//! book put on by use, the page the `lectern` menu sets, the page pulse and the signals.
//!
//! * **Book by use** (`LecternBlock.useItemOn` → `placeBook`): a `#lectern_books` item on a
//!   lectern without a book goes on it (one item; a player with infinite materials keeps it):
//!   [`set_book`] (page 0, the page count, one `setChanged`), then `resetBookState`
//!   (`powered` false and `has_book` true with flags 3, the `block_change` post with the
//!   player and the new state, a six-neighbour update around the block below), then
//!   `item.book.put` for everyone (`SUCCESS`). Every other click is decided
//!   by M7's [`crate::blocks::families::tier2_lectern::use_item_on`]. Vanilla resolves a
//!   written book's text components when it goes on; Plank keeps the book as it is.
//! * **Menu**: the empty-hand use with a book opens the `lectern` menu; the application's
//!   container hook does it (`None` here). Its buttons call [`set_page`] and [`take_book`].
//! * **Page change** (`setPage`): the page clamped to the book; when it changed, one
//!   `setChanged`, then the pulse: `powered` true with flags 3, the update below, a block tick
//!   in 2 and level event 1043. The tick ([`tick`]) writes `powered` false (flags 3) and
//!   updates below again.
//! * **Signals**: a signal source of 15 on every side while `powered`, and 15 strongly to the
//!   block below; the comparator output ([`analog_output`]) is the page's progress through the
//!   book, `floor(progress × 14)`, plus 1 for a writable or written book.
//!
//! The book drops when the lectern breaks (M7's `loot::drops`).

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::Compound;
use plank_types::BlockPos;

use super::{Live, LiveState, commit, ensure, numeric_int};
use crate::blocks::families::state::{get_bool, with_bool};
use crate::blocks::sign::play_block_sound;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::WorldEvent;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, block_id, relative, set_block, updater};

/// The saved book.
const BOOK: &str = "Book";
/// The saved page.
const PAGE: &str = "Page";
/// Ticks the page pulse lasts (`PAGE_CHANGE_IMPULSE_TICKS`).
pub const PAGE_CHANGE_IMPULSE_TICKS: i32 = 2;
/// Level event of a page turn.
pub const PAGE_TURN_EVENT: i32 = 1043;
/// The sound of a book put on a lectern.
const BOOK_PUT_SOUND: &str = "minecraft:item.book.put";

/// `Mth.clamp(int)`: `min(max(value, min), max)` (the upper bound wins when `max < min`).
const fn clamp(value: i32, min: i32, max: i32) -> i32 {
    let value = if value < min { min } else { value };
    if value > max { max } else { value }
}

/// `getPageInRange`: the page clamped to the book, the upper bound floored at 0 in 26.4 (26.3
/// could give −1 for a book without pages).
fn page_in_range(page: i32, page_count: i32) -> i32 {
    let max = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        (page_count - 1).max(0)
    } else {
        page_count - 1
    };
    clamp(page, 0, max)
}

/// `getPageCount`: a written book's pages, else a writable book's, else 0.
pub fn page_count(book: &ItemSlot) -> i32 {
    let Some(book) = book.stack() else {
        return 0;
    };
    let pages = match book.get(ComponentType::WRITTEN_BOOK_CONTENT) {
        Some(ComponentValue::WrittenBook(content)) => content.pages.len(),
        _ => match book.get(ComponentType::WRITABLE_BOOK_CONTENT) {
            Some(ComponentValue::WritableBook(content)) => content.pages.len(),
            _ => 0,
        },
    };
    i32::try_from(pages).unwrap_or(i32::MAX)
}

/// `hasBook`: the item has writable or written book content.
pub fn is_book(book: &ItemSlot) -> bool {
    book.stack().is_some_and(|book| {
        book.has(ComponentType::WRITABLE_BOOK_CONTENT)
            || book.has(ComponentType::WRITTEN_BOOK_CONTENT)
    })
}

/// A lectern's own live keys (`Book`, `Page`) and its page count.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LecternLive {
    /// The book (empty without one).
    pub book: ItemSlot,
    /// The open page.
    pub page: i32,
    /// The book's number of pages.
    pub page_count: i32,
}

impl LecternLive {
    /// `loadAdditional`: the book, its page count and the saved page clamped to it.
    pub fn decode(nbt: &Compound) -> Self {
        let book = nbt
            .compound(BOOK)
            .map_or(ItemSlot::Empty, ItemSlot::from_nbt);
        let page_count = page_count(&book);
        let page = page_in_range(numeric_int(nbt, PAGE).unwrap_or(0), page_count);
        Self {
            book,
            page,
            page_count,
        }
    }

    /// `saveAdditional`: `Book` and `Page` with a book, neither without. A book that fails to
    /// encode keeps its saved form.
    pub fn encode(&self, nbt: &mut Compound) {
        match self.book.to_nbt() {
            Ok(Some(book)) => {
                nbt.insert(BOOK, book);
                nbt.insert(PAGE, self.page);
            }
            Ok(None) => {
                nbt.remove(BOOK);
                nbt.remove(PAGE);
            }
            Err(_) => {}
        }
    }

    /// `hasBook`.
    pub fn has_book(&self) -> bool {
        is_book(&self.book)
    }

    /// `getRedstoneSignal`: `floor(progress × 14)` (progress = page / (pages − 1), 1 for a
    /// book of at most one page), plus 1 with a book.
    pub fn redstone_signal(&self) -> i32 {
        #[allow(clippy::cast_precision_loss, reason = "Java's (float) int")]
        let progress = if self.page_count > 1 {
            self.page as f32 / (self.page_count as f32 - 1.0)
        } else {
            1.0
        };
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
        let floor = (progress * 14.0).floor() as i32;
        floor + i32::from(self.has_book())
    }
}

/// The live lectern at `pos`, if it is decoded.
fn live_lectern(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<&mut LecternLive> {
    match world.context().block_entities.get_mut(pos) {
        Some(Live {
            state: LiveState::Lectern(lectern),
            ..
        }) => Some(lectern),
        _ => None,
    }
}

/// The lectern at `pos` decoded into the store, its keys copied.
pub fn keys(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<LecternLive> {
    ensure(world, pos)?;
    live_lectern(world, pos).map(|lectern| lectern.clone())
}

/// Counts a `setChanged` of the lectern at `pos` and commits it (written through, the
/// comparators hear it).
fn set_changed(world: &mut dyn BlockWorld, pos: BlockPos) {
    world.context().block_entities.set_changed(pos);
    commit(world, pos);
}

/// `updateBelow`: a six-neighbour update around the block below, from the lectern's block.
fn update_below(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    updater::update_neighbors_at(world, relative(pos, Direction::Down), block_id(state), None);
}

/// `resetBookState`: `powered` false and `has_book` as given (flags 3), the `block_change`
/// post with the actor (the placer, or none when a book is taken) and the new state, then
/// the update below.
fn reset_book_state(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    has_book: bool,
    source: Option<crate::entity::EntityRef>,
) {
    let new_state = with_bool(with_bool(state, "powered", false), "has_book", has_book);
    set_block(world, pos, new_state, UpdateFlags::ALL, UPDATE_LIMIT);
    let context = match source {
        Some(source) => {
            crate::world::game_event::GameEventContext::of_entity_and_state(source, new_state)
        }
        None => crate::world::game_event::GameEventContext::of_state(new_state),
    };
    world.post_game_event(
        crate::world::game_event::GameEvent::BLOCK_CHANGE,
        crate::world::game_event::block_center(pos),
        &context,
    );
    update_below(world, pos, state);
}

/// `changePowered`: `powered` as given (flags 3), then the update below.
fn change_powered(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, powered: bool) {
    set_block(
        world,
        pos,
        with_bool(state, "powered", powered),
        UpdateFlags::ALL,
        UPDATE_LIMIT,
    );
    update_below(world, pos, state);
}

/// `signalPageChange`: the pulse on, its tick in 2, level event 1043.
fn signal_page_change(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    change_powered(world, pos, state, true);
    schedule_block_tick(world, pos, state, PAGE_CHANGE_IMPULSE_TICKS);
    world.context().events.push(WorldEvent::LevelEvent {
        event: PAGE_TURN_EVENT,
        pos,
        data: 0,
        global: false,
        except: None,
    });
}

/// `LecternBlockEntity.setBook`: the lectern at `pos` (live) holds `book` from page 0, with
/// one `setChanged`. Returns `false` when nothing at `pos` is a live lectern.
pub fn set_book(world: &mut dyn BlockWorld, pos: BlockPos, book: ItemStack) -> bool {
    if ensure(world, pos).is_none() {
        return false;
    }
    let Some(lectern) = live_lectern(world, pos) else {
        return false;
    };
    lectern.book = ItemSlot::from_stack(book);
    lectern.page = 0;
    lectern.page_count = page_count(&lectern.book);
    set_changed(world, pos);
    true
}

/// `LecternBlockEntity.setPage` (the menu's data slot): the page clamped to the book; a new
/// page counts a `setChanged` and pulses (see the module documentation). Returns whether the
/// page changed.
pub fn set_page(world: &mut dyn BlockWorld, pos: BlockPos, page: i32) -> bool {
    if ensure(world, pos).is_none() {
        return false;
    }
    let Some(lectern) = live_lectern(world, pos) else {
        return false;
    };
    let page = page_in_range(page, lectern.page_count);
    if page == lectern.page {
        return false;
    }
    lectern.page = page;
    set_changed(world, pos);
    let state = world.state(pos);
    signal_page_change(world, pos, state);
    true
}

/// The menu's take button (`removeItemNoUpdate`, then `setChanged`): the book leaves the
/// lectern at `pos` (page and count 0, `resetBookState` with `has_book` false), then one
/// `setChanged`. Returns the book; `None` when nothing at `pos` is a live lectern or the book
/// cannot be decoded.
pub fn take_book(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<ItemStack> {
    ensure(world, pos)?;
    let lectern = live_lectern(world, pos)?;
    let book = std::mem::take(&mut lectern.book);
    lectern.page = 0;
    lectern.page_count = 0;
    let state = world.state(pos);
    reset_book_state(world, pos, state, false, None);
    set_changed(world, pos);
    book.stack().cloned()
}

/// Whether `stack` is a book a lectern takes (`#lectern_books`).
fn is_lectern_book(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", "minecraft:lectern_books")
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `LecternBlock.useItemOn` for a book on a lectern without one (see the module
/// documentation); `None` for every other click (M7's
/// [`crate::blocks::families::tier2_lectern::use_item_on`] decides then).
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    if get_bool(state, "has_book") || !is_lectern_book(stack) {
        return None;
    }
    let pos = hit.pos;
    // `placeBook`: only with its block entity; the item is used up there (Paper's event).
    if ensure(world, pos).is_some() && live_lectern(world, pos).is_some() {
        let book = stack.copy_with_count(1);
        if !context.placer.infinite_materials() {
            stack.shrink(1);
        }
        set_book(world, pos, book);
        reset_book_state(
            world,
            pos,
            state,
            true,
            Some(crate::entity::EntityRef::Player(context.placer.entity_id)),
        );
        play_block_sound(world, pos, BOOK_PUT_SOUND);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `LecternBlock.useWithoutItem`: the application's container hook opens the book's menu
/// (with a book) or consumes the click (without), so this answers `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}

/// The scheduled tick: the page pulse ends (`powered` false, flags 3, the update below).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    change_powered(world, pos, state, false);
}

/// `isSignalSource`: always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (`ownSignal`): 15 while `powered`.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos, direction);
    if get_bool(state, "powered") {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getDirectSignal`: 15 towards the block below (`direction` up) while `powered`.
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    let _ = (world, pos);
    if direction == Direction::Up && get_bool(state, "powered") {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getAnalogOutputSignal`: with `has_book`, the lectern's redstone signal (0 without its
/// block entity).
pub fn analog_output(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    if !get_bool(state, "has_book") || ensure(world, pos).is_none() {
        return 0;
    }
    live_lectern(world, pos).map_or(0, |lectern| lectern.redstone_signal())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::ItemId;
    use plank_items::components::book::{Filterable, WritableBookContent, WrittenBookContent};
    use plank_items::components::text::Text;
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    const POS: BlockPos = BlockPos::new(2, -60, 2);
    /// A comparator reading the lectern (facing north: its input is `POS`).
    const COMPARATOR: BlockPos = BlockPos::new(2, -60, 3);

    fn writable_book(pages: usize) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut book = ItemStack::of(ItemId::from_name("minecraft:writable_book").unwrap(), 1);
        book.set(
            ComponentType::WRITABLE_BOOK_CONTENT,
            ComponentValue::WritableBook(Arc::new(WritableBookContent {
                pages: vec![Filterable::pass_through("page".to_owned()); pages],
            })),
        );
        book
    }

    fn written_book(pages: usize) -> ItemStack {
        let mut book = ItemStack::of(ItemId::from_name("minecraft:written_book").unwrap(), 1);
        book.set(
            ComponentType::WRITTEN_BOOK_CONTENT,
            ComponentValue::WrittenBook(Arc::new(WrittenBookContent {
                title: Filterable::pass_through("Title".to_owned()),
                author: "Author".to_owned(),
                generation: 0,
                pages: (0..pages)
                    .map(|i| Filterable::pass_through(Text::literal(format!("page {i}"))))
                    .collect(),
                resolved: true,
            })),
        );
        book
    }

    fn placer(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(2.5, -58.38, -0.5),
            feet: Vec3::new(2.5, -60.0, -0.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn use_book(
        world: &mut MemoryWorld,
        mode: GameMode,
        stack: &mut ItemStack,
    ) -> Option<UseOutcome> {
        let who = placer(mode);
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar: None,
        };
        let state = world.state(POS);
        let hit = Hit {
            pos: POS,
            face: Direction::Up,
            location: Vec3::new(2.5, -59.0, 2.5),
            inside: false,
        };
        use_item_on(world, &mut context, Hand::Main, stack, state, hit)
    }

    fn live(world: &MemoryWorld) -> LecternLive {
        match world
            .context_ref()
            .block_entities
            .get(POS)
            .map(|live| &live.state)
        {
            Some(LiveState::Lectern(lectern)) => lectern.clone(),
            other => panic!("not a lectern: {other:?}"),
        }
    }

    /// The level events and sound names pushed since the last call.
    fn take_events(world: &mut MemoryWorld) -> (Vec<i32>, Vec<&'static str>) {
        let sounds = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        let mut levels = Vec::new();
        let mut played = Vec::new();
        for event in world.context().events.drain() {
            match event {
                WorldEvent::LevelEvent { event, .. } => levels.push(event),
                WorldEvent::Sound { sound, .. } => played.extend(sounds.entry(sound)),
                _ => {}
            }
        }
        (levels, played)
    }

    fn comparator_output(world: &MemoryWorld) -> Option<i32> {
        world.block_entity(COMPARATOR)?.nbt.int("OutputSignal")
    }

    fn powered(world: &MemoryWorld) -> bool {
        get_bool(world.state(POS), "powered")
    }

    /// The lectern's analog output in its current state.
    fn output(world: &mut MemoryWorld) -> i32 {
        let state = world.state(POS);
        analog_output(world, state, POS)
    }

    fn unsaved(world: &MemoryWorld) -> bool {
        world.chunk(POS.chunk()).unwrap().is_unsaved()
    }

    /// D35, RS §1.10: a book goes on by use (one item, `has_book` with flags 3, `item.book.put`,
    /// page 0); a page change counts a `setChanged` and pulses `powered` for 2 ticks (level
    /// event 1043, a strong signal down, a weak one around); the comparator reads the page's
    /// progress; the book taken leaves `has_book` false and the comparator at 0.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one lectern through its life")]
    fn lectern_book_menu_pulse_comparator() {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        world.put(BlockPos::new(2, -61, 3), stone);
        let lectern = plank_data::blocks::default_state("minecraft:lectern").unwrap();
        world.set_block_default(POS, lectern, UpdateFlags::ALL);
        let comparator = plank_data::blocks::block("minecraft:comparator")
            .unwrap()
            .state_with(&[("facing", "north")])
            .unwrap();
        world.set_block_default(COMPARATOR, comparator, UpdateFlags::ALL);
        world.step(3);
        take_events(&mut world);
        world.mark_saved(POS.chunk());
        // Not a book: M7's rules decide.
        let mut stone_item = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
        assert!(use_book(&mut world, GameMode::Survival, &mut stone_item).is_none());

        let mut book = writable_book(5);
        let outcome = use_book(&mut world, GameMode::Survival, &mut book).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert!(book.is_empty());
        assert!(get_bool(world.state(POS), "has_book"));
        assert!(!powered(&world));
        let keys = live(&world);
        assert_eq!((keys.page, keys.page_count), (0, 5));
        assert!(keys.has_book());
        assert_eq!(take_events(&mut world), (vec![], vec![BOOK_PUT_SOUND]));
        assert!(unsaved(&world));
        let nbt = world.block_entity(POS).unwrap().nbt.clone();
        assert!(nbt.compound(BOOK).is_some());
        assert_eq!(nbt.int(PAGE), Some(0));
        assert_eq!(output(&mut world), 1);
        world.step(3);
        assert_eq!(comparator_output(&world), Some(1));
        // With a book on it, another book is M7's (the empty-hand use, the menu).
        let mut other = writable_book(1);
        assert!(use_book(&mut world, GameMode::Survival, &mut other).is_none());

        // Page 2 of 5: `setChanged`, the pulse, 1043; floor(2 / 4 × 14) + 1 = 8.
        world.mark_saved(POS.chunk());
        assert!(set_page(&mut world, POS, 2));
        assert!(unsaved(&world));
        assert_eq!(live(&world).page, 2);
        assert_eq!(world.block_entity(POS).unwrap().nbt.int(PAGE), Some(2));
        assert!(powered(&world));
        assert_eq!(take_events(&mut world).0, [PAGE_TURN_EVENT]);
        let state = world.state(POS);
        assert_eq!(signal(&world, state, POS, Direction::North), MAX_SIGNAL);
        assert_eq!(direct_signal(&world, state, POS, Direction::Up), MAX_SIGNAL);
        assert_eq!(direct_signal(&world, state, POS, Direction::North), 0);
        assert_eq!(analog_output(&mut world, state, POS), 8);
        world.step(1);
        assert!(powered(&world));
        world.step(1);
        assert!(!powered(&world), "the 2-tick pulse ends");
        world.step(2);
        assert_eq!(comparator_output(&world), Some(8));
        // The same page: nothing; beyond the book: clamped to the last page.
        assert!(!set_page(&mut world, POS, 2));
        assert!(!powered(&world));
        assert!(set_page(&mut world, POS, 9));
        assert_eq!(live(&world).page, 4);
        assert_eq!(output(&mut world), 15);
        assert!(set_page(&mut world, POS, -1));
        assert_eq!(live(&world).page, 0);
        world.step(3);
        take_events(&mut world);

        // The book taken: `has_book` and `powered` false, the keys gone, the comparator at 0.
        let taken = take_book(&mut world, POS).unwrap();
        assert_eq!(page_count(&ItemSlot::from_stack(taken)), 5);
        assert!(!get_bool(world.state(POS), "has_book"));
        assert!(!powered(&world));
        assert_eq!(live(&world), LecternLive::default());
        let nbt = world.block_entity(POS).unwrap().nbt.clone();
        assert!(!nbt.contains_key(BOOK) && !nbt.contains_key(PAGE));
        assert_eq!(output(&mut world), 0);
        world.step(3);
        assert_eq!(comparator_output(&world), Some(0));

        // A creative player keeps the book.
        let mut book = writable_book(1);
        use_book(&mut world, GameMode::Creative, &mut book).unwrap();
        assert_eq!(book.count(), 1);
        assert_eq!(live(&world).page_count, 1);
        assert_eq!(output(&mut world), 15);
    }

    /// `resetBookState` posts `block_change` at the lectern with the actor and the new
    /// state: the placer when a book goes on, no actor when the book is taken.
    #[test]
    fn book_changes_post_block_change() {
        use crate::entity::EntityRef;
        use crate::world::game_event::{GameEvent, block_center};

        let mut world = MemoryWorld::new();
        let lectern = plank_data::blocks::default_state("minecraft:lectern").unwrap();
        world.set_block_default(POS, lectern, UpdateFlags::ALL);
        world.listen(POS, 16);

        let mut book = writable_book(2);
        use_book(&mut world, GameMode::Survival, &mut book).unwrap();
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_CHANGE]
        );
        assert_eq!(posts[0].origin, block_center(POS));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(7)));
        assert_eq!(posts[0].context.affected_state, Some(world.state(POS)));

        take_book(&mut world, POS).unwrap();
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_CHANGE]
        );
        assert_eq!(posts[0].context.source, None, "the take passes no actor");
        assert_eq!(posts[0].context.affected_state, Some(world.state(POS)));
    }

    /// `loadAdditional` clamps the page to the book; `saveAdditional` writes `Book` and
    /// `Page` only with a book.
    #[test]
    fn page_clamped_at_load_and_keys_with_a_book() {
        let mut nbt = Compound::new();
        nbt.insert(BOOK, writable_book(3).to_nbt().unwrap());
        nbt.insert(PAGE, 7);
        let keys = LecternLive::decode(&nbt);
        assert_eq!((keys.page, keys.page_count), (2, 3));
        let mut written = Compound::new();
        keys.encode(&mut written);
        assert_eq!(written.int(PAGE), Some(2));
        LecternLive::default().encode(&mut written);
        assert!(written.is_empty());
    }

    /// MV-B2: 26.4 floors the page bound at 0 (a book without pages keeps page 0); 26.3 keeps
    /// the old `Mth.clamp(page, 0, pages - 1)` which gives −1.
    #[test]
    fn mv_b2_page_in_range_floors_the_bound_in_26_4() {
        use plank_data::{GameVersion, game_data};

        assert_eq!(super::page_in_range(0, 0), -1);
        assert_eq!(super::page_in_range(5, 0), -1);
        assert_eq!(super::page_in_range(7, 3), 2);
        game_data::with_version(GameVersion::V26_4, || {
            assert_eq!(super::page_in_range(0, 0), 0);
            assert_eq!(super::page_in_range(5, 0), 0);
            assert_eq!(super::page_in_range(7, 3), 2);
        });
    }

    /// A signed (written) book on the lectern: its own pages count, turn and drive the
    /// comparator, and it comes back unchanged.
    #[test]
    fn lectern_takes_a_signed_book_and_reads_its_pages() {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        world.put(BlockPos::new(2, -61, 3), stone);
        let lectern = plank_data::blocks::default_state("minecraft:lectern").unwrap();
        world.set_block_default(POS, lectern, UpdateFlags::ALL);
        let comparator = plank_data::blocks::block("minecraft:comparator")
            .unwrap()
            .state_with(&[("facing", "north")])
            .unwrap();
        world.set_block_default(COMPARATOR, comparator, UpdateFlags::ALL);
        world.step(3);
        take_events(&mut world);

        let mut book = written_book(7);
        let outcome = use_book(&mut world, GameMode::Survival, &mut book).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert!(book.is_empty());
        assert!(get_bool(world.state(POS), "has_book"));
        let keys = live(&world);
        assert_eq!((keys.page, keys.page_count), (0, 7));
        assert_eq!(output(&mut world), 1);
        world.step(3);
        assert_eq!(comparator_output(&world), Some(1));

        // Page 3 of 7: floor(3 / 6 × 14) + 1 = 8.
        take_events(&mut world);
        assert!(set_page(&mut world, POS, 3));
        assert_eq!(live(&world).page, 3);
        assert_eq!(output(&mut world), 8);
        world.step(3);
        assert_eq!(comparator_output(&world), Some(8));

        // The signed book comes back as it went in.
        let taken = take_book(&mut world, POS).unwrap();
        assert_eq!(page_count(&ItemSlot::from_stack(taken.clone())), 7);
        assert_eq!(taken, written_book(7));
        assert!(!get_bool(world.state(POS), "has_book"));
        assert_eq!(output(&mut world), 0);
    }
}
