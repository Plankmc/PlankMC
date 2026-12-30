//! Creative-mode stack validation: delimited decode, depth and size quotas (D20).
//!
//! `set_creative_mode_slot` carries the only full stack a client sends. Vanilla decodes it with
//! the delimited patch codec and then re-encodes it with the persistent stack codec, turning any
//! failure into a decoder error (the connection is closed). Plank does the same:
//!
//! 1. every added component value is decoded from its own length-prefixed bytes and must
//!    consume them exactly ([`crate::wire::decode_delimited_stack`]);
//! 2. nested codec levels are limited to Paper's 64 and every NBT value to vanilla's 2 MiB
//!    quota ([`crate::wire::Reader`]);
//! 3. the decoded stack must encode with its persistent codec (count 1..=99, every component
//!    within range, no `air`).
//!
//! The decoding runs with the official checks of [`crate::strict`] in force, and with the size
//! limits of [`crate::caps`] and [`MAX_CLIENT_STACK_BYTES`] unless the player already holds the
//! stack ([`validate_held_creative_stack`]).
//!
//! What Plank does not model yet fails with an unsupported error; the caller leaves such a change
//! out without closing the connection. Every vanilla item is enabled by the default feature flags (the
//! extraction asserts no item sits in an experimental pack), so [`is_item_enabled`] is a
//! constant.

use plank_nbt::Tag;

use crate::caps;
use crate::codec::{Error, Result};
use crate::ops::NbtOps;
use crate::stack::{ItemId, ItemStack};
use crate::strict::{self, ClientChecks};
use crate::wire::{DelimitedStackRef, decode_delimited_stack};

/// The most bytes of a stack taken from a client, both of its component values as sent and of
/// its persistent NBT form.
pub const MAX_CLIENT_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Decodes and validates a creative-mode stack. An invalid one is a protocol error (disconnect);
/// one over a size limit is an unsupported error.
pub fn validate_creative_stack(
    stack: &DelimitedStackRef<'_>,
    checks: &'static dyn ClientChecks,
) -> Result<ItemStack> {
    let sent: usize = stack.added.iter().map(|(_, value)| value.len()).sum();
    if stack.count > 0 && sent > MAX_CLIENT_STACK_BYTES {
        return Err(too_large());
    }
    let (decoded, saved) = caps::capped(|| decode(stack, checks))?;
    if let Some(saved) = saved
        && !fits(&saved, MAX_CLIENT_STACK_BYTES)
    {
        return Err(too_large());
    }
    Ok(decoded)
}

/// [`validate_creative_stack`] without the size limits, for a stack that is only accepted when
/// it equals one the player already has.
pub fn validate_held_creative_stack(
    stack: &DelimitedStackRef<'_>,
    checks: &'static dyn ClientChecks,
) -> Result<ItemStack> {
    decode(stack, checks).map(|(decoded, _)| decoded)
}

/// The decoded stack and, unless it is empty, its persistent form.
fn decode(
    stack: &DelimitedStackRef<'_>,
    checks: &'static dyn ClientChecks,
) -> Result<(ItemStack, Option<Tag>)> {
    let decoded = strict::checked(checks, || decode_delimited_stack(stack))?;
    if stack.count > 0 && decoded.is_empty() {
        // A positive count with `air`: the persistent codec refuses air.
        return Err(Error::invalid("Item must not be minecraft:air"));
    }
    let saved = if decoded.is_empty() {
        None
    } else {
        Some(crate::codec::Codec::encode(&decoded, &NbtOps)?)
    };
    Ok((decoded, saved))
}

fn too_large() -> Error {
    Error::unsupported(format!("the stack is over {MAX_CLIENT_STACK_BYTES} bytes"))
}

/// Whether `tag` takes at most `max` bytes as NBT (strings counted as UTF-8). Stops at the
/// first value past it.
fn fits(tag: &Tag, max: usize) -> bool {
    let mut left = max;
    let mut open = vec![tag];
    while let Some(tag) = open.pop() {
        let size = match tag {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) | Tag::Float(_) => 4,
            Tag::Long(_) | Tag::Double(_) => 8,
            Tag::String(text) => 2 + text.len(),
            Tag::ByteArray(values) => 4 + values.len(),
            Tag::IntArray(values) => 4 + 4 * values.len(),
            Tag::LongArray(values) => 4 + 8 * values.len(),
            Tag::List(items) => {
                open.extend(items);
                5
            }
            Tag::Compound(compound) => {
                let mut keys = 1;
                for (key, value) in compound.iter() {
                    keys += 3 + key.len();
                    open.push(value);
                }
                keys
            }
        };
        let Some(rest) = left.checked_sub(size) else {
            return false;
        };
        left = rest;
    }
    true
}

/// Whether an item is enabled by the world's feature flags (always, for vanilla 26.3 data).
pub const fn is_item_enabled(_item: ItemId) -> bool {
    true
}

/// Vanilla's `validData` for a creative slot change: empty, or a count within the stack's
/// max stack size.
pub fn is_valid_data(stack: &ItemStack) -> bool {
    stack.is_empty() || stack.count() <= stack.max_stack_size()
}

