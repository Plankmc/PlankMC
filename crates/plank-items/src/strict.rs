//! The official checks of a stack that a client sends.
//!
//! The decoders of this crate keep some data as it was read: a stored item must never be lost
//! because Plank reads it more strictly than the server that wrote it. A creative-mode client
//! sends whole stacks, though, and the official server refuses one whose data its own codecs
//! cannot read. While [`checked`] runs, the shared decoders on this thread apply those checks at
//! every depth of the stack:
//!
//! * text components: selectors, NBT paths, block positions, links and commands must be
//!   readable, and a text that uses something Plank cannot decode is not kept raw. A dialog
//!   written out in a text is such a thing: Plank does not have the dialog's codec;
//! * a tag of a holder set must exist in the running version;
//! * a `lock` must be an item predicate.
//!
//! Entity and block entity data travel as plain NBT, which the official server accepts; it leaves
//! out the names and stacks it cannot read when the item is used. [`clean`] leaves them out here,
//! so what uses the item needs no check of its own.

use std::cell::Cell;
use std::sync::OnceLock;

use plank_nbt::{Compound, Tag};

use crate::codec::{Codec, Error, Result};
use crate::components::records::SignText;
use crate::components::text::Text;
use crate::ops::NbtOps;
use crate::patch::ComponentPatch;

/// The checks that need the parsers of the application.
pub trait ClientChecks: Sync {
    /// Whether `text` is an entity selector, a name or a UUID (`EntitySelector.COMPILABLE_CODEC`).
    fn selector(&self, text: &str) -> bool;
    /// Whether `text` is an NBT path (`NbtContents.NBT_PATH_CODEC`).
    fn nbt_path(&self, text: &str) -> bool;
    /// Whether `text` is a block position (`BlockDataSource.BLOCK_POS_CODEC`).
    fn block_pos(&self, text: &str) -> bool;
    /// Whether `text` is a link a client may open (`ExtraCodecs.UNTRUSTED_URI`).
    fn link(&self, text: &str) -> bool;
    /// Whether `predicate` is an item predicate (`ItemPredicate.CODEC`): an unsupported error
    /// for one that uses what Plank does not model.
    fn item_predicate(&self, predicate: &Tag) -> Result<()>;
}

/// How much work the texts of one stack may be: [`TEXT_COST`] for each text component read and
/// one for each byte of a selector, path, position, link or command. No ordinary stack comes
/// near it; a text of no declared kind is tried as several, though, at every depth.
const TEXT_BUDGET: usize = 1 << 22;

/// How deep texts and stacks may stand in each other in a client's stack. Reading them recurses,
/// and what a client sends must fit on the stack of the server's thread. Nothing ordinary comes
/// near it.
const MAX_NESTING: u32 = 64;

/// The part of [`TEXT_BUDGET`] that reading one text component takes.
pub(crate) const TEXT_COST: usize = 16;

thread_local! {
    static CHECKS: Cell<Option<&'static dyn ClientChecks>> = const { Cell::new(None) };
    static TEXTS_LEFT: Cell<usize> = const { Cell::new(0) };
    static NESTING: Cell<u32> = const { Cell::new(0) };
}

/// The checks in force on this thread, if any.
pub fn checks() -> Option<&'static dyn ClientChecks> {
    CHECKS.with(Cell::get)
}

/// Runs `f` with `checks` in force on this thread.
pub fn checked<R>(checks: &'static dyn ClientChecks, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<&'static dyn ClientChecks>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CHECKS.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(CHECKS.with(|cell| cell.replace(Some(checks))));
    TEXTS_LEFT.with(|cell| cell.set(TEXT_BUDGET));
    NESTING.with(|cell| cell.set(0));
    f()
}

