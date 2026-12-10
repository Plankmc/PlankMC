//! `minecraft:villager` (M11e SK-K seam): the species data and its hook table.
//!
//! [`VillagerState`] is the entity-owned state `Villager` and `AbstractVillager` keep: the
//! synched [`VillagerData`] with its finalized flag, the merchant's offers and inventory, the
//! gossip container and the experience and restock clocks. VC implements the kind here and
//! flips `Species::has_runtime_codec` when it is done; until then the saved compound stays
//! opaque and round-trips byte for byte.
pub mod data;

#[cfg(test)]
mod tests;

use plank_nbt::{Compound, Tag};

use crate::entity::data::SynchedData;
use crate::village::gossip::GossipContainer;
use crate::village::offers::MerchantOffers;
use data::{VillagerData, VillagerInventory};

/// `Villager`'s fields (the `AbstractVillager` part first, as its save order).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VillagerState {
    /// `offers` (`Offers`); `None` while the merchant has no list.
    pub offers: Option<MerchantOffers>,
    /// `inventory` (`Inventory`, eight slots).
    pub inventory: VillagerInventory,
    /// `DATA_VILLAGER_DATA` (`VillagerData`).
    pub data: VillagerData,
    /// `DATA_VILLAGER_DATA_FINALIZED` (`VillagerDataFinalized`).
    pub finalized: bool,
    /// `foodLevel` (`FoodLevel`).
    pub food_level: i8,
    /// `gossips` (`Gossips`).
    pub gossips: GossipContainer,
    /// `villagerXp` (`Xp`).
    pub xp: i32,
    /// `lastRestockGameTime` (`LastRestock`).
    pub last_restock: i64,
    /// `lastGossipDecayTime` (`LastGossipDecay`).
    pub last_gossip_decay: i64,
    /// `numberOfRestocksToday` (`RestocksToday`).
    pub restocks_today: i32,
}

impl VillagerState {
    /// `readAdditionalSaveData`: `AbstractVillager`'s offers and inventory, then `Villager`'s
    /// own keys. A `VillagerData` compound (or the finalized flag) marks the data finalized.
    pub fn load(&mut self, nbt: &Compound) {
        self.offers = MerchantOffers::from_nbt(nbt);
        self.inventory.load(nbt);
        let data = nbt.compound("VillagerData");
        if nbt.boolean("VillagerDataFinalized").unwrap_or(false) || data.is_some() {
            self.finalized = true;
            if let Some(data) = data {
                self.data = VillagerData::read(data);
            }
        }
        self.food_level = nbt.byte("FoodLevel").unwrap_or(0);
        self.gossips.load(nbt);
        self.xp = nbt.int("Xp").unwrap_or(0);
        self.last_restock = nbt.long("LastRestock").unwrap_or(0);
        self.last_gossip_decay = nbt.long("LastGossipDecay").unwrap_or(0);
        self.restocks_today = nbt.int("RestocksToday").unwrap_or(0);
    }

    /// `addAdditionalSaveData` in vanilla's order.
    pub fn save(&self, out: &mut Compound) {
        if let Some(offers) = &self.offers {
            offers.write(out);
        }
        self.inventory.save(out);
        out.insert("VillagerData", Tag::Compound(self.data.write()));
        out.insert("VillagerDataFinalized", self.finalized);
        out.insert("FoodLevel", self.food_level);
        self.gossips.save(out);
        out.insert("Xp", self.xp);
        out.insert("LastRestock", self.last_restock);
        out.insert("LastGossipDecay", self.last_gossip_decay);
        out.insert("RestocksToday", self.restocks_today);
    }
}

/// `Villager`'s hooks: VC overrides only the hooks it implements.
pub struct Hooks;

impl super::e1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "Offers",
    "Inventory",
    "VillagerData",
    "VillagerDataFinalized",
    "FoodLevel",
    "Gossips",
    "Xp",
    "LastRestock",
    "LastGossipDecay",
    "RestocksToday",
];

/// The synched values the record decides (VC): the villager data and its finalized flag.
pub fn sync_data(type_id: i32, data: &VillagerState, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
