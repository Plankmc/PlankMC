//! Nested stacks: `container`, `bundle_contents`, `charged_projectiles` (`ItemStackTemplate`).
//!
//! * `container` ([`ContainerContents`]): up to 256 slots, each empty or a template. On disk a
//!   list of `{slot, item}` for the filled slots; on the wire the whole slot list with optional
//!   entries (so trailing empty slots survive the wire, and compare, like vanilla's list).
//! * `bundle_contents` ([`BundleContents`]): template list plus the selected entry (in memory
//!   only) and `charged_projectiles`: plain template lists (at most 1024 projectiles).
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
/// Maximum entries of `bundle_contents` (Paper's codec limit; vanilla has none).
pub const MAX_BUNDLE_ITEMS: usize = 256;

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

/// `bundle_contents`: the stacks in a bundle, most recently added first, and the selected
/// entry (vanilla `BundleContents.items` and `selectedItem`).
///
/// The selected entry is in-memory server state: vanilla's codec, stream codec, `equals` and
/// `hashCode` all leave it out (the client keeps its own selection and tells the server about
/// it with `bundle_item_selected`), so two values with the same items are equal.
#[derive(Debug, Clone)]
pub struct BundleContents {
    /// The stacks, most recently added first.
    items: Vec<ItemStackTemplate>,
    /// The selected entry index (−1 for none).
    selected: i32,
}

impl BundleContents {
    /// Empty contents with nothing selected (vanilla `EMPTY`).
    pub const EMPTY: Self = Self {
        items: Vec::new(),
        selected: -1,
    };

    /// The contents of `items` with nothing selected (the codec's constructor).
    pub fn new(items: Vec<ItemStackTemplate>) -> Self {
        Self {
            items,
            selected: -1,
        }
    }

    /// The stacks, most recently added first.
    pub fn items(&self) -> &[ItemStackTemplate] {
        &self.items
    }

    /// Takes the stacks out, leaving the selection as it is.
    pub fn into_items(self) -> Vec<ItemStackTemplate> {
        self.items
    }

    /// The selected entry index (−1 for none).
    pub const fn selected(&self) -> i32 {
        self.selected
    }

    /// The selected entry, when the index is in bounds (vanilla `getSelectedItem`).
    pub fn selected_item(&self) -> Option<&ItemStackTemplate> {
        usize::try_from(self.selected)
            .ok()
            .and_then(|index| self.items.get(index))
    }

    /// `toggleSelectedItem`: selects `selected` unless it is out of bounds or already
    /// selected, in which case nothing stays selected.
    pub fn toggle_selected(&mut self, selected: i32) {
        let in_bounds = usize::try_from(selected).is_ok_and(|index| index < self.items.len());
        self.selected = if self.selected != selected && in_bounds {
            selected
        } else {
            -1
        };
    }

    /// Whether the bundle holds nothing.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of stacks.
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

impl Default for BundleContents {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl PartialEq for BundleContents {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl Eq for BundleContents {}

impl Codec for BundleContents {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        check_list_size(self.items.len(), 0, MAX_BUNDLE_ITEMS)?;
        self.items.encode(ops)
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let items = Vec::decode(ops, value)?;
        check_list_size(items.len(), 0, MAX_BUNDLE_ITEMS)?;
        Ok(Self::new(items))
    }
}

impl Wire for BundleContents {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        <BundleWire as WireAs<Vec<ItemStackTemplate>>>::write(&self.items, w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self::new(<BundleWire as WireAs<_>>::read(r)?))
    }
}

/// `charged_projectiles`: the projectiles loaded in a crossbow (at most 1024).
pub type ChargedProjectiles = Vec<ItemStackTemplate>;

/// The wire codec of `charged_projectiles`.
pub type ProjectilesWire = List<Same, MAX_PROJECTILES>;

/// The wire codec of `bundle_contents` (Paper's 256-entry limit).
pub type BundleWire = List<Same, MAX_BUNDLE_ITEMS>;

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
    const ONE: Self = Self { num: 1, den: 1 };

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

