//! Trade offers (M11e TR): the villager and wandering-trader offer lists.
//!
//! In 26.3 `MerchantOffers.CODEC` is `{Recipes: [<offer>, ...]}` and each `MerchantOffer` has
//! the fields `buy`, `buyB` (optional), `sell`, `uses`, `maxUses`, `rewardExp`,
//! `specialPrice`, `demand`, `priceMultiplier` and `xp`. This module owns the typed offer, its
//! lossless NBT codec (a recipe that does not decode, or does not re-encode, is kept raw and
//! written back unchanged), the adjusted price, and the uses/restock bookkeeping.

use std::collections::BTreeMap;
use std::sync::Arc;

use plank_items::ComponentPatch;
use plank_items::components::records::Enchantments;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::NbtOps;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};

use crate::hooks::{GameHooks, Scope, VillagerReplenishTrade};

/// `ItemCost`: an item, a count and an exact component predicate.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemCost {
    /// The item.
    pub item: ItemId,
    /// The count.
    pub count: i32,
    /// `DataComponentExactPredicate`: exact component values (added entries only).
    pub components: ComponentPatch,
    /// The cached stack (`itemStack`): the item with the predicate's components applied.
    pub stack: ItemStack,
}

impl ItemCost {
    /// `new ItemCost(item, count, components)`: also builds the cached stack.
    pub fn new(item: ItemId, count: i32, components: ComponentPatch) -> Self {
        let stack = ItemStack::new(item, count, components.clone());
        Self {
            item,
            count,
            components,
            stack,
        }
    }

    /// `new ItemCost(item, count)` with no components.
    pub fn simple(item: ItemId, count: i32) -> Self {
        Self::new(item, count, ComponentPatch::EMPTY)
    }

    /// `test(stack)`: the item matches and every exact component holds.
    pub fn test(&self, stack: &ItemStack) -> bool {
        stack.item() == self.item
            && self
                .components
                .entries()
                .all(|(ty, expected)| match expected {
                    Some(expected) => stack.get(ty) == Some(expected),
                    None => stack.get(ty).is_none(),
                })
    }

    /// The cached stack with the count as stored (vanilla `getBaseCostA`).
    pub fn base_stack(&self) -> &ItemStack {
        &self.stack
    }

    /// The persistent form (`ItemCost.CODEC`): `id`, `count` always, `components` when set.
    pub fn to_nbt(&self) -> Compound {
        let mut compound = Compound::new();
        compound.insert("id", self.item.name());
        compound.insert("count", self.count);
        if !self.components.is_empty()
            && let Ok(encoded) = self.components.encode(&NbtOps)
        {
            compound.insert("components", encoded);
        }
        compound
    }

    /// Reads the persistent form.
    pub fn from_nbt(compound: &Compound) -> Result<Self, String> {
        let item = compound
            .string("id")
            .and_then(ItemId::from_name)
            .ok_or("item cost without a known id")?;
        let count = compound.int("count").unwrap_or(1);
        let components = match compound.get("components") {
            None => ComponentPatch::EMPTY,
            Some(tag) => ComponentPatch::decode(&NbtOps, tag)
                .map_err(|error| format!("item cost components: {error}"))?,
        };
        Ok(Self::new(item, count, components))
    }
}

/// `MerchantOffer`: one trade.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// `buy`.
    pub base_cost_a: ItemCost,
    /// `buyB`.
    pub cost_b: Option<ItemCost>,
    /// `sell`.
    pub result: ItemStack,
    /// `uses`.
    pub uses: i32,
    /// `maxUses`.
    pub max_uses: i32,
    /// `rewardExp`.
    pub reward_exp: bool,
    /// `specialPrice`.
    pub special_price_diff: i32,
    /// `demand`.
    pub demand: i32,
    /// `priceMultiplier`.
    pub price_multiplier: f32,
    /// `xp`.
    pub xp: i32,
    /// `Paper.IgnoreDiscounts`: reputation and hero effects leave the price alone.
    pub ignore_discounts: bool,
}

