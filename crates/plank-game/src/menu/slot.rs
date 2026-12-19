//! Menu slots: where a slot's stack lives and the rules for placing and taking stacks
//! (vanilla `Slot`, `ArmorSlot`, the off-hand slot of `InventoryMenu`, `ResultSlot`,
//! `NonInteractiveResultSlot`, `ShulkerBoxSlot`, `FurnaceFuelSlot`, `FurnaceResultSlot` and the
//! brewing stand's `PotionSlot`, `IngredientsSlot` and `FuelSlot`).

use std::sync::OnceLock;

use plank_items::components::equippable::{EquipmentSlot, Equippable};
use plank_items::registry::{Enchantments, EntityTypes, HolderSet, Ref};
use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::PlayerState;

/// `Container.MAX_STACK`: the default slot limit.
pub const CONTAINER_MAX_STACK: i32 = 99;

/// Which storage a slot reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The player's inventory (vanilla `Inventory` indices: 0–35 items, 36–39 feet, legs,
    /// chest, head, 40 off-hand).
    Inventory,
    /// Slots the menu owns (the 2x2 crafting grid and result of window 0, a crafting table's
    /// grid); they live in [`super::Menu::local`].
    Local,
    /// A storage outside the player and the menu (a chest's items), lent for each operation.
    External,
}

/// The behaviour of a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    /// A plain container slot.
    Plain,
    /// An armor slot of the inventory menu (`ArmorSlot`): one item, only stacks a player can
    /// wear in that slot, binding-cursed items stay unless the player is in creative mode.
    Armor(EquipmentSlot),
    /// A horse-family mount's equipment slot (`ArmorSlot` of the horse menu): one item, only
    /// stacks the mount can wear there (the player's slot restrictions do not apply: a horse
    /// has a saddle and a body slot).
    MountArmor(EquipmentSlot),
    /// The off-hand slot of the inventory menu: a plain slot whose changes are equipment
    /// changes.
    Offhand,
    /// An output slot (`ResultSlot`): nothing may be placed, taking removes the whole stack.
    Result,
    /// A shulker box slot (`ShulkerBoxSlot`): refuses items that cannot go inside container
    /// items.
    Shulker,
    /// A display slot (`NonInteractiveResultSlot`, the crafter's result preview): nothing may
    /// be placed into it or taken from it, so clicks, drags, swaps, throws and quick moves on
    /// it do nothing. A creative player's clone still copies its stack, as in vanilla.
    NonInteractive,
    /// A furnace's fuel slot (`FurnaceFuelSlot`, M9b D30): takes cooking fuel or an empty
    /// bucket, and holds one bucket at most.
    FurnaceFuel,
    /// A furnace's result slot (`FurnaceResultSlot`, M9b D30): nothing may be placed, but
    /// unlike [`SlotKind::Result`] its stack can be taken in part (a container slot's
    /// `removeItem`); the menu awards the furnace's recipes on take.
    FurnaceResult,
    /// A brewing stand's bottle slot (`PotionSlot`, M9b D28): a potion input, one item.
    BrewingBottle,
    /// A brewing stand's reagent slot (`IngredientsSlot`): a `brewing_reagent` item.
    BrewingReagent,
    /// A brewing stand's fuel slot (`FuelSlot`): a `brewing_fuel` item.
    BrewingFuel,
    /// An input slot of a workstation menu (v1 menus): placement follows the rule.
    Ws(WsRule),
    /// The anvil's result slot: a [`SlotKind::Result`] that only gives its stack to a player
    /// who can pay `cost` levels (`AnvilMenu.mayPickup`; the menu keeps `cost` current).
    LevelResult {
        /// The levels the result costs (0: nothing may be taken).
        cost: i32,
    },
}

/// Which stacks a workstation input slot takes (`Slot.mayPlace` of the menus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsRule {
    /// Anything.
    Any,
    /// The enchanting table's item slot: anything, one item.
    EnchantTarget,
    /// The enchanting table's lapis slot.
    Lapis,
    /// A grindstone input: a damageable or enchanted stack.
    Grindable,
    /// A banner.
    Banner,
    /// A dye.
    Dye,
    /// A banner pattern item.
    BannerPattern,
    /// A cartography table's map slot.
    Map,
    /// A cartography table's second slot: paper, a map or a glass pane.
    MapExtra,
    /// A beacon payment: one item.
    BeaconPayment,
    /// A smithing template.
    SmithTemplate,
    /// A smithing base.
    SmithBase,
    /// A smithing addition.
    SmithAddition,
}

