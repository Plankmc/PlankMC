//! Size limits of a stack that a client sends (the creative slot).
//!
//! They apply only while a creative stack is being validated. Stored data (worlds, player
//! files) and stacks made by commands are read without them. A stack over a limit fails with an
//! unsupported error, so the caller leaves the change out without closing the connection.

use std::cell::Cell;

use plank_nbt::Tag;

use crate::codec::{Codec, Error, Result};
use crate::components::consume::ConsumeEffect;
use crate::components::firework::FireworkExplosion;
use crate::components::text::Text;
use crate::components::{COMPONENT_TYPE_COUNT, ComponentValue};
use crate::ops::NbtOps;

/// List elements one stack may hold, those of the stacks inside it included.
pub const ELEMENT_BUDGET: usize = 16_384;
/// Pages of a written book.
pub const MAX_WRITTEN_PAGES: usize = 100;
/// Characters of a lore line, a custom name, an item name and a book author.
pub const MAX_TEXT_CHARS: usize = 8192;
/// Entries of each `custom_model_data` list, and characters of each of its strings.
pub const MAX_MODEL_DATA: usize = 1024;
/// Attribute modifiers, effects, tool rules, damage reductions, firework colors and block
/// predicates, each.
pub const MAX_ENTRIES: usize = 256;
/// Banner layers.
pub const MAX_BANNER_LAYERS: usize = 64;
/// Bees of a hive.
pub const MAX_BEES: usize = 64;
/// Block state properties.
pub const MAX_BLOCK_PROPERTIES: usize = 64;

thread_local! {
    /// The elements left to the stack being read; `None` when no limits apply.
    static ELEMENTS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Runs `f` with the limits in force on this thread and a fresh element budget.
pub(crate) fn capped<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ELEMENTS_LEFT.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(ELEMENTS_LEFT.with(|cell| cell.replace(Some(ELEMENT_BUDGET))));
    f()
}

/// Whether the limits are in force on this thread.
fn active() -> bool {
    ELEMENTS_LEFT.with(Cell::get).is_some()
}

/// Takes `n` list elements from the stack's budget.
pub(crate) fn elements(n: usize) -> Result<()> {
    ELEMENTS_LEFT.with(|cell| {
        let Some(left) = cell.get() else {
            return Ok(());
        };
        let rest = left.checked_sub(n);
        cell.set(Some(rest.unwrap_or(0)));
        rest.map(drop).ok_or_else(|| {
            Error::unsupported(format!(
                "more than {ELEMENT_BUDGET} list elements in one stack"
            ))
        })
    })
}

/// Refuses `len` of `what` over `max` while the limits are in force.
pub(crate) fn at_most(len: usize, max: usize, what: &str) -> Result<()> {
    if active() && len > max {
        return Err(Error::unsupported(format!(
            "{len} {what}, more than the {max} taken from a client"
        )));
    }
    Ok(())
}

/// The characters of every string in `tag`.
fn string_chars(tag: &Tag) -> usize {
    let mut total = 0;
    let mut open = vec![tag];
    while let Some(tag) = open.pop() {
        match tag {
            Tag::String(text) => total += text.encode_utf16().count(),
            Tag::List(items) => open.extend(items),
            Tag::Compound(compound) => open.extend(compound.iter().map(|(_, value)| value)),
            _ => {}
        }
    }
    total
}

fn text(text: &Text) -> Result<()> {
    let chars = string_chars(&text.encode(&NbtOps)?);
    at_most(chars, MAX_TEXT_CHARS, "characters in a text")
}

fn effects(effects: &[ConsumeEffect]) -> Result<()> {
    at_most(effects.len(), MAX_ENTRIES, "consume effects")?;
    for effect in effects {
        if let ConsumeEffect::ApplyEffects { effects, .. } = effect {
            at_most(effects.len(), MAX_ENTRIES, "applied effects")?;
        }
    }
    Ok(())
}

fn explosion(explosion: &FireworkExplosion) -> Result<()> {
    at_most(explosion.colors.len(), MAX_ENTRIES, "firework colors")?;
    at_most(
        explosion.fade_colors.len(),
        MAX_ENTRIES,
        "firework fade colors",
    )
}

/// Applies the limits of one component value just read. Lore lines, containers, explosions and
/// writable books have limits of their own for every reader.
pub(crate) fn component(value: &ComponentValue) -> Result<()> {
    if !active() {
        return Ok(());
    }
    match value {
        // `custom_name` and `item_name`.
        ComponentValue::Text(name) => text(name),
        ComponentValue::Lore(lines) => lines.iter().try_for_each(text),
        ComponentValue::WrittenBook(book) => at_most(
            book.author.encode_utf16().count(),
            MAX_TEXT_CHARS,
            "characters in a book author",
        ),
        ComponentValue::CustomModelData(data) => {
            let lengths = [
                data.floats.len(),
                data.flags.len(),
                data.strings.len(),
                data.colors.len(),
            ];
            for len in lengths {
                at_most(len, MAX_MODEL_DATA, "custom model data entries")?;
            }
            data.strings.iter().try_for_each(|string| {
                at_most(
                    string.encode_utf16().count(),
                    MAX_MODEL_DATA,
                    "characters in a custom model data string",
                )
            })
        }
        ComponentValue::AttributeModifiers(modifiers) => {
            at_most(modifiers.len(), MAX_ENTRIES, "attribute modifiers")
        }
        ComponentValue::PotionContents(potion) => {
            at_most(potion.custom_effects.len(), MAX_ENTRIES, "potion effects")
        }
        ComponentValue::StewEffects(stew) => at_most(stew.len(), MAX_ENTRIES, "stew effects"),
        ComponentValue::Consumable(consumable) => effects(&consumable.on_consume_effects),
        ComponentValue::DeathProtection(protection) => effects(&protection.death_effects),
        ComponentValue::Tool(tool) => at_most(tool.rules.len(), MAX_ENTRIES, "tool rules"),
        ComponentValue::BlocksAttacks(blocks) => at_most(
            blocks.damage_reductions.len(),
            MAX_ENTRIES,
            "damage reductions",
        ),
        ComponentValue::BannerPatterns(layers) => {
            at_most(layers.len(), MAX_BANNER_LAYERS, "banner layers")
        }
        ComponentValue::Bees(bees) => at_most(bees.len(), MAX_BEES, "bees"),
        ComponentValue::FireworkExplosion(one) => explosion(one),
        ComponentValue::Fireworks(fireworks) => fireworks.explosions.iter().try_for_each(explosion),
        ComponentValue::TooltipDisplay(tooltip) => at_most(
            tooltip.hidden_components.len(),
            COMPONENT_TYPE_COUNT,
            "hidden components",
        ),
        ComponentValue::AdventurePredicate(adventure) => {
            at_most(adventure.predicates.len(), MAX_ENTRIES, "block predicates")
        }
        _ => Ok(()),
    }
}
