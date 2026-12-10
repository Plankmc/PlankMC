//! Trade offers (M11e TR): the villager and wandering-trader offer lists.
//!
//! The SK-K seam reserves the container and its lossless `Offers` codec: the offer compounds
//! stay exactly as stored until TR fills the typed model. In 26.3 `MerchantOffers.CODEC` is
//! `{Recipes: [<offer>, ...]}` and each `MerchantOffer` has the fields `buy`, `buyB` (optional),
//! `sell`, `uses`, `maxUses`, `rewardExp`, `specialPrice`, `demand`, `priceMultiplier` and
//! `xp`. TR owns the offer generation, pricing, selection, restock and protocol.

use plank_nbt::{Compound, Tag};

/// `MerchantOffer`: one trade. TR fills its codec fields and its price rules.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offer {}

/// `MerchantOffers`: the list under the stored `Offers` compound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MerchantOffers {
    /// The stored compound, so keys the codec does not know survive the round trip.
    raw: Compound,
    recipes: Vec<Tag>,
}

impl MerchantOffers {
    /// The `Offers` key of `nbt`, `None` when the merchant's list is null (a fresh
    /// `AbstractVillager` stores nothing until its first offers exist).
    pub fn from_nbt(nbt: &Compound) -> Option<Self> {
        let offers = nbt.compound("Offers")?;
        Some(Self {
            raw: offers.clone(),
            recipes: offers
                .list("Recipes")
                .map_or_else(Vec::new, <[Tag]>::to_vec),
        })
    }

    /// `addAdditionalSaveData`'s `Offers` key; the caller writes it only when the merchant has
    /// offers.
    pub fn write(&self, out: &mut Compound) {
        let mut offers = self.raw.clone();
        offers.insert("Recipes", Tag::List(self.recipes.clone()));
        out.insert("Offers", Tag::Compound(offers));
    }

    /// The stored offer compounds, in list order.
    pub fn recipes(&self) -> &[Tag] {
        &self.recipes
    }

    /// The number of stored offers.
    pub fn len(&self) -> usize {
        self.recipes.len()
    }

    /// Whether no offer is stored.
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }
}