/// One menu slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// Where the stack lives.
    pub source: Source,
    /// The index in that storage (`getContainerSlot`).
    pub index: usize,
    /// The slot's rules.
    pub kind: SlotKind,
}

impl Slot {
    /// A slot of `source` at `index` with `kind` rules.
    pub const fn new(source: Source, index: usize, kind: SlotKind) -> Self {
        Self {
            source,
            index,
            kind,
        }
    }

    /// `getMaxStackSize()`: 1 for armor and brewing bottle slots, 99 otherwise.
    pub const fn max_stack_size(&self) -> i32 {
        match self.kind {
            SlotKind::Armor(_)
            | SlotKind::MountArmor(_)
            | SlotKind::BrewingBottle
            | SlotKind::Ws(WsRule::EnchantTarget | WsRule::BeaconPayment) => 1,
            _ => CONTAINER_MAX_STACK,
        }
    }

    /// `getMaxStackSize(stack)`: the slot limit capped by the stack's own maximum (a bucket
    /// in a furnace's fuel slot: 1).
    pub fn max_stack_size_for(&self, stack: &ItemStack) -> i32 {
        if self.kind == SlotKind::FurnaceFuel && is_bucket(stack) {
            return 1;
        }
        self.max_stack_size().min(stack.max_stack_size())
    }

    /// `mayPlace`.
    pub fn may_place(&self, stack: &ItemStack) -> bool {
        match self.kind {
            SlotKind::Plain | SlotKind::Offhand => true,
            SlotKind::Armor(slot) => is_equippable_in(stack, slot),
            SlotKind::MountArmor(slot) => is_equippable_in_mount(stack, slot),
            SlotKind::Result
            | SlotKind::LevelResult { .. }
            | SlotKind::NonInteractive
            | SlotKind::FurnaceResult => false,
            SlotKind::Ws(rule) => crate::menu::workstation::may_place(rule, stack),
            SlotKind::Shulker => fits_inside_container_items(stack),
            SlotKind::FurnaceFuel => is_cooking_fuel(stack) || is_bucket(stack),
            SlotKind::BrewingBottle | SlotKind::BrewingReagent | SlotKind::BrewingFuel => {
                crate::menu::brewing::may_place(self.index, stack)
            }
        }
    }

    /// `mayPickup`: an armor slot holding a binding-cursed item refuses unless the player is in
    /// creative mode; a non-interactive slot always refuses.
    pub fn may_pickup(&self, item: &ItemStack, player: &PlayerState) -> bool {
        match self.kind {
            SlotKind::Armor(_) | SlotKind::MountArmor(_) => {
                item.is_empty() || player.creative || !prevents_armor_change(item)
            }
            SlotKind::NonInteractive => false,
            SlotKind::LevelResult { cost } => {
                (player.creative || player.levels >= cost) && cost > 0
            }
            _ => true,
        }
    }

    /// Whether this is a result slot whose stack leaves whole (`ResultContainer.removeItem`).
    pub const fn is_result(&self) -> bool {
        matches!(self.kind, SlotKind::Result | SlotKind::LevelResult { .. })
    }

    /// `allowModification`: pickup and placing back are both allowed.
    pub fn allow_modification(&self, item: &ItemStack, player: &PlayerState) -> bool {
        self.may_pickup(item, player) && self.may_place(item)
    }

    /// The equipment slot whose `onEquipItem` runs when this slot is set by the player.
    pub const fn equipment_slot(&self) -> Option<EquipmentSlot> {
        match self.kind {
            SlotKind::Armor(slot) => Some(slot),
            SlotKind::Offhand => Some(EquipmentSlot::Offhand),
            _ => None,
        }
    }
}

/// `ItemStack.matches`: same count, item and components (two empty stacks match).
pub fn stacks_match(a: &ItemStack, b: &ItemStack) -> bool {
    a.count() == b.count() && a.is_same_item_same_components(b)
}

/// The `equippable` component of a stack.
pub fn equippable(stack: &ItemStack) -> Option<&Equippable> {
    match stack.get(ComponentType::EQUIPPABLE)? {
        ComponentValue::Equippable(equippable) => Some(equippable),
        _ => None,
    }
}

