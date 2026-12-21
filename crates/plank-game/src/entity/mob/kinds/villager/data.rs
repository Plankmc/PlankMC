//! The villager's data records (M11e VC).
//!
//! [`VillagerData`] is `VillagerData.CODEC` (`type`, `profession`, `level`), shared with the
//! zombie villager: registry indices, the level clamped to 1..=5 and the level-up thresholds.
//! [`VillagerInventory`] is `InventoryCarrier`'s `Inventory`: a `SimpleContainer(8)` whose
//! saved list holds the non-empty stacks in slot order, without slot indices
//! (`storeAsItemList`), and which a load refills through `addItem` (so a reload squeezes
//! holes out, as vanilla does).
//!
//! [`VillagerProfession`] is the 26.3 profession metadata the record rules need: the held
//! job-site type, the acquirable one, the requested items and the secondary POIs. The
//! registry itself (names and ids) is the generated data registry.

use plank_items::components::records::VillagerFood;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};

use crate::village::poi::PoiKind;

/// The villager type registry.
pub(crate) const TYPES: &str = "minecraft:villager_type";
/// The villager profession registry.
pub(crate) const PROFESSIONS: &str = "minecraft:villager_profession";

/// `VillagerData`: indices into the `minecraft:villager_type` and
/// `minecraft:villager_profession` registries, and the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VillagerData {
    /// The type.
    pub villager_type: u32,
    /// The profession.
    pub profession: u32,
    /// The level.
    pub level: i32,
}

impl Default for VillagerData {
    /// `Villager.createDefaultVillagerData`: plains, none, level 1.
    fn default() -> Self {
        Self {
            villager_type: registry_id(TYPES, "minecraft:plains"),
            profession: registry_id(PROFESSIONS, "minecraft:none"),
            level: 1,
        }
    }
}

/// The registry id of `name`, 0 when the registry or the entry is missing.
pub(crate) fn registry_id(registry: &str, name: &str) -> u32 {
    plank_data::registry::static_registry(registry)
        .and_then(|r| r.id_of(name))
        .unwrap_or(0)
}

/// The registry name of `id`, `minecraft:none` when unknown.
pub(crate) fn registry_name(registry: &str, id: u32) -> &'static str {
    plank_data::registry::static_registry(registry)
        .and_then(|r| r.entry(id))
        .unwrap_or("minecraft:none")
}

/// The registry id of `name`, or `fallback` when the registry or the entry is missing.
pub(crate) fn registry_id_or(registry: &str, name: &str, fallback: u32) -> u32 {
    plank_data::registry::static_registry(registry)
        .and_then(|r| r.id_of(name))
        .unwrap_or(fallback)
}

impl VillagerData {
    /// `VillagerData.MIN_VILLAGER_LEVEL`.
    pub const MIN_LEVEL: i32 = 1;
    /// `VillagerData.MAX_VILLAGER_LEVEL`.
    pub const MAX_LEVEL: i32 = 5;
    /// `VillagerData.NEXT_LEVEL_XP_THRESHOLDS`: the XP to reach level `index + 1`.
    pub const NEXT_LEVEL_XP_THRESHOLDS: [i32; 5] = [0, 10, 70, 150, 250];

    /// `new VillagerData(type, profession, level)`: the record constructor clamps the level
    /// to at least 1.
    pub fn new(villager_type: u32, profession: u32, level: i32) -> Self {
        Self {
            villager_type,
            profession,
            level: level.max(Self::MIN_LEVEL),
        }
    }

    /// `withType`.
    #[must_use]
    pub const fn with_type(self, villager_type: u32) -> Self {
        Self {
            villager_type,
            ..self
        }
    }

    /// `withProfession`.
    #[must_use]
    pub const fn with_profession(self, profession: u32) -> Self {
        Self { profession, ..self }
    }

    /// `withLevel`.
    #[must_use]
    pub fn with_level(self, level: i32) -> Self {
        Self {
            level: if level < Self::MIN_LEVEL {
                Self::MIN_LEVEL
            } else {
                level
            },
            ..self
        }
    }

    /// `canLevelUp(currentLevel)`.
    pub const fn can_level_up(level: i32) -> bool {
        level >= Self::MIN_LEVEL && level < Self::MAX_LEVEL
    }

    /// `getMinXpPerLevel(level)`.
    pub fn min_xp_per_level(level: i32) -> i32 {
        if Self::can_level_up(level) {
            Self::NEXT_LEVEL_XP_THRESHOLDS[usize::try_from(level - 1).unwrap_or(0)]
        } else {
            0
        }
    }