impl Offer {
    /// A freshly generated offer: `uses`, `demand` and `specialPrice` zero, `rewardExp` true.
    pub fn new(
        buy: ItemCost,
        buy_b: Option<ItemCost>,
        result: ItemStack,
        max_uses: i32,
        xp: i32,
        price_multiplier: f32,
    ) -> Self {
        Self {
            base_cost_a: buy,
            cost_b: buy_b,
            result,
            uses: 0,
            max_uses,
            reward_exp: true,
            special_price_diff: 0,
            demand: 0,
            price_multiplier,
            xp,
            ignore_discounts: false,
        }
    }

    /// `getModifiedCostCount(cost)`: the demand and special-price adjustment of a cost.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "Java's int/float arithmetic and (int) floor"
    )]
    pub fn modified_cost_count(&self, cost: &ItemCost) -> i32 {
        let base = cost.count;
        // `Math.max(0, Mth.floor(basePrice * demand * priceMultiplier))`: the int product
        // wraps first, then multiplies the float.
        let scaled = (base.wrapping_mul(self.demand)) as f32 * self.price_multiplier;
        let demand_diff = scaled.floor() as i32;
        base.wrapping_add(demand_diff.max(0))
            .wrapping_add(self.special_price_diff)
            .clamp(1, cost.stack.max_stack_size())
    }

    /// `getCostA`: the first cost with its adjusted count.
    pub fn cost_a(&self) -> ItemStack {
        self.base_cost_a
            .stack
            .copy_with_count(self.modified_cost_count(&self.base_cost_a))
    }

    /// `getCostB`: the second cost's stack (empty when absent).
    pub fn cost_b(&self) -> ItemStack {
        self.cost_b
            .as_ref()
            .map_or(ItemStack::EMPTY, |cost| cost.stack.clone())
    }

    /// `updateDemand`: `demand += uses - (maxUses - uses)`.
    pub fn update_demand(&mut self) {
        self.demand = self
            .demand
            .wrapping_add(self.uses)
            .wrapping_sub(self.max_uses.wrapping_sub(self.uses));
    }

    /// `increaseUses`.
    pub fn increase_uses(&mut self) {
        self.uses += 1;
    }

    /// `resetUses`.
    pub fn reset_uses(&mut self) {
        self.uses = 0;
    }

    /// `isOutOfStock`: every use is taken.
    pub fn is_out_of_stock(&self) -> bool {
        self.uses >= self.max_uses
    }

    /// `needsRestock`: at least one use is taken.
    pub fn needs_restock(&self) -> bool {
        self.uses > 0
    }

    /// `satisfiedBy(buyA, buyB)`: the inputs pay this offer.
    pub fn satisfied_by(&self, buy_a: &ItemStack, buy_b: &ItemStack) -> bool {
        if !self.base_cost_a.test(buy_a)
            || buy_a.count() < self.modified_cost_count(&self.base_cost_a)
        {
            return false;
        }
        match &self.cost_b {
            None => buy_b.is_empty(),
            Some(cost) => cost.test(buy_b) && buy_b.count() >= cost.count,
        }
    }

    /// `take(buyA, buyB)`: pays the offer out of the inputs when they satisfy it.
    pub fn take(&self, buy_a: &mut ItemStack, buy_b: &mut ItemStack) -> bool {
        if !self.satisfied_by(buy_a, buy_b) {
            return false;
        }
        buy_a.shrink(self.cost_a().count());
        if !self.cost_b().is_empty() {
            buy_b.shrink(self.cost_b().count());
        }
        true
    }

    /// The persistent form (`MerchantOffer.CODEC`): defaults are left out.
    pub fn to_nbt(&self) -> Result<Compound, String> {
        let mut compound = Compound::new();
        compound.insert("buy", self.base_cost_a.to_nbt());
        if let Some(cost) = &self.cost_b {
            compound.insert("buyB", cost.to_nbt());
        }
        compound.insert(
            "sell",
            self.result
                .to_nbt()
                .map_err(|error| format!("offer result: {error}"))?,
        );
        if self.uses != 0 {
            compound.insert("uses", self.uses);
        }
        if self.max_uses != 4 {
            compound.insert("maxUses", self.max_uses);
        }
        if !self.reward_exp {
            compound.insert("rewardExp", false);
        }
        if self.special_price_diff != 0 {
            compound.insert("specialPrice", self.special_price_diff);
        }
        if self.demand != 0 {
            compound.insert("demand", self.demand);
        }
        if self.price_multiplier != 0.0 {
            compound.insert("priceMultiplier", self.price_multiplier);
        }
        if self.xp != 1 {
            compound.insert("xp", self.xp);
        }
        if self.ignore_discounts {
            compound.insert("Paper.IgnoreDiscounts", true);
        }
        Ok(compound)
    }

    /// Reads the persistent form.
    pub fn from_nbt(compound: &Compound) -> Result<Self, String> {
        let buy = compound
            .compound("buy")
            .ok_or_else(|| "offer without buy".to_owned())
            .and_then(ItemCost::from_nbt)?;
        let buy_b = compound
            .compound("buyB")
            .map(ItemCost::from_nbt)
            .transpose()?;
        let result = compound
            .compound("sell")
            .ok_or_else(|| "offer without sell".to_owned())
            .and_then(|sell| ItemStack::from_nbt(sell).map_err(|error| error.to_string()))?;
        Ok(Self {
            base_cost_a: buy,
            cost_b: buy_b,
            result,
            uses: compound.int("uses").unwrap_or(0),
            max_uses: compound.int("maxUses").unwrap_or(4),
            reward_exp: compound.boolean("rewardExp").unwrap_or(true),
            special_price_diff: compound.int("specialPrice").unwrap_or(0),
            demand: compound.int("demand").unwrap_or(0),
            price_multiplier: compound.float("priceMultiplier").unwrap_or(0.0),
            xp: compound.int("xp").unwrap_or(1),
            ignore_discounts: compound.boolean("Paper.IgnoreDiscounts").unwrap_or(false),
        })
    }
}

