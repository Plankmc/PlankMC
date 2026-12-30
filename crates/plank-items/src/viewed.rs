//! The form of a stack that others only see, as Paper sends it by default: a `container`
//! arrives empty, `bundle_contents` as paper stacks whose counts stand for the bundle's
//! fullness, and `charged_projectiles` as one arrow or one firework rocket, in the stack
//! and in the stacks its other components hold. The owner's own view (menus, inventory)
//! is the whole stack and does not come through here.
//!
//! A stack with nothing to reduce is not copied. One whose form is still over
//! [`MAX_VIEWED_STACK`] arrives as its item and count only.

#![allow(clippy::disallowed_methods, reason = "a stack with nothing to reduce")]

use std::sync::Arc;

use crate::codec::Result;
use crate::components::container::{BundleContents, ContainerContents};
use crate::components::{ComponentType, ComponentValue};
use crate::wire::{Writer, encode_optional_stack_capped};
use crate::{ComponentPatch, ItemId, ItemStack, ItemStackTemplate};

/// The most bytes of a stack's wire form that others are sent.
pub const MAX_VIEWED_STACK: usize = 1024 * 1024;

/// The stack's wire form (`ItemStack.OPTIONAL_STREAM_CODEC`) for a player who only sees it.
///
/// # Errors
///
/// A component that cannot be written.
pub fn encode_viewed_stack(stack: &ItemStack) -> Result<Vec<u8>> {
    let Some(patch) = viewed_patch(stack.patch()).filter(|_| !stack.is_empty()) else {
        return match encode_optional_stack_capped(stack, MAX_VIEWED_STACK)? {
            Some(bytes) => Ok(bytes),
            None => Ok(bare(stack)),
        };
    };
    let mut out = Vec::new();
    let mut w = Writer::capped(&mut out, MAX_VIEWED_STACK);
    w.var_int(stack.count());
    w.var_int(i32::from(stack.item().raw()));
    let written = patch.write_wire(&mut w);
    if out.len() > MAX_VIEWED_STACK {
        return Ok(bare(stack));
    }
    written.map(|()| out)
}

/// The item and count of a stack that is not empty, with no components.
fn bare(stack: &ItemStack) -> Vec<u8> {
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.var_int(stack.count());
    w.var_int(i32::from(stack.item().raw()));
    // No added and no removed components.
    w.var_int(0);
    w.var_int(0);
    out
}

/// The patch others get, when it differs from `patch`.
pub fn viewed_patch(patch: &ComponentPatch) -> Option<ComponentPatch> {
    let mut reduced: Option<ComponentPatch> = None;
    for (ty, value) in patch.entries() {
        if let Some(value) = value.and_then(|value| viewed_value(ty, value)) {
            reduced.get_or_insert_with(|| patch.clone()).set(ty, value);
        }
    }
    reduced
}

fn viewed_template(template: &ItemStackTemplate) -> Option<ItemStackTemplate> {
    viewed_patch(&template.patch).map(|patch| ItemStackTemplate {
        item: template.item,
        count: template.count,
        patch,
    })
}

/// The replacement of one value, when it has to be replaced.
fn viewed_value(ty: ComponentType, value: &ComponentValue) -> Option<ComponentValue> {
    match value {
        ComponentValue::Container(contents) if !contents.items.is_empty() => {
            Some(ComponentValue::Container(Arc::new(ContainerContents {
                items: Vec::new(),
            })))
        }
        ComponentValue::ChargedProjectiles(items) if ty == ComponentType::CHARGED_PROJECTILES => {
            viewed_projectiles(items)
        }
        ComponentValue::BundleContents(contents) if !contents.is_empty() => viewed_bundle(contents),
        ComponentValue::UseRemainder(held) => {
            viewed_template(held).map(|held| ComponentValue::UseRemainder(Arc::new(held)))
        }
        ComponentValue::SulfurCubeContent(held) => {
            viewed_template(held).map(|held| ComponentValue::SulfurCubeContent(Arc::new(held)))
        }
        ComponentValue::PotDecorations(sides) => {
            let held = [&sides.back, &sides.left, &sides.right, &sides.front];
            let [back, left, right, front] =
                held.map(|side| side.as_ref().and_then(viewed_template));
            if back.is_none() && left.is_none() && right.is_none() && front.is_none() {
                return None;
            }
            let mut reduced = (**sides).clone();
            reduced.back = back.or(reduced.back);
            reduced.left = left.or(reduced.left);
            reduced.right = right.or(reduced.right);
            reduced.front = front.or(reduced.front);
            Some(ComponentValue::PotDecorations(Arc::new(reduced)))
        }
        _ => None,
    }
}