/// `LivingEntity.getEquipmentSlotForItem` for a player: the `equippable` slot when a player
/// can use that slot, else the main hand.
pub fn equipment_slot_for_item(stack: &ItemStack) -> EquipmentSlot {
    match equippable(stack) {
        Some(equippable) if can_player_use_slot(equippable.slot) => equippable.slot,
        _ => EquipmentSlot::Mainhand,
    }
}

/// `LivingEntity.isEquippableInSlot` for a player.
pub fn is_equippable_in(stack: &ItemStack, slot: EquipmentSlot) -> bool {
    match equippable(stack) {
        None => slot == EquipmentSlot::Mainhand,
        Some(equippable) => {
            equippable.slot == slot
                && can_player_use_slot(slot)
                && equippable
                    .allowed_entities
                    .as_ref()
                    .is_none_or(allows_player)
        }
    }
}

/// `LivingEntity.isEquippableInSlot` for a horse-family mount: the item's slot matches and
/// the item may be worn by one of the family's types (a horse's saddle and body armour, a
/// llama's carpet).
pub fn is_equippable_in_mount(stack: &ItemStack, slot: EquipmentSlot) -> bool {
    match equippable(stack) {
        None => slot == EquipmentSlot::Mainhand,
        Some(equippable) => {
            equippable.slot == slot
                && equippable
                    .allowed_entities
                    .as_ref()
                    .is_none_or(allows_mount)
        }
    }
}

/// The horse-family entity type names a mount equipment slot may accept.
const MOUNT_TYPES: [&str; 7] = [
    "minecraft:horse",
    "minecraft:donkey",
    "minecraft:mule",
    "minecraft:skeleton_horse",
    "minecraft:zombie_horse",
    "minecraft:llama",
    "minecraft:trader_llama",
];

/// `Player.canUseSlot`: players have no body armor or saddle slot.
const fn can_player_use_slot(slot: EquipmentSlot) -> bool {
    !matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle)
}

/// `Equippable.canBeEquippedBy(EntityType.PLAYER)`.
fn allows_player(set: &HolderSet<EntityTypes>) -> bool {
    entity_type_in(set, "minecraft:player")
}

/// `Equippable.canBeEquippedBy` for one of the horse family.
fn allows_mount(set: &HolderSet<EntityTypes>) -> bool {
    MOUNT_TYPES.iter().any(|name| entity_type_in(set, name))
}

/// `Equippable.canBeEquippedBy` for an entity type id (absent `allowed_entities` allows
/// every type; the caller checks that case).
pub(crate) fn can_be_equipped_by(set: &HolderSet<EntityTypes>, type_id: i32) -> bool {
    let Ok(id) = u32::try_from(type_id) else {
        return false;
    };
    match set {
        HolderSet::Direct(_) => set.contains_direct(id),
        HolderSet::Tag(tag) => {
            plank_data::tags::registry_tag("minecraft:entity_type", tag.as_str())
                .is_some_and(|tag| tag.contains(id))
        }
    }
}

/// Whether `set` allows the entity type `name`.
fn entity_type_in(set: &HolderSet<EntityTypes>, name: &str) -> bool {
    let Some(id) = Ref::<EntityTypes>::from_name(name).map(Ref::id) else {
        return false;
    };
    match set {
        HolderSet::Direct(_) => set.contains_direct(id),
        HolderSet::Tag(tag) => {
            plank_data::tags::registry_tag("minecraft:entity_type", tag.as_str())
                .is_some_and(|tag| tag.contains(id))
        }
    }
}

/// `EnchantmentHelper.has(stack, PREVENT_ARMOR_CHANGE)`: only the curse of binding has that
/// effect in vanilla.
pub fn prevents_armor_change(stack: &ItemStack) -> bool {
    static BINDING: OnceLock<Option<Ref<Enchantments>>> = OnceLock::new();
    let Some(binding) = *BINDING.get_or_init(|| Ref::from_name("minecraft:binding_curse")) else {
        return false;
    };
    match stack.get(ComponentType::ENCHANTMENTS) {
        Some(ComponentValue::Enchantments(enchantments)) => {
            enchantments.levels.contains_key(&binding)
        }
        _ => false,
    }
}

