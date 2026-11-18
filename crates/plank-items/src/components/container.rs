//! Nested stacks: `container`, `bundle_contents`, `charged_projectiles` (`ItemStackTemplate`).
//!
//! * `container` ([`ContainerContents`]): up to 256 slots, each empty or a template. On disk a
//!   list of `{slot, item}` for the filled slots; on the wire the whole slot list with optional
//!   entries (so trailing empty slots survive the wire, and compare, like vanilla's list).
//! * `bundle_contents` and `charged_projectiles`: plain template lists (at most 1024
//!   projectiles).
//!
//! [`validate_contents`] is the nested part of vanilla's `validateStrict`.

use crate::codec::{Codec, Error, MapReader, MapWriter, Result, check_int, check_list_size};
use crate::components::{ComponentType, ComponentValue};
use crate::ops::Ops;
use crate::stack::{ItemStack, ItemStackTemplate};
use crate::wire::{List, Opt, Reader, Same, Wire, WireAs, Writer};

/// Maximum slots of a `container`.
pub const MAX_CONTAINER_SLOTS: usize = 256;
/// Maximum projectiles of `charged_projectiles`.
pub const MAX_PROJECTILES: usize = 1024;

/// `container`: the slots of a container item.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContainerContents {
    /// The slots, in order (`None` is an empty slot).
    pub items: Vec<Option<ItemStackTemplate>>,
}

impl ContainerContents {
    /// The filled slots.
    pub fn non_empty(&self) -> impl Iterator<Item = &ItemStackTemplate> {
        self.items.iter().flatten()
    }
}

impl Codec for ContainerContents {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        check_list_size(self.items.len(), 0, MAX_CONTAINER_SLOTS)?;
        let mut slots = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let Some(item) = item else { continue };
            let mut w = MapWriter::new(ops);
            w.req("slot", &i32::try_from(index).unwrap_or(i32::MAX))?;
            w.req("item", item)?;
            slots.push(w.finish());
        }
        Ok(ops.create_list(slots))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let entries = ops
            .get_list(value)
            .ok_or_else(|| Error::invalid("expected a list"))?;
        check_list_size(entries.len(), 0, MAX_CONTAINER_SLOTS)?;
        let mut slots = Vec::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            let r = MapReader::new(ops, entry).map_err(|e| e.at(format_args!("[{i}]")))?;
            let slot: i32 = r.req("slot").map_err(|e| e.at(format_args!("[{i}]")))?;
            check_int(slot, 0, 255).map_err(|e| e.at(format_args!("[{i}].slot")))?;
            let item: ItemStackTemplate = r.req("item").map_err(|e| e.at(format_args!("[{i}]")))?;
            slots.push((usize::try_from(slot).unwrap_or(0), item));
        }
        let Some(max) = slots.iter().map(|(slot, _)| *slot).max() else {
            return Ok(Self::default());
        };
        let mut items = vec![None; max + 1];
        for (slot, item) in slots {
            items[slot] = Some(item);
        }
        Ok(Self { items })
    }
}

impl Wire for ContainerContents {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        <List<Opt<Same>, MAX_CONTAINER_SLOTS> as WireAs<_>>::write(&self.items, w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            items: <List<Opt<Same>, MAX_CONTAINER_SLOTS> as WireAs<_>>::read(r)?,
        })
    }
}

/// `bundle_contents`: the stacks in a bundle, most recently added first.
pub type BundleContents = Vec<ItemStackTemplate>;

/// `charged_projectiles`: the projectiles loaded in a crossbow (at most 1024).
pub type ChargedProjectiles = Vec<ItemStackTemplate>;

/// The wire codec of `charged_projectiles`.
pub type ProjectilesWire = List<Same, MAX_PROJECTILES>;

/// The wire codec of `bundle_contents`.
pub type BundleWire = List<Same>;

// =============================================================================================
// Strict validation
// =============================================================================================

/// The max stack size of a template (its patch first, then the item's defaults).
fn max_stack_size(template: &ItemStackTemplate) -> i32 {
    match template.patch.entry(ComponentType::MAX_STACK_SIZE) {
        Some(Some(value)) => value.as_int().unwrap_or(1),
        Some(None) => 1,
        None => template.create().max_stack_size(),
    }
}

fn check_sizes<'a>(items: impl IntoIterator<Item = &'a ItemStackTemplate>) -> Result<()> {
    for item in items {
        let max = max_stack_size(item);
        if item.count > max {
            return Err(Error::invalid(format!(
                "Item stack with count of {} was larger than maximum: {max}",
                item.count
            )));
        }
    }
    Ok(())
}

/// An exact fraction kept in lowest terms; operations fail where Java's `Fraction` (32-bit
/// numerator and denominator) would overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fraction {
    num: i64,
    den: i64,
}

const fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    if a < 0 { -a } else { a }
}

impl Fraction {
    const ZERO: Self = Self { num: 0, den: 1 };

    fn new(num: i64, den: i64) -> Result<Self> {
        let g = gcd(num, den).max(1);
        let (num, den) = (num / g, den / g);
        if i32::try_from(num).is_err() || i32::try_from(den).is_err() {
            return Err(Error::invalid("Excessive total bundle weight"));
        }
        Ok(Self { num, den })
    }

