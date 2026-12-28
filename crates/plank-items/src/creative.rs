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
//! The decoding runs with the official checks of [`crate::strict`] in force.
//!
//! What Plank does not model yet fails with an unsupported error; the caller leaves such a change
//! out without closing the connection. Every vanilla item is enabled by the default feature flags (the
//! extraction asserts no item sits in an experimental pack), so [`is_item_enabled`] is a
//! constant.

use crate::codec::{Error, Result};
use crate::ops::NbtOps;
use crate::stack::{ItemId, ItemStack};
use crate::strict::{self, ClientChecks};
use crate::wire::{DelimitedStackRef, decode_delimited_stack};

/// Decodes and validates a creative-mode stack. An invalid one is a protocol error (disconnect).
pub fn validate_creative_stack(
    stack: &DelimitedStackRef<'_>,
    checks: &'static dyn ClientChecks,
) -> Result<ItemStack> {
    let decoded = strict::checked(checks, || decode_delimited_stack(stack))?;
    if stack.count > 0 && decoded.is_empty() {
        // A positive count with `air`: the persistent codec refuses air.
        return Err(Error::invalid("Item must not be minecraft:air"));
    }
    if !decoded.is_empty() {
        crate::codec::Codec::encode(&decoded, &NbtOps)?;
    }
    Ok(decoded)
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