    fn subtract(self, other: Self) -> Result<Self> {
        let num = self.num.checked_mul(other.den).and_then(|a| {
            other
                .num
                .checked_mul(self.den)
                .and_then(|b| a.checked_sub(b))
        });
        let den = self.den.checked_mul(other.den);
        match (num, den) {
            (Some(num), Some(den)) => Self::new(num, den),
            _ => Err(Error::invalid("Excessive total bundle weight")),
        }
    }

    fn divide(self, other: Self) -> Result<Self> {
        let num = self.num.checked_mul(other.den);
        let den = self.den.checked_mul(other.num);
        match (num, den) {
            (Some(num), Some(den)) if den != 0 => Self::new(num, den),
            _ => Err(Error::invalid("Excessive total bundle weight")),
        }
    }

    /// `Fraction.intValue`: truncation toward zero.
    fn int_value(self) -> i64 {
        self.num / self.den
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
        Some(Some(ComponentValue::BundleContents(contents))) => Some((**contents).clone()),
        Some(_) => None,
        None => match template.create().get(ComponentType::BUNDLE_CONTENTS) {
            Some(ComponentValue::BundleContents(contents)) => Some((**contents).clone()),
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
        return content_weight(inner.items(), depth + 1)?.add(Fraction { num: 1, den: 16 });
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
    if let Some(ComponentValue::BundleContents(contents)) =
        stack.get(ComponentType::BUNDLE_CONTENTS)
    {
        check_sizes(contents.items().iter())?;
        content_weight(contents.items(), 0)?;
    }
    if let Some(ComponentValue::ChargedProjectiles(items)) =
        stack.get(ComponentType::CHARGED_PROJECTILES)
    {
        check_sizes(items.iter())?;
    }
    Ok(())
}

// =============================================================================================
// Bundle contents (BundleContents.Mutable)
// =============================================================================================

/// Whether a stack may go into a bundle (`BundleContents.canItemBeInBundle`): not empty and
/// the item may be stored inside container items.
pub fn can_item_be_in_bundle(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && plank_data::items::item(stack.item().raw())
            .is_some_and(|item| item.fits_inside_container_items)
}

/// The weight of one item of `stack` in a bundle (`BundleContents.getWeight`).
fn stack_weight(stack: &ItemStack) -> Result<Fraction> {
    let template =
        ItemStackTemplate::from_stack(stack).ok_or_else(|| Error::invalid("empty stack"))?;
    item_weight(&template, 0)
}

/// A bundle's contents being changed (`BundleContents.Mutable`): the stacks, their total
/// weight (one bundle holds a weight of at most one) and the selected item index.
#[derive(Debug, Clone, PartialEq)]
pub struct MutableBundle {
    items: Vec<ItemStack>,
    weight: Fraction,
    selected: i32,
}

impl MutableBundle {
    /// The mutable contents of `contents`; empty when their weight cannot be computed
    /// (vanilla `asMutable`, which keeps the selection otherwise).
    pub fn from_contents(contents: &BundleContents) -> Self {
        match content_weight(contents.items(), 0) {
            Ok(weight) => Self {
                items: contents
                    .items()
                    .iter()
                    .map(ItemStackTemplate::create)
                    .collect(),
                weight,
                selected: contents.selected(),
            },
            Err(_) => Self {
                items: Vec::new(),
                weight: Fraction::ZERO,
                selected: -1,
            },
        }
    }

    /// Whether the bundle holds nothing.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The selected item index (−1 for none).
    pub fn selected(&self) -> i32 {
        self.selected
    }

    /// `getMaxAmountToAdd`: how many items of `stack`'s weight still fit.
    fn max_amount_to_add(&self, item_weight: Fraction) -> i32 {
        let Ok(remaining) = Fraction::ONE.subtract(self.weight) else {
            return 0;
        };
        let Ok(amount) = remaining.divide(item_weight) else {
            return 0;
        };
        i32::try_from(amount.int_value()).unwrap_or(i32::MAX).max(0)
    }

    /// How many items of `stack` fit (0 when the item cannot go in or the weight is
    /// excessive).
    pub fn max_insertable(&self, stack: &ItemStack) -> i32 {
        if !can_item_be_in_bundle(stack) {
            return 0;
        }
        match stack_weight(stack) {
            Ok(weight) => self.max_amount_to_add(weight),
            Err(_) => 0,
        }
    }

    /// `tryInsert`: moves as many items of `stack` in as fit, shrinking it; returns how many.
    pub fn try_insert(&mut self, stack: &mut ItemStack) -> i32 {
        if !can_item_be_in_bundle(stack) {
            return 0;
        }
        let Ok(item_weight) = stack_weight(stack) else {
            return 0;
        };
        let amount = stack.count().min(self.max_amount_to_add(item_weight));
        if amount == 0 {
            return 0;
        }
        let Ok(added) = item_weight.times(amount) else {
            return 0;
        };
        let Ok(weight) = self.weight.add(added) else {
            return 0;
        };
        self.weight = weight;
        let index = if stack.max_stack_size() > 1 {
            self.items
                .iter()
                .position(|item| item.is_same_item_same_components(stack))
        } else {
            None
        };
        if let Some(index) = index {
            let removed = self.items.remove(index);
            let merged = removed.copy_with_count(removed.count() + amount);
            stack.shrink(amount);
            self.items.insert(0, merged);
        } else {
            let part = stack.split(amount);
            self.items.insert(0, part);
        }
        amount
    }

    /// `removeOne`: takes the selected stack (the first when none is selected).
    pub fn remove_one(&mut self) -> Option<ItemStack> {
        if self.items.is_empty() {
            return None;
        }
        let index = match usize::try_from(self.selected) {
            Ok(selected) if selected < self.items.len() => selected,
            _ => 0,
        };
        let taken = self.items.remove(index);
        self.release_weight(&taken);
        self.toggle_selected(-1);
        Some(taken)
    }

    /// Gives back the weight `stack` took up; unchanged when it has none to compute.
    fn release_weight(&mut self, stack: &ItemStack) {
        let freed = stack_weight(stack).and_then(|each| each.times(stack.count()));
        if let Ok(left) = freed.and_then(|freed| self.weight.subtract(freed)) {
            self.weight = left;
        }
    }

    /// `toggleSelectedItem`: selects `selected` unless it is out of bounds or already
    /// selected, in which case nothing stays selected.
    pub fn toggle_selected(&mut self, selected: i32) {
        let in_bounds = usize::try_from(selected).is_ok_and(|index| index < self.items.len());
        self.selected = if self.selected != selected && in_bounds {
            selected
        } else {
            -1
        };
    }

    /// `toImmutable` (merging identical stacks first): the contents as templates, keeping
    /// the selection.
    pub fn to_contents(&self) -> BundleContents {
        let mut items = self.items.clone();
        let mut index = 0;
        while index < items.len() {
            if items[index].is_empty() {
                items.remove(index);
                continue;
            }
            let found = (items[index].max_stack_size() > 1).then(|| {
                items
                    .iter()
                    .enumerate()
                    .skip(index + 1)
                    .find(|(_, other)| other.is_same_item_same_components(&items[index]))
                    .map(|(at, _)| at)
            });
            match found.flatten() {
                Some(at) => {
                    let merged = items[index].count() + items[at].count();
                    items[at] = items[index].copy_with_count(merged);
                    items.remove(index);
                }
                None => index += 1,
            }
        }
        let items = items
            .iter()
            .filter_map(ItemStackTemplate::from_stack)
            .collect();
        BundleContents {
            items,
            selected: self.selected,
        }
    }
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
    fn bundle_selection_is_neither_encoded_nor_compared() {
        let stone = ItemStackTemplate::of(item("stone"));
        let dirt = ItemStackTemplate::of(item("dirt"));
        let mut contents = BundleContents::new(vec![stone.clone(), dirt.clone()]);
        contents.toggle_selected(1);
        assert_eq!(contents.selected(), 1);
        assert_eq!(contents.selected_item(), Some(&dirt));
        // The codec writes the items only (the client tracks its own selection).
        assert_eq!(
            contents.encode(&JsonOps).unwrap(),
            vec![stone.clone(), dirt.clone()].encode(&JsonOps).unwrap()
        );
        // Equality ignores it (vanilla's equals).
        assert_eq!(contents, BundleContents::new(vec![stone, dirt.clone()]));
        // So does the wire form.
        let mut bytes = Vec::new();
        contents.write(&mut Writer::new(&mut bytes)).unwrap();
        let read = BundleContents::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(read.selected(), -1);
        assert_eq!(read.items(), &[ItemStackTemplate::of(item("stone")), dirt]);
    }

    #[test]
    fn bundle_contents_are_capped_at_256() {
        let too_many = BundleContents::new(vec![
            ItemStackTemplate::of(item("stone"));
            MAX_BUNDLE_ITEMS + 1
        ]);
        assert!(too_many.encode(&JsonOps).is_err());
        let mut bytes = Vec::new();
        assert!(too_many.write(&mut Writer::new(&mut bytes)).is_err());
        let full =
            BundleContents::new(vec![ItemStackTemplate::of(item("stone")); MAX_BUNDLE_ITEMS]);
        assert!(full.encode(&JsonOps).is_ok());
        let mut bytes = Vec::new();
        full.write(&mut Writer::new(&mut bytes)).unwrap();
        assert_eq!(
            BundleContents::read(&mut Reader::new(&bytes)).unwrap(),
            full
        );
    }

    #[test]
    fn mutable_bundle_takes_the_selected_entry() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut contents = BundleContents::new(vec![
            ItemStackTemplate::of(item("dirt")),
            ItemStackTemplate::of(item("stone")),
        ]);
        contents.toggle_selected(1);
        let mut mutable = MutableBundle::from_contents(&contents);
        assert_eq!(mutable.selected(), 1);
        let taken = mutable.remove_one().unwrap();
        assert_eq!(taken.item(), item("stone"));
        assert_eq!(mutable.selected(), -1);
        // Selecting the same index again deselects; an out-of-bounds index selects nothing.
        mutable.toggle_selected(0);
        mutable.toggle_selected(0);
        assert_eq!(mutable.selected(), -1);
        mutable.toggle_selected(5);
        assert_eq!(mutable.selected(), -1);
        // toImmutable keeps the selection.
        mutable.toggle_selected(0);
        assert_eq!(mutable.to_contents().selected(), 0);
    }

    #[test]
    fn strict_validation_checks_nested_counts() {
        plank_mojang::testing::install_registries().expect("official server jar");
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
            ComponentValue::BundleContents(Arc::new(BundleContents::new(vec![
                ItemStackTemplate {
                    item: item("stone"),
                    count: 64,
                    patch: ComponentPatch::EMPTY,
                },
            ]))),
        );
        let bundle = ItemStack::new(item("bundle"), 1, patch);
        assert!(validate_contents(&bundle).is_ok());
        assert_eq!(
            content_weight(&[ItemStackTemplate::of(item("ender_pearl"))], 0).ok(),
            Some(Fraction { num: 1, den: 16 })
        );
    }

    #[test]
    fn mutable_bundle_removal_falls_back_to_the_first_entry_and_frees_its_weight() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let pearls = ItemStackTemplate {
            item: item("ender_pearl"),
            count: 3,
            patch: ComponentPatch::EMPTY,
        };
        let entries = vec![
            pearls.clone(),
            ItemStackTemplate::of(item("dirt")),
            ItemStackTemplate::of(item("stone")),
        ];
        let weight = |entries: &[ItemStackTemplate]| {
            MutableBundle::from_contents(&BundleContents::new(entries.to_vec())).weight
        };
        for selected in [-1, 3, i32::MIN] {
            let mut mutable = MutableBundle::from_contents(&BundleContents::new(entries.clone()));
            mutable.selected = selected;
            let taken = mutable.remove_one().unwrap();
            assert_eq!((taken.item(), taken.count()), (item("ender_pearl"), 3));
            assert_eq!(mutable.selected(), -1);
            assert_eq!(mutable.weight, weight(&entries[1..]));
        }
        let mut empty = MutableBundle::from_contents(&BundleContents::new(Vec::new()));
        assert!(empty.remove_one().is_none());
    }
}