    fn add(self, other: Self) -> Result<Self> {
        let num = self.num.checked_mul(other.den).and_then(|a| {
            other
                .num
                .checked_mul(self.den)
                .and_then(|b| a.checked_add(b))
        });
        let den = self.den.checked_mul(other.den);
        match (num, den) {
            (Some(num), Some(den)) => Self::new(num, den),
            _ => Err(Error::invalid("Excessive total bundle weight")),
        }
    }

    fn times(self, count: i32) -> Result<Self> {
        self.num
            .checked_mul(i64::from(count))
            .ok_or_else(|| Error::invalid("Excessive total bundle weight"))
            .and_then(|num| Self::new(num, self.den))
    }
}

fn bundle_of(template: &ItemStackTemplate) -> Option<BundleContents> {
    match template.patch.entry(ComponentType::BUNDLE_CONTENTS) {
        Some(Some(ComponentValue::BundleContents(items))) => Some((**items).clone()),
        Some(_) => None,
        None => match template.create().get(ComponentType::BUNDLE_CONTENTS) {
            Some(ComponentValue::BundleContents(items)) => Some((**items).clone()),
            _ => None,
        },
    }
}

fn has_bees(template: &ItemStackTemplate) -> bool {
    let stack = template.create();
    matches!(stack.get(ComponentType::BEES), Some(ComponentValue::Bees(bees)) if !bees.is_empty())
}

/// The weight of one item of `template` in a bundle (vanilla `BundleContents.getWeight`).
fn item_weight(template: &ItemStackTemplate, depth: usize) -> Result<Fraction> {
    if depth > crate::wire::MAX_CODEC_DEPTH {
        return Err(Error::invalid("bundles nested too deeply"));
    }
    if let Some(inner) = bundle_of(template) {
        return content_weight(&inner, depth + 1)?.add(Fraction { num: 1, den: 16 });
    }
    if has_bees(template) {
        return Ok(Fraction { num: 1, den: 1 });
    }
    Fraction::new(1, i64::from(max_stack_size(template).max(1)))
}

/// The total weight of a bundle's contents (vanilla `computeContentWeight`).
fn content_weight(items: &[ItemStackTemplate], depth: usize) -> Result<Fraction> {
    let mut weight = Fraction::ZERO;
    for item in items {
        weight = weight.add(item_weight(item, depth)?.times(item.count)?)?;
    }
    Ok(weight)
}

/// The nested-stack part of vanilla's `validateStrict`: the stacks in `container`,
/// `bundle_contents` and `charged_projectiles` must not exceed their max stack sizes, and a
/// bundle's total weight must be computable.
pub fn validate_contents(stack: &ItemStack) -> Result<()> {
    if let Some(ComponentValue::Container(contents)) = stack.get(ComponentType::CONTAINER) {
        check_sizes(contents.non_empty())?;
    }
    if let Some(ComponentValue::BundleContents(items)) = stack.get(ComponentType::BUNDLE_CONTENTS) {
        check_sizes(items.iter())?;
        content_weight(items, 0)?;
    }
    if let Some(ComponentValue::ChargedProjectiles(items)) =
        stack.get(ComponentType::CHARGED_PROJECTILES)
    {
        check_sizes(items.iter())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use crate::patch::ComponentPatch;
    use crate::stack::ItemId;
    use serde_json::json;
    use std::sync::Arc;

    fn item(name: &str) -> ItemId {
        ItemId::from_name(name).unwrap()
    }

    #[test]
    fn containers_keep_slot_positions() {
        let contents = round_trip::<ContainerContents>(&json!([
            {"slot": 0, "item": {"id": "minecraft:stone", "count": 3}},
            {"slot": 4, "item": {"id": "minecraft:dirt"}}
        ]));
        assert_eq!(contents.items.len(), 5);
        assert!(contents.items[1].is_none());
        round_trip::<ContainerContents>(&json!([]));
        assert!(
            ContainerContents::decode(&JsonOps, &json!([{"slot": 256, "item": "minecraft:stone"}]))
                .is_err()
        );
        // The bare id form of a template is accepted.
        let bare =
            ContainerContents::decode(&JsonOps, &json!([{"slot": 1, "item": "minecraft:stone"}]))
                .unwrap();
        assert_eq!(bare.items[1], Some(ItemStackTemplate::of(item("stone"))));
    }

    #[test]
    fn strict_validation_checks_nested_counts() {
        let mut patch = ComponentPatch::new();
        patch.set(
            ComponentType::CONTAINER,
            ComponentValue::Container(Arc::new(ContainerContents {
                items: vec![Some(ItemStackTemplate {
                    item: item("diamond_sword"),
                    count: 2,
                    patch: ComponentPatch::EMPTY,
                })],
            })),
        );
        let shulker = ItemStack::new(item("shulker_box"), 1, patch);
        assert!(validate_contents(&shulker).is_err());
        assert!(shulker.validate_strict().is_err());

        let mut patch = ComponentPatch::new();
        patch.set(
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(vec![ItemStackTemplate {
                item: item("stone"),
                count: 64,
                patch: ComponentPatch::EMPTY,
            }])),
        );
        let bundle = ItemStack::new(item("bundle"), 1, patch);
        assert!(validate_contents(&bundle).is_ok());
        assert_eq!(
            content_weight(&[ItemStackTemplate::of(item("ender_pearl"))], 0).ok(),
            Some(Fraction { num: 1, den: 16 })
        );
    }
}
