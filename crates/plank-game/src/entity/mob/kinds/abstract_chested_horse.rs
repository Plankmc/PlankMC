//! The `AbstractChestedHorse` base (M11d HC): the chest flag of a donkey, mule or llama and
//! the saved chest inventory.
//!
//! **Chest** (`ChestedHorse`, synched `DATA_ID_CHEST`): a chest is equipped by using a chest
//! item on a tamed, adult, unchested donkey or mule ([`equip_chest`]); it gives the mount
//! [`CHEST_COLUMNS`] columns of three rows ([`ChestData::columns`]) and lets its inventory
//! open in the mount screen. [`ChestData::load`] and [`ChestData::save`] keep the stub's
//! flag-only codec; [`ChestData::load_inventory`] and [`ChestData::save_inventory`] are the
//! `Items` list around it.
//!
//! **Inventory**: the chest stacks live in the horse base's [`MobInventory`] from slot 0
//! (the saddle and the body armour are equipment, not inventory slots in Plank: HA's mount
//! menu reads them from the equipment), so the saved `Slot` bytes are the vanilla ones and
//! the mount menu can lend the inventory directly. The list is written only while chested,
//! even when empty; a malformed entry stays locked in its slot (the shared container rule).
//!
//! [`ChestData`] is embedded by HC's donkey and mule and by LL's llama (its slot count
//! follows the llama's strength).
use plank_nbt::Compound;

use super::super::inventory::MobInventory;

#[cfg(test)]
pub(crate) mod test_support;

/// `AbstractChestedHorse.getInventoryColumns()` with a chest.
pub const CHEST_COLUMNS: usize = 5;

/// `AbstractChestedHorse`'s fields: the chest flag and its inventory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChestData {
    /// `hasChest()`: the `DATA_ID_CHEST` flag.
    pub chested: bool,
}

impl ChestData {
    /// `AbstractChestedHorse.readAdditionalSaveData`'s flag (`ChestedHorse`).
    pub fn load(&mut self, nbt: &Compound) {
        self.chested = nbt.boolean("ChestedHorse").unwrap_or(false);
    }

    /// `AbstractChestedHorse.addAdditionalSaveData`'s flag (`ChestedHorse`).
    pub fn save(&self, out: &mut Compound) {
        out.insert("ChestedHorse", self.chested);
    }

    /// The `Items` list of a chested horse into `inventory` (the inventory is first emptied,
    /// as `createInventory` does); the number of entries kept locked. Nothing without a chest.
    pub fn load_inventory(&self, nbt: &Compound, inventory: &mut MobInventory) -> usize {
        for slot in 0..inventory.slots().len() {
            inventory.set(slot, plank_items::ItemSlot::Empty);
        }
        if !self.chested {
            return 0;
        }
        let size = inventory.slots().len();
        let (loaded, locked) = MobInventory::decode(nbt, size);
        for slot in 0..size {
            inventory.set(slot, loaded.get(slot).clone());
        }
        locked
    }

    /// `AbstractChestedHorse.addAdditionalSaveData`'s `Items` list: only while chested (an
    /// empty list is written then).
    pub fn save_inventory(&self, out: &mut Compound, inventory: &MobInventory) {
        if self.chested {
            // A save cannot fail on a list write; the error is the item codec's, unreachable
            // for slots the container already holds.
            let _ = inventory.save(out, false);
        }
    }

    /// `getInventoryColumns()`: five with a chest, none without.
    pub const fn columns(&self) -> usize {
        if self.chested { CHEST_COLUMNS } else { 0 }
    }

    /// `setChest(flag)` with `createInventory`: the inventory is emptied when the chest goes.
    pub fn set_chest(&mut self, chested: bool, inventory: &mut MobInventory) {
        self.chested = chested;
        if !chested {
            for slot in 0..inventory.slots().len() {
                inventory.set(slot, plank_items::ItemSlot::Empty);
            }
        }
    }

    /// `getSlot(499)`'s get: a chest item while chested.
    pub fn slot_item(&self) -> Option<plank_items::ItemStack> {
        if !self.chested {
            return None;
        }
        let chest = plank_items::ItemId::from_name("minecraft:chest")?;
        Some(plank_items::ItemStack::of(chest, 1))
    }
}