    /// `getMaxXpPerLevel(level)`.
    pub fn max_xp_per_level(level: i32) -> i32 {
        if Self::can_level_up(level) {
            Self::NEXT_LEVEL_XP_THRESHOLDS[usize::try_from(level).unwrap_or(0)]
        } else {
            0
        }
    }

    /// `VillagerData.CODEC`'s read (missing fields keep the defaults, the level is clamped).
    pub(crate) fn read(nbt: &Compound) -> Self {
        let mut data = Self::default();
        if let Some(name) = nbt.string("type") {
            data.villager_type = registry_id_or(TYPES, name, data.villager_type);
        }
        if let Some(name) = nbt.string("profession") {
            data.profession = registry_id_or(PROFESSIONS, name, data.profession);
        }
        if let Some(level) = nbt.int("level") {
            data.level = level;
        }
        data.level = data.level.max(Self::MIN_LEVEL);
        data
    }

    /// `VillagerData.CODEC`'s write, in the codec's field order (`type`, `profession`,
    /// `level`).
    pub(crate) fn write(self) -> Compound {
        let mut out = Compound::new();
        out.insert(
            "type",
            Tag::String(registry_name(TYPES, self.villager_type).to_owned()),
        );
        out.insert(
            "profession",
            Tag::String(registry_name(PROFESSIONS, self.profession).to_owned()),
        );
        out.insert("level", self.level);
        out
    }

    /// The `VILLAGER_DATA` serializer's wire form: the type, the profession and the level as
    /// `VarInt`s.
    pub(crate) fn encode(self) -> Vec<u8> {
        let id = |value: u32| usize::try_from(value).unwrap_or(0);
        let mut out = super::super::cow::varint(id(self.villager_type));
        out.extend(super::super::cow::varint(id(self.profession)));
        out.extend(super::super::cow::varint(
            usize::try_from(self.level).unwrap_or(0),
        ));
        out
    }
}

// =============================================================================================
// Professions
// =============================================================================================

/// `VillagerProfession.acquirableJobSite`: which job sites a villager of the profession may
/// acquire as a potential job site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquirableJobSite {
    /// `ALL_ACQUIRABLE_JOBS` (`#minecraft:acquirable_job_site`): the unemployed villager.
    Any,
    /// Only the profession's own held job site: every working profession.
    Own,
    /// `PoiType.NONE`, which no POI has: the nitwit.
    None,
}

/// `VillagerProfession`'s metadata of one profession: the held job site, the acquirable
/// job site, the requested items and the secondary points of interest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VillagerProfession {
    /// `heldJobSite`: the job-site POI type the villager holds, `None` for none.
    pub held_job_site: Option<PoiKind>,
    /// `acquirableJobSite`: the sites the villager may acquire (see [`AcquirableJobSite`]).
    pub acquirable_job_site: AcquirableJobSite,
    /// `requestedItems`: the items the villager wants to pick up.
    pub requested_items: &'static [&'static str],
    /// `secondaryPoi`: the secondary POI block types.
    pub secondary_poi: &'static [&'static str],
}

impl VillagerProfession {
    /// `heldJobSite().test(kind)`.
    pub const fn held_matches(&self, kind: PoiKind) -> bool {
        matches!(self.held_job_site, Some(held) if held as u32 == kind as u32)
    }

    /// `acquirableJobSite().test(kind)`.
    pub const fn acquirable_matches(&self, kind: PoiKind) -> bool {
        match self.acquirable_job_site {
            AcquirableJobSite::Any => kind.is_job_site(),
            AcquirableJobSite::Own => self.held_matches(kind),
            AcquirableJobSite::None => false,
        }
    }
}

/// The metadata of every profession, in `minecraft:villager_profession` registry order
/// (`none`, `armorer`, `butcher`, `cartographer`, `cleric`, `farmer`, `fisherman`,
/// `fletcher`, `leatherworker`, `librarian`, `mason`, `nitwit`, `shepherd`, `toolsmith`,
/// `weaponsmith`).
pub const PROFESSION_METADATA: [VillagerProfession; 15] = [
    // none: `PoiType.NONE` held, all acquirable.
    VillagerProfession {
        held_job_site: None,
        acquirable_job_site: AcquirableJobSite::Any,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Armorer),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Butcher),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Cartographer),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Cleric),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    // farmer: wants the crops and bone meal, and uses farmland.
    VillagerProfession {
        held_job_site: Some(PoiKind::Farmer),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[
            "minecraft:wheat",
            "minecraft:wheat_seeds",
            "minecraft:beetroot_seeds",
            "minecraft:bone_meal",
        ],
        secondary_poi: &["minecraft:farmland"],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Fisherman),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Fletcher),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Leatherworker),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Librarian),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Mason),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    // nitwit: no held and no acquirable job site.
    VillagerProfession {
        held_job_site: None,
        acquirable_job_site: AcquirableJobSite::None,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Shepherd),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Toolsmith),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
    VillagerProfession {
        held_job_site: Some(PoiKind::Weaponsmith),
        acquirable_job_site: AcquirableJobSite::Own,
        requested_items: &[],
        secondary_poi: &[],
    },
];