/// `ItemStack.isEnchanted`: a non-empty `enchantments` component.
pub fn is_enchanted(stack: &ItemStack) -> bool {
    matches!(
        stack.get(ComponentType::ENCHANTMENTS),
        Some(ComponentValue::Enchantments(enchantments)) if !enchantments.levels.is_empty()
    )
}

/// `Item.canFitInsideContainerItems` (false for shulker boxes), from the probe's item table.
pub fn fits_inside_container_items(stack: &ItemStack) -> bool {
    plank_data::items::item(stack.item().raw()).is_none_or(|info| info.fits_inside_container_items)
}

/// `AbstractFurnaceMenu.isFuel`: the stack has a `cooking_fuel` component.
pub fn is_cooking_fuel(stack: &ItemStack) -> bool {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    !stack.is_empty() && stack.has(ComponentType::COOKING_FUEL)
}

/// `FurnaceFuelSlot.isBucket`: an empty bucket.
pub fn is_bucket(stack: &ItemStack) -> bool {
    !stack.is_empty() && stack.item().name() == "minecraft:bucket"
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_items::ItemId;

    fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    #[test]
    fn armor_slot_rules() {
        let head = Slot::new(Source::Inventory, 39, SlotKind::Armor(EquipmentSlot::Head));
        assert!(head.may_place(&stack("minecraft:iron_helmet", 1)));
        assert!(head.may_place(&stack("minecraft:carved_pumpkin", 1)));
        assert!(!head.may_place(&stack("minecraft:iron_boots", 1)));
        assert!(!head.may_place(&stack("minecraft:stone", 1)));
        assert_eq!(
            head.max_stack_size_for(&stack("minecraft:carved_pumpkin", 1)),
            1
        );
        assert_eq!(
            equipment_slot_for_item(&stack("minecraft:shield", 1)),
            EquipmentSlot::Offhand
        );
        assert_eq!(
            equipment_slot_for_item(&stack("minecraft:stone", 1)),
            EquipmentSlot::Mainhand
        );
    }

    #[test]
    fn non_interactive_slot_takes_and_gives_nothing() {
        let slot = Slot::new(Source::Local, 0, SlotKind::NonInteractive);
        let creative = PlayerState {
            creative: true,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        };
        let planks = stack("minecraft:oak_planks", 4);
        assert!(!slot.may_place(&planks));
        assert!(!slot.may_pickup(&planks, &creative));
        assert!(!slot.allow_modification(&planks, &creative));
        assert_eq!(slot.max_stack_size(), CONTAINER_MAX_STACK);
    }

    /// M9b D30: the fuel slot takes cooking fuel or an empty bucket (one at most); the result
    /// slot takes nothing but gives, in part too (it is no [`SlotKind::Result`]).
    #[test]
    fn furnace_fuel_and_result_slots() {
        let fuel = Slot::new(Source::External, 1, SlotKind::FurnaceFuel);
        assert!(fuel.may_place(&stack("minecraft:coal", 64)));
        assert!(fuel.may_place(&stack("minecraft:lava_bucket", 1)));
        assert!(fuel.may_place(&stack("minecraft:bucket", 16)));
        assert!(!fuel.may_place(&stack("minecraft:water_bucket", 1)));
        assert!(!fuel.may_place(&stack("minecraft:iron_ore", 1)));
        assert_eq!(fuel.max_stack_size_for(&stack("minecraft:bucket", 16)), 1);
        assert_eq!(fuel.max_stack_size_for(&stack("minecraft:coal", 1)), 64);
        assert_eq!(fuel.max_stack_size(), CONTAINER_MAX_STACK);
        let result = Slot::new(Source::External, 2, SlotKind::FurnaceResult);
        let ingot = stack("minecraft:iron_ingot", 3);
        let survival = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        };
        assert!(!result.may_place(&ingot));
        assert!(result.may_pickup(&ingot, &survival));
        assert!(!result.allow_modification(&ingot, &survival));
        assert_eq!(result.max_stack_size(), CONTAINER_MAX_STACK);
    }

    #[test]
    fn shulker_slot_refuses_shulker_boxes() {
        let slot = Slot::new(Source::External, 0, SlotKind::Shulker);
        assert!(!slot.may_place(&stack("minecraft:shulker_box", 1)));
        assert!(slot.may_place(&stack("minecraft:stone", 1)));
    }
}