/// One stored recipe: decoded (with its raw tag as the fallback), or raw when its fields
/// include a component Plank cannot read yet (it is written back unchanged).
#[derive(Debug, Clone, PartialEq)]
enum StoredOffer {
    Decoded(Offer, Tag),
    Raw(Tag),
}

/// `MerchantOffers`: the list under the stored `Offers` compound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MerchantOffers {
    /// The stored compound, so keys the codec does not know survive the round trip.
    raw: Compound,
    recipes: Vec<StoredOffer>,
}

impl MerchantOffers {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// The `Offers` key of `nbt`, `None` when the merchant's list is null (a fresh
    /// `AbstractVillager` stores nothing until its first offers exist).
    pub fn from_nbt(nbt: &Compound) -> Option<Self> {
        let offers = nbt.compound("Offers")?;
        let recipes = offers.list("Recipes").map_or_else(Vec::new, |recipes| {
            recipes
                .iter()
                .map(|recipe| match recipe {
                    Tag::Compound(compound) => match Offer::from_nbt(compound) {
                        Ok(offer) => StoredOffer::Decoded(offer, recipe.clone()),
                        Err(_) => StoredOffer::Raw(recipe.clone()),
                    },
                    _ => StoredOffer::Raw(recipe.clone()),
                })
                .collect()
        });
        Some(Self {
            raw: offers.clone(),
            recipes,
        })
    }

    /// `addAdditionalSaveData`'s `Offers` key; the caller writes it only when the merchant has
    /// offers.
    pub fn write(&self, out: &mut Compound) {
        let mut offers = self.raw.clone();
        let recipes: Vec<Tag> = self
            .recipes
            .iter()
            .map(|recipe| match recipe {
                StoredOffer::Decoded(offer, raw) => {
                    offer.to_nbt().map_or_else(|_| raw.clone(), Tag::Compound)
                }
                StoredOffer::Raw(tag) => tag.clone(),
            })
            .collect();
        // `optionalFieldOf("Recipes", List.of())`: an empty list is left out, unless the
        // stored data had the key (kept, so a round trip loses nothing).
        if recipes.is_empty() {
            if self.raw.get("Recipes").is_none() {
                offers.remove("Recipes");
            }
        } else {
            offers.insert("Recipes", Tag::List(recipes));
        }
        out.insert("Offers", Tag::Compound(offers));
    }

    /// Adds one generated offer at the end.
    pub fn push(&mut self, offer: Offer) {
        let raw = offer
            .to_nbt()
            .map_or_else(|_| Tag::Compound(Compound::new()), Tag::Compound);
        self.recipes.push(StoredOffer::Decoded(offer, raw));
    }