/// Vanilla's `validSlot`: window-0 slots 1..=45 (the crafting result, 0, is excluded).
pub const fn is_valid_slot(slot: i16) -> bool {
    slot >= 1 && slot <= 45
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::ErrorKind;
    use crate::wire::Writer;
    use plank_nbt::Compound;

    struct ReadsAll;

    impl ClientChecks for ReadsAll {
        fn selector(&self, _: &str) -> bool {
            true
        }
        fn nbt_path(&self, _: &str) -> bool {
            true
        }
        fn block_pos(&self, _: &str) -> bool {
            true
        }
        fn link(&self, _: &str) -> bool {
            true
        }
        fn item_predicate(&self, _: &Tag) -> Result<()> {
            Ok(())
        }
    }

    /// A stack as stored data holds it, read without limits.
    fn stored(item: &str, component: &str, value: impl Into<Tag>) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        let compound = Compound::new()
            .with("id", item)
            .with("count", 1)
            .with("components", Compound::new().with(component, value.into()));
        ItemStack::from_nbt(&compound).unwrap()
    }

    /// What `validate` makes of `stack` sent by a client.
    fn sent(
        stack: &ItemStack,
        validate: fn(&DelimitedStackRef<'_>, &'static dyn ClientChecks) -> Result<ItemStack>,
    ) -> Result<ItemStack> {
        let values: Vec<(i32, Vec<u8>)> = stack
            .patch()
            .added()
            .map(|(ty, value)| {
                let mut bytes = Vec::new();
                value.write_wire(ty, &mut Writer::new(&mut bytes)).unwrap();
                (i32::from(ty.raw()), bytes)
            })
            .collect();
        let added: Vec<(i32, &[u8])> = values
            .iter()
            .map(|(ty, bytes)| (*ty, bytes.as_slice()))
            .collect();
        validate(
            &DelimitedStackRef {
                count: stack.count(),
                item: i32::from(stack.item().raw()),
                added: &added,
                removed: &[],
            },
            &ReadsAll,
        )
    }

    fn refused(stack: &ItemStack) {
        let error = sent(stack, validate_creative_stack).expect_err("over a limit");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{}", error.message());
        // A stack the player already holds is read in full.
        assert_eq!(
            sent(stack, validate_held_creative_stack).ok().as_ref(),
            Some(stack)
        );
    }

    fn accepted(stack: &ItemStack) {
        assert_eq!(
            sent(stack, validate_creative_stack).ok().as_ref(),
            Some(stack)
        );
    }

    fn floats(n: usize) -> Compound {
        Compound::new().with("floats", Tag::List(vec![Tag::Float(1.0); n]))
    }

    fn slots(items: Vec<Compound>) -> Tag {
        Tag::List(
            (0..)
                .zip(items)
                .map(|(slot, item): (i32, Compound)| {
                    Tag::Compound(Compound::new().with("slot", slot).with("item", item))
                })
                .collect(),
        )
    }

    #[test]
    fn lists_over_their_limits_are_refused() {
        let strings = Compound::new().with(
            "strings",
            Tag::List(vec![Tag::String(String::new()); 70_000]),
        );
        refused(&stored(
            "minecraft:stone",
            "minecraft:custom_model_data",
            strings,
        ));
        let pages = Compound::new()
            .with("title", "t")
            .with("author", "a")
            .with("pages", Tag::List(vec![Tag::String("p".into()); 1000]));
        refused(&stored(
            "minecraft:written_book",
            "minecraft:written_book_content",
            pages,
        ));
        let modifiers: Vec<Tag> = (0..10_000)
            .map(|i| {
                Tag::Compound(
                    Compound::new()
                        .with("type", "minecraft:armor")
                        .with("id", format!("plank:m{i}").as_str())
                        .with("amount", 1.0_f64)
                        .with("operation", "add_value"),
                )
            })
            .collect();
        refused(&stored(
            "minecraft:stone",
            "minecraft:attribute_modifiers",
            Tag::List(modifiers),
        ));
    }

    #[test]
    fn nested_lists_share_one_element_budget() {
        let item = Compound::new()
            .with("id", "minecraft:stone")
            .with("count", 1)
            .with(
                "components",
                Compound::new().with("minecraft:custom_model_data", floats(1000)),
            );
        refused(&stored(
            "minecraft:shulker_box",
            "minecraft:container",
            slots(vec![item; 27]),
        ));
    }

    #[test]
    fn the_largest_ordinary_stacks_are_accepted() {
        accepted(&stored(
            "minecraft:stone",
            "minecraft:lore",
            Tag::List(vec![Tag::String("line".into()); 256]),
        ));
        let page = Tag::String("a".repeat(1024));
        accepted(&stored(
            "minecraft:writable_book",
            "minecraft:writable_book_content",
            Compound::new().with("pages", Tag::List(vec![page; 100])),
        ));
        let sword = Compound::new()
            .with("id", "minecraft:diamond_sword")
            .with("count", 1)
            .with("components", Compound::new().with("minecraft:damage", 3));
        accepted(&stored(
            "minecraft:shulker_box",
            "minecraft:container",
            slots(vec![sword; 27]),
        ));
        let explosion = Tag::Compound(Compound::new().with("shape", "small_ball"));
        accepted(&stored(
            "minecraft:firework_rocket",
            "minecraft:fireworks",
            Compound::new().with("explosions", Tag::List(vec![explosion; 256])),
        ));
    }
}