/// Reads a text or a stack that may stand in another one: an unsupported error past
/// [`MAX_NESTING`] in a client's stack.
pub(crate) fn nested<R>(read: impl FnOnce() -> Result<R>) -> Result<R> {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            NESTING.with(|cell| cell.set(cell.get() - 1));
        }
    }
    if checks().is_none() {
        return read();
    }
    if NESTING.with(Cell::get) >= MAX_NESTING {
        return Err(Error::unsupported("texts and stacks nested too deeply"));
    }
    NESTING.with(|cell| cell.set(cell.get() + 1));
    let _leave = Leave;
    read()
}

/// Takes `cost` from the budget of a client's stack; an error once it is used up.
pub(crate) fn spend(cost: usize) -> Result<()> {
    if checks().is_none() {
        return Ok(());
    }
    TEXTS_LEFT.with(|cell| {
        let left = cell.get().checked_sub(cost);
        cell.set(left.unwrap_or(0));
        left.map(drop)
            .ok_or_else(|| Error::invalid("the texts of the stack are too much work"))
    })
}

static INSTALLED: OnceLock<&'static dyn ClientChecks> = OnceLock::new();

/// Installs the checks of the application for [`is_readable_text`]; the first call wins.
pub fn install(checks: &'static dyn ClientChecks) {
    let _ = INSTALLED.set(checks);
}

/// Whether the official codec reads `text` as a text component. Before [`install`] every text
/// counts as readable.
pub fn is_readable_text(text: &Tag) -> bool {
    INSTALLED
        .get()
        .is_none_or(|checks| checked(*checks, || Text::decode(&NbtOps, text).is_ok()))
}

/// `ExtraCodecs.CHAT_STRING`: no section sign, control character or DEL.
pub fn is_chat_text(text: &str) -> bool {
    text.chars()
        .all(|c| c != '\u{A7}' && c >= ' ' && c != '\u{7F}')
}

/// Leaves out of an item's entity or block entity data what the official server leaves out when
/// it reads it: names and sign texts that are no text component, a lock that is no item
/// predicate, and stacks whose components cannot be read. Without checks in force the data stays as it is.
pub fn clean(data: &mut Compound) {
    if checks().is_some() {
        if !clean_components(data) {
            data.remove("components");
        }
        clean_entries(data);
    }
}

fn clean_entries(data: &mut Compound) {
    data.retain(|key, value| match key {
        // Checked and written anew by `clean_components`.
        "components" => true,
        "CustomName" | "custom_name" => rewrite::<Text>(value),
        "lock" => checks().is_none_or(|checks| checks.item_predicate(value).is_ok()),
        "front_text" | "back_text" => rewrite::<SignText>(value),
        _ => clean_value(value),
    });
}

/// Writes `value` as its codec reads it, so that whoever reads it later, without the checks,
/// finds the same in it; `false` when it cannot be read.
fn rewrite<T: Codec>(value: &mut Tag) -> bool {
    match T::decode(&NbtOps, value).and_then(|read| read.encode(&NbtOps)) {
        Ok(read) => {
            *value = read;
            true
        }
        Err(_) => false,
    }
}

/// Cleans a nested value; `false` when it is to be left out.
fn clean_value(value: &mut Tag) -> bool {
    match value {
        Tag::Compound(compound) => {
            if !clean_components(compound) {
                if compound.contains_key("id") {
                    return false;
                }
                compound.remove("components");
            }
            // A text component in a place this crate does not know by name.
            if ["selector", "nbt", "click_event", "hover_event"]
                .iter()
                .any(|key| compound.contains_key(key))
            {
                return rewrite::<Text>(value);
            }
            clean_entries(compound);
            true
        }
        Tag::List(items) => {
            items.retain_mut(clean_value);
            true
        }
        _ => true,
    }
}

/// Reads the `components` of a stack and writes them back, so that data nested in them is
/// clean too; `false` when they cannot be read.
fn clean_components(stack: &mut Compound) -> bool {
    let Some(components) = stack.get_mut("components") else {
        return true;
    };
    match ComponentPatch::decode(&NbtOps, components).and_then(|patch| patch.encode(&NbtOps)) {
        Ok(clean) => {
            *components = clean;
            true
        }
        Err(_) => false,
    }
}