/// The metadata of the profession with registry id `profession`.
pub fn profession_metadata(profession: u32) -> &'static VillagerProfession {
    PROFESSION_METADATA
        .get(usize::try_from(profession).unwrap_or(usize::MAX))
        .unwrap_or(&PROFESSION_METADATA[0])
}

/// The profession id of `name` (`minecraft:` optional), `None` for an unknown one.
pub fn profession_id(name: &str) -> Option<u32> {
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let registry = plank_data::registry::static_registry(PROFESSIONS)?;
    registry.id_of(&name)
}

// =============================================================================================
// Inventory
// =============================================================================================

/// `InventoryCarrier`'s container: `Inventory` is the list of non-empty item stacks, without
/// slot indices, in slot order (26.3 `SimpleContainer.storeAsItemList`).
///
/// A stored entry the item codec cannot read stays as its raw tag (a tag vanilla would have
/// dropped with the whole list), so unknown data round-trips.
#[derive(Debug, Clone, PartialEq)]
pub struct VillagerInventory {
    slots: Vec<Option<Tag>>,
}

impl Default for VillagerInventory {
    /// An empty container of [`Self::SLOTS`] slots, as a fresh `SimpleContainer(8)` and a load
    /// both give.
    fn default() -> Self {
        Self {
            slots: vec![None; Self::SLOTS],
        }
    }
}

impl VillagerInventory {
    /// The container size of a villager or a wandering trader (`new SimpleContainer(8)`).
    pub const SLOTS: usize = 8;
    /// `Container.getMaxStackSize()`: the container's own limit before the item's.
    pub const MAX_STACK_SIZE: i32 = 99;

    /// The raw tag in `slot`.
    fn slot(&self, slot: usize) -> Option<&Tag> {
        self.slots.get(slot).and_then(Option::as_ref)
    }

    /// Grows the slot vector to the container size.
    fn ensure_slots(&mut self) {
        if self.slots.len() < Self::SLOTS {
            self.slots.resize(Self::SLOTS, None);
        }
    }

    /// `readInventoryFromTag` (`fromItemList`): clear, then `addItem` every listed stack.
    pub fn load(&mut self, nbt: &Compound) {
        self.slots = vec![None; Self::SLOTS];
        let items = nbt.list("Inventory").map_or_else(Vec::new, <[Tag]>::to_vec);
        for tag in items {
            match tag {
                Tag::Compound(compound) => match ItemStack::from_nbt(&compound) {
                    Ok(stack) => {
                        self.add_item(stack);
                    }
                    // Unreadable: keep it so the file round-trips.
                    Err(_) => self.push_raw(Tag::Compound(compound)),
                },
                other => self.push_raw(other),
            }
        }
    }

