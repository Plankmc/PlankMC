//! `minecraft:wandering_trader` (M11e SK-K seam): the species data and its hook table.
//!
//! [`TraderState`] is the entity-owned state: the merchant's offers and inventory (eight
//! slots, shared with the villager), the despawn delay and the wander target. WT implements
//! the kind here and flips `Species::has_runtime_codec` when it is done; until then the saved
//! compound stays opaque and round-trips byte for byte.
#[cfg(test)]
mod tests;

use plank_nbt::Compound;
use plank_types::BlockPos;

use super::villager::data::VillagerInventory;
use crate::entity::data::SynchedData;
use crate::village::offers::MerchantOffers;

/// `WanderingTrader`'s fields (the `AbstractVillager` part first).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraderState {
    /// `offers` (`Offers`); `None` while the merchant has no list.
    pub offers: Option<MerchantOffers>,
    /// `inventory` (`Inventory`, eight slots).
    pub inventory: VillagerInventory,
    /// `despawnDelay` (`DespawnDelay`).
    pub despawn_delay: i32,
    /// `wander_target` (`wander_target`), the position its wander goal heads to.
    pub wander_target: Option<BlockPos>,
}

impl TraderState {
    /// `readAdditionalSaveData`: `AbstractVillager`'s offers and inventory, then
    /// `WanderingTrader`'s own keys.
    pub fn load(&mut self, nbt: &Compound) {
        self.offers = MerchantOffers::from_nbt(nbt);
        self.inventory.load(nbt);
        self.despawn_delay = nbt.int("DespawnDelay").unwrap_or(0);
        self.wander_target = match nbt.int_array("wander_target") {
            Some([x, y, z]) => Some(BlockPos::new(*x, *y, *z)),
            _ => None,
        };
    }

    /// `addAdditionalSaveData` in vanilla's order.
    pub fn save(&self, out: &mut Compound) {
        if let Some(offers) = &self.offers {
            offers.write(out);
        }
        self.inventory.save(out);
        out.insert("DespawnDelay", self.despawn_delay);
        if let Some(target) = self.wander_target {
            out.insert(
                "wander_target",
                plank_nbt::Tag::IntArray(vec![target.x, target.y, target.z]),
            );
        }
    }
}

/// `WanderingTrader`'s hooks: WT overrides only the hooks it implements.
pub struct Hooks;

impl super::e1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Offers", "Inventory", "DespawnDelay", "wander_target"];

/// The synched values the record decides (WT).
pub fn sync_data(type_id: i32, data: &TraderState, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