/// The chest of the donkey or mule `mob`.
pub fn chest_of(mob: &super::super::Mob) -> Option<&ChestData> {
    match &mob.species {
        super::super::species::Species::Donkey(data) => Some(&data.chest),
        super::super::species::Species::Mule(data) => Some(&data.chest),
        _ => None,
    }
}

/// The chest of the donkey or mule `mob`, mutable.
fn chest_of_mut(mob: &mut super::super::Mob) -> Option<&mut ChestData> {
    match &mut mob.species {
        super::super::species::Species::Donkey(data) => Some(&mut data.chest),
        super::super::species::Species::Mule(data) => Some(&mut data.chest),
        _ => None,
    }
}

/// `AbstractChestedHorse.equipChest`: the chest flag, the pack inventory and the chest sound
/// with the drawn pitch (the caller consumes the item when the interaction result consumes
/// the action).
pub fn equip_chest(cx: &mut super::super::MobCtx<'_>, item: plank_items::ItemId) {
    if item.name() != "minecraft:chest" {
        return;
    }
    {
        let Some(chest) = chest_of_mut(cx.mob_mut()) else {
            return;
        };
        if chest.chested {
            return;
        }
        chest.chested = true;
    }
    let pitch = {
        let e = cx.e();
        (e.next_float() - e.next_float()) * 0.2 + 1.0
    };
    let mule = crate::entity::types::type_id("minecraft:mule");
    let sound = if mule == Some(cx.type_id()) {
        "minecraft:entity.mule.chest"
    } else {
        "minecraft:entity.donkey.chest"
    };
    if let Some(sound) = super::super::sounds::sound_id(sound) {
        cx.sound(sound, 1.0, pitch);
    }
    refresh(cx);
}

/// Takes the mount inventory of the stored mob `id` out of the entity store (the mount menu
/// lends it): a donkey's or mule's, `None` for any other kind. The record keeps an empty one
/// until [`put_inventory`].
pub fn take_inventory(
    store: &mut crate::entity::store::EntityStore,
    id: i32,
) -> Option<MobInventory> {
    let crate::entity::EntityKind::Mob(mob) = &mut store.get_mut(id)?.kind else {
        return None;
    };
    match &mut mob.species {
        super::super::species::Species::Donkey(data) => Some(std::mem::replace(
            &mut data.horse.inventory,
            MobInventory::horse(),
        )),
        super::super::species::Species::Mule(data) => Some(std::mem::replace(
            &mut data.horse.inventory,
            MobInventory::horse(),
        )),
        _ => None,
    }
}

/// Puts the mount inventory taken by [`take_inventory`] back into the stored mob `id`.
pub fn put_inventory(
    store: &mut crate::entity::store::EntityStore,
    id: i32,
    inventory: MobInventory,
) {
    let Some(entity) = store.get_mut(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    match &mut mob.species {
        super::super::species::Species::Donkey(data) => data.horse.inventory = inventory,
        super::super::species::Species::Mule(data) => data.horse.inventory = inventory,
        _ => {}
    }
}

/// `AbstractChestedHorse.finalizeSpawn` through `AbstractHorse`'s: the group data (an
/// `AgeableMobGroupData(0.2)` when empty), the maximum-health draw only, the ageable part and
/// `Mob`'s.
pub(crate) fn finalize(
    fin: &mut super::super::spawn::Finalize<'_, '_>,
    group: &mut super::super::spawn::SpawnGroupData,
) {
    use super::super::spawn::AgeableGroup;
    if group.ageable.is_none() {
        group.ageable = Some(AgeableGroup {
            baby_chance: 0.2,
            ..AgeableGroup::default()
        });
    }
    let (random, mob) = fin.level_and_mob();
    let health = super::abstract_horse::generate_max_health(random);
    mob.living
        .attributes
        .set_base(super::abstract_horse::names::MAX_HEALTH, f64::from(health));
    fin.ageable(group);
    fin.mob_part();
}

/// Writes the chest synched value (`DATA_ID_CHEST`, the default left unset).
pub fn sync_data(type_id: i32, data: &ChestData, synched: &mut crate::entity::data::SynchedData) {
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_ID_CHEST") {
        if data.chested {
            synched.set(slot, crate::entity::data::DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
}

/// Re-writes the synched chest value of the mob in `cx`.
pub fn refresh(cx: &mut super::super::MobCtx<'_>) {
    let type_id = cx.type_id();
    let Some(chested) = chest_of(cx.mob()).map(|chest| chest.chested) else {
        return;
    };
    let data = ChestData { chested };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}