    /// Puts a raw tag in the first empty slot (an unreadable saved entry).
    fn push_raw(&mut self, tag: Tag) {
        self.ensure_slots();
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(tag);
        }
    }

    /// `writeInventoryToTag`: the list is written even when empty.
    pub fn save(&self, out: &mut Compound) {
        let items: Vec<Tag> = (0..Self::SLOTS)
            .filter_map(|slot| self.slot(slot).cloned())
            .collect();
        out.insert("Inventory", Tag::List(items));
    }

    /// The stored stacks, in slot order (unreadable entries included, as their raw tag).
    pub fn stacks(&self) -> impl Iterator<Item = &Tag> {
        (0..Self::SLOTS).filter_map(|slot| self.slot(slot))
    }

    /// The number of stored stacks.
    pub fn len(&self) -> usize {
        (0..Self::SLOTS)
            .filter(|slot| self.slot(*slot).is_some())
            .count()
    }

    /// Whether the container holds nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `getItem(slot)`: the stack, empty for an empty or unreadable slot.
    pub fn get_item(&self, slot: usize) -> ItemStack {
        self.slot(slot)
            .and_then(Tag::as_compound)
            .and_then(|compound| ItemStack::from_nbt(compound).ok())
            .unwrap_or(ItemStack::EMPTY)
    }

    /// `setItem(slot, stack)`: stores it (limited to the container's max stack size), or
    /// empties the slot.
    pub fn set_item(&mut self, slot: usize, stack: ItemStack) {
        if slot >= Self::SLOTS {
            return;
        }
        self.ensure_slots();
        if stack.is_empty() {
            self.slots[slot] = None;
            return;
        }
        let mut stack = stack;
        let limit = Self::MAX_STACK_SIZE.min(stack.max_stack_size());
        if stack.count() > limit {
            stack.set_count(limit);
        }
        match stack.to_nbt() {
            Ok(compound) => self.slots[slot] = Some(Tag::Compound(compound)),
            Err(_) => self.slots[slot] = None,
        }
    }

    /// The effective max stack size of `stack` in this container
    /// (`Container.getMaxStackSize(stack)`).
    fn max_count(stack: &ItemStack) -> i32 {
        Self::MAX_STACK_SIZE.min(stack.max_stack_size())
    }

    /// `canAddItem(stack)`: an empty slot, or a same stack below its max count.
    pub fn can_add_item(&self, stack: &ItemStack) -> bool {
        (0..Self::SLOTS).any(|slot| match self.slot(slot) {
            // An unreadable saved entry occupies its slot.
            Some(tag)
                if tag
                    .as_compound()
                    .and_then(|c| ItemStack::from_nbt(c).ok())
                    .is_none() =>
            {
                false
            }
            Some(_) => {
                let existing = self.get_item(slot);
                existing.is_same_item_same_components(stack)
                    && existing.count() < Self::max_count(&existing)
            }
            None => true,
        })
    }

    /// `addItem(stack)`: merges into same stacks first, then fills the first empty slot;
    /// returns the remainder (empty when everything fit).
    pub fn add_item(&mut self, stack: ItemStack) -> ItemStack {
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let mut remaining = stack;
        for slot in 0..Self::SLOTS {
            let existing = self.get_item(slot);
            if existing.is_empty() || !existing.is_same_item_same_components(&remaining) {
                continue;
            }
            let room = Self::max_count(&existing) - existing.count();
            let moved = room.min(remaining.count());
            if moved > 0 {
                let mut grown = existing;
                grown.grow(moved);
                self.set_item(slot, grown);
                remaining.shrink(moved);
                if remaining.is_empty() {
                    return ItemStack::EMPTY;
                }
            }
        }
        for slot in 0..Self::SLOTS {
            // An unreadable saved entry occupies its slot and is never overwritten.
            if self.slot(slot).is_none() {
                let moved = remaining.count().min(Self::max_count(&remaining));
                let put = remaining.split(moved);
                self.set_item(slot, put);
                if remaining.is_empty() {
                    return ItemStack::EMPTY;
                }
            }
        }
        remaining
    }

    /// `removeItem(slot, count)`: the removed part (the slot empties when exhausted).
    pub fn remove_item(&mut self, slot: usize, count: i32) -> ItemStack {
        let mut current = self.get_item(slot);
        if current.is_empty() || count <= 0 {
            return ItemStack::EMPTY;
        }
        let taken = current.split(count.min(current.count()));
        self.set_item(slot, current);
        taken
    }

    /// `removeItemNoUpdate(slot)`: the whole stack, the slot emptied.
    pub fn remove_item_no_update(&mut self, slot: usize) -> ItemStack {
        let current = self.get_item(slot);
        if !current.is_empty() {
            self.set_item(slot, ItemStack::EMPTY);
        }
        current
    }

    /// `hasAnyMatching(predicate)`.
    pub fn has_any_matching(&self, mut pred: impl FnMut(&ItemStack) -> bool) -> bool {
        (0..Self::SLOTS).any(|slot| {
            let stack = self.get_item(slot);
            !stack.is_empty() && pred(&stack)
        })
    }

    /// The food points of the inventory (`countFoodPointsInInventory`): every stack's
    /// `villager_food` nutrition times its count.
    pub fn count_food_points(&self) -> i32 {
        let mut points = 0;
        for slot in 0..Self::SLOTS {
            let stack = self.get_item(slot);
            if let Some(ComponentValue::VillagerFood(VillagerFood { nutrition })) =
                stack.get(ComponentType::VILLAGER_FOOD)
            {
                points += stack.count() * *nutrition;
            }
        }
        points
    }

    /// Whether the stack has the `villager_food` component (its nutrition, if it does).
    pub fn food_nutrition(stack: &ItemStack) -> Option<i32> {
        match stack.get(ComponentType::VILLAGER_FOOD) {
            Some(ComponentValue::VillagerFood(VillagerFood { nutrition })) => Some(*nutrition),
            _ => None,
        }
    }

    /// Whether `item` is one of the profession's requested items.
    pub fn profession_wants(profession: u32, item: ItemId) -> bool {
        profession_metadata(profession)
            .requested_items
            .iter()
            .any(|name| ItemId::from_name(name) == Some(item))
    }
}