/// One firework rocket if there is one among them, else one arrow.
fn viewed_projectiles(items: &[ItemStackTemplate]) -> Option<ComponentValue> {
    if items.is_empty() {
        return None;
    }
    let firework = ItemId::from_name("minecraft:firework_rocket");
    let shown = if items.iter().any(|t| Some(t.item) == firework) {
        firework
    } else {
        ItemId::from_name("minecraft:arrow")
    }?;
    // Already in that form: a crossbow with one plain arrow.
    if let [only] = items
        && only.item == shown
        && only.count == 1
        && only.patch.is_empty()
    {
        return None;
    }
    Some(ComponentValue::ChargedProjectiles(Arc::new(vec![
        ItemStackTemplate::of(shown),
    ])))
}

/// Paper stacks of at most 64 that add up to the bundle's fullness in sixty-fourths.
fn viewed_bundle(contents: &BundleContents) -> Option<ComponentValue> {
    let paper = ItemId::from_name("minecraft:paper")?;
    let paper_stack = |count: i32| {
        let mut template = ItemStackTemplate::of(paper);
        template.count = count;
        template
    };
    let mut size = bundle_fullness(contents.items());
    let mut shown = Vec::new();
    if size <= 64 {
        shown.push(paper_stack(size.max(1)));
    } else {
        while size > 0 {
            let count = size.min(64);
            shown.push(paper_stack(count));
            size -= count;
        }
    }
    Some(ComponentValue::BundleContents(Arc::new(
        BundleContents::new(shown),
    )))
}

/// `Mth.mulAndTruncate(weight, 64)` of a bundle's contents (`BundleContents.weight`).
fn bundle_fullness(items: &[ItemStackTemplate]) -> i32 {
    let (num, den) = content_weight(items, 0).unwrap_or((1, 1));
    i32::try_from(num.saturating_mul(64) / den.max(1)).unwrap_or(i32::MAX)
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

fn add((an, ad): (u128, u128), (bn, bd): (u128, u128)) -> Option<(u128, u128)> {
    let num = an.checked_mul(bd)?.checked_add(bn.checked_mul(ad)?)?;
    let den = ad.checked_mul(bd)?;
    let g = gcd(num, den);
    Some((num / g, den / g))
}

fn content_weight(items: &[ItemStackTemplate], depth: usize) -> Option<(u128, u128)> {
    if depth > 64 {
        return None;
    }
    let mut total = (0, 1);
    for template in items {
        let one = item_weight(template, depth)?;
        let count = u128::try_from(template.count.max(0)).ok()?;
        total = add(total, (one.0.checked_mul(count)?, one.1))?;
    }
    Some(total)
}

fn item_weight(template: &ItemStackTemplate, depth: usize) -> Option<(u128, u128)> {
    let stack = template.create();
    if let Some(ComponentValue::BundleContents(inner)) = stack.get(ComponentType::BUNDLE_CONTENTS) {
        return add(content_weight(inner.items(), depth + 1)?, (1, 16));
    }
    if matches!(stack.get(ComponentType::BEES), Some(ComponentValue::Bees(bees)) if !bees.is_empty())
    {
        return Some((1, 1));
    }
    Some((1, u128::try_from(stack.max_stack_size().max(1)).ok()?))
}