    /// The decoded offers, in list order.
    pub fn offers(&self) -> impl Iterator<Item = &Offer> {
        self.recipes.iter().filter_map(|recipe| match recipe {
            StoredOffer::Decoded(offer, _) => Some(offer),
            StoredOffer::Raw(_) => None,
        })
    }

    /// The decoded offers, mutable.
    pub fn offers_mut(&mut self) -> impl Iterator<Item = &mut Offer> {
        self.recipes.iter_mut().filter_map(|recipe| match recipe {
            StoredOffer::Decoded(offer, _) => Some(offer),
            StoredOffer::Raw(_) => None,
        })
    }

    /// The number of stored recipes (decoded or raw).
    pub fn len(&self) -> usize {
        self.recipes.len()
    }

    /// Whether no recipe is stored.
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }

    /// The stored recipes as NBT, in list order (what [`Self::write`] writes).
    pub fn recipes(&self) -> Vec<Tag> {
        self.recipes
            .iter()
            .map(|recipe| match recipe {
                StoredOffer::Decoded(offer, raw) => {
                    offer.to_nbt().map_or_else(|_| raw.clone(), Tag::Compound)
                }
                StoredOffer::Raw(tag) => tag.clone(),
            })
            .collect()
    }

    /// `MerchantOffers.getRecipeFor(buyA, buyB, selectionHint)`: a positive hinted slot
    /// whose offer still takes both payments wins; otherwise the first offer that does.
    pub fn recipe_for(
        &self,
        paid_first: &ItemStack,
        paid_second: &ItemStack,
        hinted_slot: i32,
    ) -> Option<&Offer> {
        if hinted_slot > 0
            && let Ok(slot) = usize::try_from(hinted_slot)
            && let Some(hinted) = self.offers().nth(slot)
            && hinted.satisfied_by(paid_first, paid_second)
        {
            return Some(hinted);
        }
        self.offers()
            .find(|offer| offer.satisfied_by(paid_first, paid_second))
    }

    /// `needsRestock`: any offer has a use taken.
    pub fn needs_restock(&self) -> bool {
        self.offers().any(Offer::needs_restock)
    }

    /// Resets every offer's uses through the replenish hook: the reset happens unless the
    /// event is cancelled (Paper's `VillagerReplenishTradeEvent` wrapping `resetUses` in
    /// both `restock` and `catchUpDemand`).
    fn replenish_reset(&mut self, hooks: &dyn GameHooks, scope: Scope, villager: i32) {
        for (index, offer) in self.offers_mut().enumerate() {
            let Ok(index) = i32::try_from(index) else {
                break;
            };
            let event = VillagerReplenishTrade {
                villager,
                offer: index,
                uses: offer.uses,
            };
            let decision = hooks.ask(|hooks| hooks.villager_replenish_trade(scope, &event));
            if !decision.is_cancelled() {
                offer.reset_uses();
            }
        }
    }

    /// `catchUpDemand`: for the missed restocks of the new day, reset every offer's uses
    /// once (only when at least one restock was missed), then run the demand update once
    /// per missed restock. No missed restocks means no touches at all.
    pub fn catch_up_demand(
        &mut self,
        missed: i32,
        hooks: &dyn GameHooks,
        scope: Scope,
        villager: i32,
    ) {
        if missed > 0 {
            self.replenish_reset(hooks, scope, villager);
        }
        for _ in 0..missed {
            for offer in self.offers_mut() {
                offer.update_demand();
            }
        }
    }

    /// `restock`: update demand, then reset every offer's uses through the replenish
    /// hook. A cancel skips that offer; anything else (allow or modify) resets in full —
    /// Paper's event wraps `resetUses` in a cancellation check and never reads a bonus.
    pub fn restock(&mut self, hooks: &dyn GameHooks, scope: Scope, villager: i32) {
        for offer in self.offers_mut() {
            offer.update_demand();
        }
        self.replenish_reset(hooks, scope, villager);
    }
}

/// The enchantment levels of `stack`'s `enchantments` or `stored_enchantments`.
pub fn enchantment_levels(stack: &ItemStack, ty: ComponentType) -> BTreeMap<u32, i32> {
    match stack.get(ty) {
        Some(ComponentValue::Enchantments(enchantments)) => enchantments
            .levels
            .iter()
            .map(|(enchantment, level)| (enchantment.id(), *level))
            .collect(),
        _ => BTreeMap::new(),
    }
}

/// Sets the enchantment map of `stack`'s `enchantments` or `stored_enchantments`, merging
/// each entry at the higher level (`ItemEnchantments.Mutable.upgrade`).
pub fn merge_enchantments(stack: &mut ItemStack, ty: ComponentType, entries: &[(u32, i32)]) {
    let mut levels = match stack.get(ty) {
        Some(ComponentValue::Enchantments(enchantments)) => enchantments.levels.clone(),
        _ => BTreeMap::new(),
    };
    for (id, level) in entries {
        let Some(enchantment) =
            plank_items::registry::Ref::<plank_items::registry::Enchantments>::from_id(*id)
        else {
            continue;
        };
        let old = levels.get(&enchantment).copied().unwrap_or(0);
        levels.insert(enchantment, (*level).max(old));
    }
    stack.set(
        ty,
        ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
    );
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};

    use super::{ItemCost, MerchantOffers, Offer};

    /// Three offers identified by their xp: an emerald trade, a second emerald trade and a
    /// wheat-and-emerald trade.
    fn three_offers() -> MerchantOffers {
        plank_mojang::testing::install_registries().expect("official server jar");
        let emerald = ItemId::from_name("minecraft:emerald").expect("emerald");
        let wheat = ItemId::from_name("minecraft:wheat").expect("wheat");
        let bread = ItemId::from_name("minecraft:bread").expect("bread");
        let cookie = ItemId::from_name("minecraft:cookie").expect("cookie");
        let apple = ItemId::from_name("minecraft:apple").expect("apple");
        let mut offers = MerchantOffers::new();
        offers.push(Offer::new(
            ItemCost::simple(emerald, 1),
            None,
            ItemStack::of(bread, 1),
            12,
            10,
            0.05,
        ));
        offers.push(Offer::new(
            ItemCost::simple(emerald, 1),
            None,
            ItemStack::of(cookie, 2),
            12,
            20,
            0.05,
        ));
        offers.push(Offer::new(
            ItemCost::simple(wheat, 3),
            Some(ItemCost::simple(emerald, 1)),
            ItemStack::of(apple, 1),
            12,
            30,
            0.05,
        ));
        offers
    }

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).expect("a known item"), count)
    }

    /// The xp of the offer `recipe_for` picks, as the identity of the picked offer.
    fn picked_xp(
        offers: &MerchantOffers,
        paid_a: &ItemStack,
        paid_b: &ItemStack,
        hint: i32,
    ) -> Option<i32> {
        offers
            .recipe_for(paid_a, paid_b, hint)
            .map(|offer| offer.xp)
    }

    #[test]
    fn recipe_for_prefers_a_matching_hint_over_an_earlier_match() {
        let offers = three_offers();
        let emerald = stack("minecraft:emerald", 1);
        // Both emerald offers match; a positive in-range hint wins over the first match.
        assert_eq!(picked_xp(&offers, &emerald, &ItemStack::EMPTY, 1), Some(20));
        assert_eq!(picked_xp(&offers, &emerald, &ItemStack::EMPTY, 2), Some(10));
        assert_eq!(
            picked_xp(&offers, &emerald, &ItemStack::EMPTY, 99),
            Some(10)
        );
        assert_eq!(picked_xp(&offers, &emerald, &ItemStack::EMPTY, 0), Some(10));
        assert_eq!(
            picked_xp(&offers, &emerald, &ItemStack::EMPTY, -3),
            Some(10)
        );
    }

    #[test]
    fn recipe_for_hint_must_satisfy_both_buys() {
        let offers = three_offers();
        let wheat = stack("minecraft:wheat", 3);
        let emerald = stack("minecraft:emerald", 1);
        // The hinted wheat trade needs its second buy too.
        assert_eq!(picked_xp(&offers, &wheat, &ItemStack::EMPTY, 2), None);
        assert_eq!(picked_xp(&offers, &wheat, &emerald, 2), Some(30));
        // The same match is found from the fallback scan under a wrong hint.
        assert_eq!(picked_xp(&offers, &wheat, &emerald, 1), Some(30));
        let stone = stack("minecraft:stone", 1);
        assert_eq!(picked_xp(&offers, &stone, &ItemStack::EMPTY, 1), None);
    }
}
