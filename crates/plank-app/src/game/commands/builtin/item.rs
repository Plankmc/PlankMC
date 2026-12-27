//! `/item replace|fill|override|modify` (level 2; vanilla `ItemCommands`).
//!
//! A target is a block position (`block`) or any number of entities (`entity`), followed by
//! a slot source: a range name of vanilla's global `SlotRanges` table (`container.N`,
//! `hotbar.N`, `inventory.N`, `enderchest.N`, `horse.N`, `armor.*`, `weapon.mainhand`,
//! `player.cursor`, `player.crafting.N`, ...). `replace`, `fill` and `override` take items
//! from `with <item> [count]` or `from <block|entity> <source> <sourceSlots> [modifier]`;
//! `modify` applies a `modifier` to every non-empty slot.
//!
//! An entity resolves its slot ids through `Entity.getSlot` and its overrides: equipment on
//! every living entity (with the equipment access's refusal of a stack whose own slot is
//! another one), a player's menu, crafting grid, inventory and ender chest, the carrier
//! inventories at 300 (villager, piglin, pillager), the horse family's chest container at
//! 500 with the chest flag at 499, a chest vehicle's container, and slot 0 of an item
//! entity, frame, arrow or fireball; a block through its container block entity.
//!
//! Item modifiers are decoded by the loot engine (`loot::table::decode_function`) and applied
//! with the command parameter set (origin, the level random). Inline SNBT works;
//! `minecraft:item_modifier` registry ids never resolve because Plank loads no item modifier
//! registry data.
//!
//! Differences from vanilla: the loot context carries no `THIS_ENTITY` (a function that reads
//! it sees no entity), and a player's changed slots are broadcast through
//! [`CommandInventory::broadcast_changes`], which sends nothing while a container menu is
//! open (that menu broadcasts later in the tick).

use plank_brigadier::{
    CommandSyntaxError, Requirement, argument, arguments::get_integer, arguments::integer_range,
    literal,
};
use plank_game::block_entity;
use plank_game::entity::Entity;
use plank_game::entity::EntityKind;
use plank_game::entity::EntityRef;
use plank_game::entity::mob::Mob;
use plank_game::entity::mob::inventory::{CHEST_START, MobInventory};
use plank_game::entity::mob::kinds::abstract_chested_horse::ChestData;
use plank_game::entity::mob::kinds::abstract_horse::{HorseData, with_horse};
use plank_game::entity::mob::kinds::llama::LlamaData;
use plank_game::entity::mob::species::Species;
use plank_game::entity::projectile::ProjectileKind;
use plank_game::entity::static_entity::{StaticEntity, StaticKind, armor_stand};
use plank_game::entity::vehicle::{Vehicle, VehicleData, VehicleKind};
use plank_game::inventory::player::{CONTAINER_SIZE, inventory_index};
use plank_game::loot::container::unpack_vehicle;
use plank_game::loot::eval;
use plank_game::loot::table::{self, Function};
use plank_game::menu::{Menu, PlayerMenus, Storage};
use plank_game::world::BlockWorld;
use plank_game::world::game_event::post_equip_event;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemSlot, ItemStack};
use plank_ports::{ConnectionId, LevelId};
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, TextComponent};

use super::give::{CommandInventory, command_inventory};
use super::setblock::loaded_block_pos;
use crate::game::ServerState;
use crate::game::commands::arguments::{
    BlockPosArgument, EntityArgument, EntitySelector, ItemArgument, ItemInput,
    LootModifierArgument, LootModifierValue, SlotSourceArgument, SlotSourceValue,
    command_error as arg_error, display_name, text_arg,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;
use crate::game::player::Player;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// The `count` argument's range (vanilla's `IntegerArgumentType.integer(1, 99)`).
const COUNT_RANGE: (i32, i32) = (1, 99);

/// Which argument kind an access reads (`target` or `source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Block,
    Entity,
}

/// How items are handed to the target slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Distributor {
    /// `ItemProvider.of`: each item once, then nothing.
    Replace,
    /// `ItemProvider.cycle`.
    Fill,
    /// `ItemProvider.of(...).orElseProvide(EMPTY)`.
    Override,
}

impl Distributor {
    /// The provider's next item at `index`.
    fn next(self, items: &[ItemStack], index: usize) -> Option<ItemStack> {
        match self {
            Self::Replace => items.get(index).cloned(),
            Self::Fill if items.is_empty() => None,
            Self::Fill => items.get(index % items.len()).cloned(),
            Self::Override => Some(items.get(index).cloned().unwrap_or(ItemStack::EMPTY)),
        }
    }
}

/// A resolved target of an operation: its kind and, for an entity, the level holding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Block(BlockPos),
    Player(ConnectionId),
    Entity(i32, LevelId),
}

/// A target with its display name.
#[derive(Debug, Clone)]
pub(crate) struct NamedTarget {
    pub(crate) target: Target,
    name: TextComponent,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let operation = |registry: &mut CommandRegistry, name: &'static str, kind| {
        literal(name)
            .then(literal("entity").then(set_tree(registry, Access::Entity, kind)))
            .then(literal("block").then(set_tree(registry, Access::Block, kind)))
    };
    let modify = literal("modify")
        .then(literal("entity").then(modify_tree(registry, Access::Entity)))
        .then(literal("block").then(modify_tree(registry, Access::Block)));
    let node = literal("item")
        .requires(Requirement::Level(LEVEL))
        .then(operation(registry, "replace", Distributor::Replace))
        .then(operation(registry, "fill", Distributor::Fill))
        .then(operation(registry, "override", Distributor::Override))
        .then(modify);
    registry.register(node);
}

/// `<target> <slots> ...` for one target kind.
fn set_tree(registry: &mut CommandRegistry, access: Access, distributor: Distributor) -> Builder {
    let target = target_argument(access);
    let with_item = argument("item", ItemArgument)
        .runs(registry, move |context, exec| {
            set_with(context, exec, access, distributor, 1)
        })
        .then(
            argument("count", integer_range(COUNT_RANGE.0, COUNT_RANGE.1)).runs(
                registry,
                move |context, exec| {
                    let count = get_integer(context, "count")?;
                    set_with(context, exec, access, distributor, count)
                },
            ),
        );
    let with = literal("with").then(with_item);
    let from = literal("from")
        .then(literal("entity").then(source_branch(registry, access, distributor, Access::Entity)))
        .then(literal("block").then(source_branch(registry, access, distributor, Access::Block)));
    let slots = argument("slots", SlotSourceArgument).then(from).then(with);
    target.then(slots)
}

/// `modify <target> <slots> <modifier>` for one target kind.
fn modify_tree(registry: &mut CommandRegistry, access: Access) -> Builder {
    let modifier = argument("modifier", LootModifierArgument)
        .runs(registry, move |context, exec| modify(context, exec, access));
    target_argument(access).then(argument("slots", SlotSourceArgument).then(modifier))
}

/// The `target` (or `source`) argument of one access.
fn target_argument(access: Access) -> Builder {
    match access {
        Access::Block => argument("target", BlockPosArgument),
        Access::Entity => argument("target", EntityArgument::entities()),
    }
}

/// `from <source kind> <source> <sourceSlots> [modifier]`.
fn source_branch(
    registry: &mut CommandRegistry,
    access: Access,
    distributor: Distributor,
    source: Access,
) -> Builder {
    let source_arg = match source {
        Access::Block => argument("source", BlockPosArgument),
        Access::Entity => argument("source", EntityArgument::entities()),
    };
    let source_slots = argument("sourceSlots", SlotSourceArgument)
        .runs(registry, move |context, exec| {
            set_from(context, exec, access, distributor, source, None)
        })
        .then(
            argument("modifier", LootModifierArgument).runs(registry, move |context, exec| {
                let modifier = decode_modifier(context)?;
                set_from(context, exec, access, distributor, source, Some(&modifier))
            }),
        );
    source_arg.then(source_slots)
}

// =============================================================================================
// Targets
// =============================================================================================

/// The targets of `name` (block position or entity selector), with their display names.
pub(crate) fn resolve_targets(
    context: &Context,
    exec: &mut Exec<'_>,
    access: Access,
    name: &str,
) -> Result<Vec<NamedTarget>, CommandSyntaxError> {
    match access {
        Access::Block => {
            let pos = loaded_block_pos(context, exec, name)?;
            Ok(vec![NamedTarget {
                target: Target::Block(pos),
                name: TextComponent::text(String::new()),
            }])
        }
        Access::Entity => {
            let selector = context.argument::<EntitySelector>(name)?.clone();
            let source = exec.source().clone();
            let state = exec.state();
            let entities = state.command_entities();
            let targets = selector.targets(&source, &StateWorld::new(state), &entities)?;
            Ok(targets
                .into_iter()
                .map(|target| NamedTarget {
                    target: match &target {
                        SelectorTarget::Player(player) => Target::Player(player.connection),
                        SelectorTarget::Entity(entity) => Target::Entity(entity.id, entity.level),
                    },
                    name: target.display_name().clone(),
                })
                .collect())
        }
    }
}

// =============================================================================================
// Slot resolution
// =============================================================================================

/// The equipment slot of a slot id (`98` main hand, `99` off hand, `100` feet, `101` legs,
/// `102` chest, `103` head, `105` body, `106` saddle; `104` is no slot).
const fn equipment_slot(id: i32) -> Option<EquipmentSlot> {
    Some(match id {
        98 => EquipmentSlot::Mainhand,
        99 => EquipmentSlot::Offhand,
        100 => EquipmentSlot::Feet,
        101 => EquipmentSlot::Legs,
        102 => EquipmentSlot::Chest,
        103 => EquipmentSlot::Head,
        105 => EquipmentSlot::Body,
        106 => EquipmentSlot::Saddle,
        _ => return None,
    })
}

/// `containerMenu`: the open menu, else window 0.
fn container_menu_mut(menus: &mut PlayerMenus) -> &mut Menu {
    menus.container_menu_mut()
}

/// The value of a slot as the command sees it: the empty stack for an empty slot, the stack
/// for a decoded one, `None` for a locked one (the accessors skip locked slots).
fn slot_value(slot: &ItemSlot) -> Option<ItemStack> {
    match slot {
        ItemSlot::Empty => Some(ItemStack::EMPTY),
        ItemSlot::Stack(stack) => Some(stack.clone()),
        ItemSlot::Locked(_) => None,
    }
}

/// The stack of slot `id` in a player (`Player.getSlot`).
fn player_stack(player: &mut Player, id: i32) -> Option<ItemStack> {
    let inv = player.inventory_mut();
    match id {
        499 => Some(container_menu_mut(&mut inv.menus).core.carried.clone()),
        500..=503 => {
            let index = usize::try_from(id - 500).ok()?;
            slot_value(inv.menus.inventory.local.as_slice().get(index)?)
        }
        200..=227 => {
            let index = usize::try_from(id - 200).ok()?;
            slot_value(inv.ender.slots().get(index)?)
        }
        98 => slot_value(inv.items.main_hand()),
        _ => {
            if let Some(slot) = equipment_slot(id) {
                return slot_value(inv.items.equipment_slot(slot));
            }
            if (0..i32::try_from(CONTAINER_SIZE).unwrap_or(i32::MAX)).contains(&id) {
                return slot_value(inv.items.get(usize::try_from(id).ok()?));
            }
            None
        }
    }
}

/// Sets slot `id` of a player; whether the slot took the stack (a locked slot refuses).
fn set_player_stack(player: &mut Player, id: i32, stack: ItemStack) -> bool {
    let inv = player.inventory_mut();
    match id {
        499 => {
            container_menu_mut(&mut inv.menus).core.carried = stack;
            true
        }
        500..=503 => {
            let Some(cell) = inv
                .menus
                .inventory
                .local
                .as_mut_slice()
                .get_mut(usize::try_from(id - 500).unwrap_or(usize::MAX))
            else {
                return false;
            };
            if cell.is_locked() {
                return false;
            }
            *cell = ItemSlot::from_stack(stack);
            true
        }
        200..=227 => {
            let Some(index) = usize::try_from(id - 200).ok() else {
                return false;
            };
            if inv.ender.get(index).is_locked() {
                return false;
            }
            inv.ender.set(index, ItemSlot::from_stack(stack));
            true
        }
        98 => inv.items.set_main_hand(stack),
        _ => {
            if let Some(slot) = equipment_slot(id) {
                // The equipment slot access refuses a stack whose own slot is another one
                // (the head and hands are exempt; see `equipment_write_ok`).
                if !equipment_write_ok(
                    slot,
                    &stack,
                    plank_game::menu::slot::equipment_slot_for_item(&stack),
                ) {
                    return false;
                }
                let Some(index) = inventory_index(slot) else {
                    return inv.items.set_main_hand(stack);
                };
                if inv.items.is_locked(index) {
                    return false;
                }
                inv.items.set(index, ItemSlot::from_stack(stack));
                return true;
            }
            let Ok(index) = usize::try_from(id) else {
                return false;
            };
            if index >= CONTAINER_SIZE || inv.items.is_locked(index) {
                return false;
            }
            inv.items.set(index, ItemSlot::from_stack(stack));
            true
        }
    }
}

/// [`set_player_stack`], then the equip game event of an equipment slot
/// (`setItemSlot`).
fn set_player_stack_telling(
    state: &mut ServerState,
    connection: ConnectionId,
    id: i32,
    stack: ItemStack,
) -> bool {
    let level = state.player_level(connection);
    let Some(player) = state.players.get_mut(&connection) else {
        return false;
    };
    let Some(slot) = equipment_slot(id) else {
        return set_player_stack(player, id, stack);
    };
    let worn = player.inventory().items.equipment_slot(slot);
    let old = worn.stack().cloned().unwrap_or_default();
    let new = stack.clone();
    if !set_player_stack(player, id, stack) {
        return false;
    }
    if let Some(level) = level {
        state.in_level(level, false, |state| {
            state.post_player_equip(connection, slot, &old, &new);
        });
    }
    true
}

/// The slot an item goes to by its `equippable` component (`getEquipmentSlotForItem` without
/// the species rules): the component's slot where the caller can use it, else the main hand.
fn equippable_slot(stack: &ItemStack) -> Option<EquipmentSlot> {
    plank_game::menu::slot::equippable(stack).map(|equippable| equippable.slot)
}

/// Whether an equipment write takes `stack`: the head and hands take anything; the other
/// slots take the empty stack or a stack whose own equipment slot is this one
/// (`LivingEntity.createEquipmentSlotAccess`'s predicate).
fn equipment_write_ok(
    slot: EquipmentSlot,
    stack: &ItemStack,
    slot_for_item: EquipmentSlot,
) -> bool {
    stack.is_empty()
        || matches!(
            slot,
            EquipmentSlot::Head | EquipmentSlot::Mainhand | EquipmentSlot::Offhand
        )
        || slot_for_item == slot
}

/// A mob's `canUseSlot`: the kinds that restrict a slot (the rest keep the living default,
/// true) — a baby takes no saddle, an untamed mount no saddle either, a baby happy ghast or
/// sulfur cube and an untamed nautilus no body item (`canUseSlot` overrides; the horse kinds
/// whose override returns true keep the default).
fn mob_can_use_slot(mob: &Mob, slot: EquipmentSlot) -> bool {
    let baby = mob.is_baby();
    match &mob.species {
        Species::HappyGhast(_) | Species::SulfurCube(_) if slot == EquipmentSlot::Body => !baby,
        Species::Nautilus(_) | Species::ZombieNautilus(_)
            if matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle) =>
        {
            !baby
                && mob.species.nautilus_base().is_some_and(
                    plank_game::entity::mob::kinds::abstract_nautilus::NautilusBase::is_tame,
                )
        }
        Species::Pig(_) | Species::Strider(_) | Species::Camel(_) | Species::CamelHusk(_)
            if slot == EquipmentSlot::Saddle =>
        {
            !baby
        }
        Species::Donkey(_) | Species::Mule(_) if slot == EquipmentSlot::Saddle => {
            !baby && with_horse(mob, HorseData::is_tamed).unwrap_or(false)
        }
        _ => true,
    }
}

/// A mob's `getEquipmentSlotForItem`: a sulfur cube takes a swallowable item in its body slot.
fn mob_slot_for_item(mob: &Mob, stack: &ItemStack) -> EquipmentSlot {
    if matches!(mob.species, Species::SulfurCube(_))
        && plank_game::entity::mob::kinds::sulfur_cube::is_swallowable(stack.item())
    {
        return EquipmentSlot::Body;
    }
    match equippable_slot(stack) {
        Some(slot) if mob_can_use_slot(mob, slot) => slot,
        _ => EquipmentSlot::Mainhand,
    }
}

/// The chest item of a chested horse's flag slot (`AbstractChestedHorse.getSlot(499)`).
fn chest_item() -> ItemStack {
    plank_items::ItemId::from_name("minecraft:chest")
        .map_or(ItemStack::EMPTY, |id| ItemStack::of(id, 1))
}

/// Whether `stack` is a chest item (`ItemStack.is(Items.CHEST)`, any count).
fn is_chest(stack: &ItemStack) -> bool {
    plank_items::ItemId::from_name("minecraft:chest") == Some(stack.item())
}

/// The stack of the flag slot 499 of a chested-horse kind, `None` for every other mob.
fn chest_slot_stack(mob: &Mob) -> Option<ItemStack> {
    Some(match &mob.species {
        Species::Donkey(data) => data.chest.slot_item().unwrap_or(ItemStack::EMPTY),
        Species::Mule(data) => data.chest.slot_item().unwrap_or(ItemStack::EMPTY),
        Species::Llama(data) if data.chested => chest_item(),
        Species::TraderLlama(data) if data.llama.chested => chest_item(),
        Species::Llama(_) | Species::TraderLlama(_) => ItemStack::EMPTY,
        _ => return None,
    })
}

/// Sets a donkey's or mule's chest flag through slot 499 (`setChest` with `createInventory`:
/// the pack goes when the chest goes).
fn set_donkey_chest(
    chest: &mut ChestData,
    inventory: &mut MobInventory,
    stack: &ItemStack,
) -> bool {
    if stack.is_empty() {
        if chest.chested {
            chest.set_chest(false, inventory);
        }
        true
    } else if is_chest(stack) {
        if !chest.chested {
            chest.set_chest(true, inventory);
        }
        true
    } else {
        false
    }
}

/// Sets a llama's chest flag through slot 499.
fn set_llama_chest(data: &mut LlamaData, stack: &ItemStack) -> bool {
    if stack.is_empty() {
        if data.chested {
            data.chested = false;
            data.create_inventory();
        }
        true
    } else if is_chest(stack) {
        if !data.chested {
            data.chested = true;
            data.create_inventory();
        }
        true
    } else {
        false
    }
}

/// The stack of slot `id` of a mob: equipment, the chest flag slot, the carrier inventories
/// (`mob.inventory.*` at 300) and the horse family's chest container (at 500). A slot the
/// entity has no access for is `None`.
fn mob_stack(mob: &Mob, id: i32) -> Option<ItemStack> {
    if let Some(slot) = equipment_slot(id) {
        return Some(mob.mob.equipment.get(slot).clone());
    }
    if id == 499 {
        return chest_slot_stack(mob);
    }
    if (300..308).contains(&id) {
        let index = usize::try_from(id - 300).ok()?;
        return match &mob.species {
            Species::Villager(state) if index < 8 => Some(state.inventory.get_item(index)),
            Species::WanderingTrader(state) if index < 8 => Some(state.inventory.get_item(index)),
            Species::Piglin(data) if index < 8 => Some(
                data.inventory
                    .get(index)
                    .cloned()
                    .unwrap_or(ItemStack::EMPTY),
            ),
            Species::Pillager(data) if index < 5 => Some(
                data.inventory
                    .get(index)
                    .cloned()
                    .unwrap_or(ItemStack::EMPTY),
            ),
            _ => None,
        };
    }
    let index = usize::try_from(id.checked_sub(500)?).ok()?;
    match &mob.species {
        Species::Donkey(data) => donkey_stack(&data.horse, &data.chest, index),
        Species::Mule(data) => donkey_stack(&data.horse, &data.chest, index),
        Species::Llama(data) if index < data.inventory_size() => {
            slot_value(data.horse.inventory.get(index))
        }
        Species::TraderLlama(data) if index < data.llama.inventory_size() => {
            slot_value(data.llama.horse.inventory.get(index))
        }
        _ => None,
    }
}

/// A donkey's or mule's chest container slot (`AbstractHorse.getSlot(500 + i)` over its
/// 15-slot chest container; Plank keeps it behind the saddle and armour cells).
fn donkey_stack(horse: &HorseData, chest: &ChestData, index: usize) -> Option<ItemStack> {
    if index >= chest.columns() * 3 {
        return None;
    }
    slot_value(horse.inventory.get(CHEST_START + index))
}

/// Sets slot `id` of a mob; whether it took the stack.
fn set_mob_stack(mob: &mut Mob, id: i32, stack: ItemStack) -> bool {
    if let Some(slot) = equipment_slot(id) {
        if !equipment_write_ok(slot, &stack, mob_slot_for_item(mob, &stack)) {
            return false;
        }
        mob.mob.equipment.set(slot, stack);
        return true;
    }
    if id == 499 {
        return match &mut mob.species {
            Species::Donkey(data) => {
                let inventory = &mut data.horse.inventory;
                set_donkey_chest(&mut data.chest, inventory, &stack)
            }
            Species::Mule(data) => {
                let inventory = &mut data.horse.inventory;
                set_donkey_chest(&mut data.chest, inventory, &stack)
            }
            Species::Llama(data) => set_llama_chest(data, &stack),
            Species::TraderLlama(data) => set_llama_chest(&mut data.llama, &stack),
            _ => false,
        };
    }
    if (300..308).contains(&id) {
        let Ok(index) = usize::try_from(id - 300) else {
            return false;
        };
        return match &mut mob.species {
            Species::Villager(state) if index < 8 => {
                state.inventory.set_item(index, stack);
                true
            }
            Species::WanderingTrader(state) if index < 8 => {
                state.inventory.set_item(index, stack);
                true
            }
            Species::Piglin(data) if index < 8 => {
                data.inventory.resize(8, ItemStack::EMPTY);
                data.inventory[index] = stack;
                true
            }
            Species::Pillager(data) if index < 5 => {
                if index >= data.inventory.len() {
                    data.inventory.resize(index + 1, ItemStack::EMPTY);
                }
                data.inventory[index] = stack;
                true
            }
            _ => false,
        };
    }
    let Some(index) = id
        .checked_sub(500)
        .and_then(|index| usize::try_from(index).ok())
    else {
        return false;
    };
    match &mut mob.species {
        Species::Donkey(data) if index < data.chest.columns() * 3 => {
            set_horse_slot(&mut data.horse.inventory, CHEST_START + index, stack)
        }
        Species::Mule(data) if index < data.chest.columns() * 3 => {
            set_horse_slot(&mut data.horse.inventory, CHEST_START + index, stack)
        }
        Species::Llama(data) if index < data.inventory_size() => {
            set_horse_slot(&mut data.horse.inventory, index, stack)
        }
        Species::TraderLlama(data) if index < data.llama.inventory_size() => {
            set_horse_slot(&mut data.llama.horse.inventory, index, stack)
        }
        _ => false,
    }
}

fn set_horse_slot(inventory: &mut MobInventory, index: usize, stack: ItemStack) -> bool {
    if inventory.get(index).is_locked() {
        return false;
    }
    inventory.set(index, ItemSlot::from_stack(stack));
    true
}

/// The stack of slot `id` of a stored (static) entity: a frame's item, an armor stand's
/// equipment.
fn static_stack(stored: &StaticEntity, id: i32) -> Option<ItemStack> {
    match stored.kind() {
        Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame) if id == 0 => {
            Some(stored.frame_item())
        }
        Some(StaticKind::ArmorStand) => {
            equipment_slot(id).map(|slot| armor_stand::item_in(stored, slot))
        }
        _ => None,
    }
}

/// Sets slot `id` of a static entity; whether it took the stack.
fn set_static_stack(stored: &mut StaticEntity, id: i32, stack: &ItemStack) -> bool {
    match stored.kind() {
        Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame) if id == 0 => {
            stored.set_frame_item(stack);
            true
        }
        Some(StaticKind::ArmorStand) => {
            let Some(slot) = equipment_slot(id) else {
                return false;
            };
            if !equipment_write_ok(slot, stack, armor_stand::slot_for_item(&stored.raw, stack)) {
                return false;
            }
            armor_stand::set_item_in(stored, slot, stack);
            true
        }
        _ => false,
    }
}

/// [`set_entity_stack`] on the stored entity `entity`, then the equip game event of a mob's
/// or an armor stand's equipment slot (`setItemSlot`).
fn set_entity_stack_telling(
    world: &mut dyn BlockWorld,
    entity: i32,
    id: i32,
    stack: ItemStack,
) -> bool {
    let Some(record) = world.context().entities.get_mut(entity) else {
        return false;
    };
    let worn = equipment_slot(id).and_then(|slot| {
        let held = match &record.kind {
            EntityKind::Mob(mob) => mob.mob.equipment.get(slot).clone(),
            EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand) => {
                armor_stand::item_in(stored, slot)
            }
            _ => return None,
        };
        Some((slot, held, stack.clone()))
    });
    if !set_entity_stack(record, id, stack) {
        return false;
    }
    if let Some((slot, old, new)) = worn {
        post_equip_event(world, EntityRef::Stored(entity), slot, &old, &new);
    }
    true
}

/// The container size of a chest vehicle (a chest boat or raft 27, a chest minecart 27, a
/// hopper minecart 5); `None` for a vehicle without one. The bounds of
/// `ContainerEntity.getChestVehicleSlot`.
fn vehicle_container_size(kind: VehicleKind) -> Option<usize> {
    match kind {
        VehicleKind::Boat { chest: true, .. } => Some(27),
        VehicleKind::Minecart(minecart) => minecart.container_size(),
        VehicleKind::Boat { .. } => None,
    }
}

/// The stack of slot `id` of a vehicle (its chest container).
fn vehicle_stack(vehicle: &Vehicle, id: i32) -> Option<ItemStack> {
    let size = vehicle_container_size(vehicle.kind)?;
    let index = usize::try_from(id).ok()?;
    if index >= size {
        return None;
    }
    let container = match &vehicle.data {
        VehicleData::Boat(data) => &data.container,
        VehicleData::Minecart(data) => &data.container,
    };
    match container {
        Some(container) => slot_value(&container.slots(size)[index]),
        None => Some(ItemStack::EMPTY),
    }
}

/// Sets slot `id` of a vehicle; whether it took the stack. The stack is limited to the
/// item's max size (`setChestVehicleItem`).
fn set_vehicle_stack(vehicle: &mut Vehicle, id: i32, stack: ItemStack) -> bool {
    let Some(size) = vehicle_container_size(vehicle.kind) else {
        return false;
    };
    let Ok(index) = usize::try_from(id) else {
        return false;
    };
    if index >= size {
        return false;
    }
    let limited = if stack.is_empty() {
        stack
    } else {
        stack.copy_with_count(stack.count().min(stack.max_stack_size()))
    };
    let container = match &mut vehicle.data {
        VehicleData::Boat(data) => &mut data.container,
        VehicleData::Minecart(data) => &mut data.container,
    };
    let container = container.get_or_insert_with(Default::default);
    let mut slots = container.slots(size);
    slots[index] = ItemSlot::from_stack(limited);
    container.set_slots(&slots);
    true
}

/// The stack of slot `id` of a non-player entity (`Entity.getSlot` and its overrides): an
/// item entity's or frame's item, an arrow's pickup stack, a fireball's item, a chest
/// vehicle's container, a static entity's frame or stand equipment, a mob's equipment and
/// inventories.
fn entity_stack(entity: &mut Entity, id: i32) -> Option<ItemStack> {
    match &mut entity.kind {
        EntityKind::Item(item) => (id == 0).then(|| item.stack().clone()),
        EntityKind::Static(stored) => static_stack(stored, id),
        EntityKind::Vehicle(vehicle) => vehicle_stack(vehicle, id),
        EntityKind::Projectile(projectile) => match (&projectile.kind, id) {
            (ProjectileKind::Arrow(arrow) | ProjectileKind::SpectralArrow(arrow), 0) => {
                Some(arrow.item.clone())
            }
            (ProjectileKind::Trident(trident), 0) => Some(trident.arrow.item.clone()),
            (
                ProjectileKind::SmallFireball(fireball) | ProjectileKind::LargeFireball(fireball),
                0,
            ) => Some(fireball.stack.clone()),
            _ => None,
        },
        EntityKind::Mob(mob) => mob_stack(mob, id),
        EntityKind::Display(display) => display.item().filter(|_| id == 0).cloned(),
        _ => None,
    }
}

/// Sets slot `id` of a non-player entity; whether it took the stack.
fn set_entity_stack(entity: &mut Entity, id: i32, stack: ItemStack) -> bool {
    match &mut entity.kind {
        EntityKind::Item(item) if id == 0 => {
            item.set_stack(stack);
            true
        }
        EntityKind::Static(stored) => set_static_stack(stored, id, &stack),
        EntityKind::Vehicle(vehicle) => set_vehicle_stack(vehicle, id, stack),
        EntityKind::Projectile(projectile) => match (&mut projectile.kind, id) {
            (ProjectileKind::Arrow(arrow) | ProjectileKind::SpectralArrow(arrow), 0) => {
                arrow.item = stack;
                true
            }
            (ProjectileKind::Trident(trident), 0) => {
                trident.arrow.item = stack;
                true
            }
            (
                ProjectileKind::SmallFireball(fireball) | ProjectileKind::LargeFireball(fireball),
                0,
            ) => {
                fireball.stack = stack;
                true
            }
            _ => false,
        },
        EntityKind::Mob(mob) => set_mob_stack(mob, id, stack),
        EntityKind::Display(display) => id == 0 && display.set_item(&mut entity.base, stack),
        _ => false,
    }
}

/// Runs `f` over a container block entity's storage at `pos` and commits the changes;
/// `None` when the block has no container block entity.
pub(super) fn with_block_storage<R>(
    state: &mut ServerState,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn Storage) -> R,
) -> Option<R> {
    let mut world = state.level_blocks();
    block_entity::ensure(&mut world, pos)?;
    let (result, changed) = {
        let store = &mut world.context().block_entities;
        let live = store.get_mut(pos)?;
        let before = live.state.clone();
        let result = f(&mut live.storage()?);
        (result, live.state != before)
    };
    // A furnace's `setItem` counts a change for a new input only: what the command wrote
    // into the other slots goes to the block entity's saved form all the same, which is what
    // a break and a save read.
    if changed {
        block_entity::write_through(&mut world, pos);
    }
    block_entity::commit(&mut world, pos);
    Some(result)
}

/// The slots of `ids` that resolve in `target`, in order with their ids; `Err(())` when a
/// block target is not a container.
pub(crate) fn read_slots(
    state: &mut ServerState,
    target: Target,
    ids: &[i32],
) -> Result<Vec<(i32, ItemStack)>, ()> {
    match target {
        Target::Block(pos) => with_block_storage(state, pos, |storage| {
            ids.iter()
                .filter_map(|id| {
                    let index = usize::try_from(*id).ok()?;
                    if index >= storage.size() {
                        return None;
                    }
                    Some((*id, slot_value(storage.get(index))?))
                })
                .collect()
        })
        .ok_or(()),
        Target::Player(connection) => {
            let Some(player) = state.players.get_mut(&connection) else {
                return Ok(Vec::new());
            };
            Ok(ids
                .iter()
                .filter_map(|id| Some((*id, player_stack(player, *id)?)))
                .collect())
        }
        Target::Entity(entity, level) => {
            // The entity lives in its own level; unpack a vehicle container's loot table
            // there, then read its slots.
            let Some(found) = state.in_level(level, false, |state| {
                let mut world = state.level_blocks();
                unpack_vehicle(&mut world, entity, None);
                let Some(entity) = world.context().entities.get_mut(entity) else {
                    return Vec::new();
                };
                ids.iter()
                    .filter_map(|id| Some((*id, entity_stack(entity, *id)?)))
                    .collect()
            }) else {
                return Ok(Vec::new());
            };
            Ok(found)
        }
    }
}

/// The stacks in `ids` of every target of `name`, for `/execute if|unless items`: the `source`
/// access of `/item`. A block that is not a container fails with
/// `commands.item.source.not_a_container`; entity slots that do not resolve are skipped, as
/// in vanilla's `SlotCollection`.
pub(super) fn slots_of(
    context: &Context,
    exec: &mut Exec<'_>,
    access: Access,
    name: &str,
    ids: &[i32],
) -> Result<Vec<ItemStack>, CommandSyntaxError> {
    let targets = resolve_targets(context, exec, access, name)?;
    let mut stacks = Vec::new();
    for named in targets {
        if let Ok(found) = read_slots(exec.state(), named.target, ids) {
            stacks.extend(found.into_iter().map(|(_, stack)| stack));
        } else {
            let Target::Block(pos) = named.target else {
                continue;
            };
            return Err(not_a_container(pos, true));
        }
    }
    Ok(stacks)
}

/// Writes `writes` into `target`, returning how many slots took their stack; `Err(())` when
/// a block target is not a container.
fn write_slots(
    state: &mut ServerState,
    target: Target,
    writes: &[(i32, ItemStack)],
) -> Result<usize, ()> {
    match target {
        Target::Block(pos) => with_block_storage(state, pos, |storage| {
            let mut count = 0;
            for (id, stack) in writes {
                let Some(index) = usize::try_from(*id).ok() else {
                    continue;
                };
                if index >= storage.size() || storage.get(index).is_locked() {
                    continue;
                }
                storage.set(index, ItemSlot::from_stack(stack.clone()));
                count += 1;
            }
            count
        })
        .ok_or(()),
        Target::Player(connection) => {
            if !state.players.contains_key(&connection) {
                return Ok(0);
            }
            let mut count = 0;
            let mut crafting = false;
            for (id, stack) in writes {
                if (500..504).contains(id) {
                    crafting = true;
                }
                if set_player_stack_telling(state, connection, *id, stack.clone()) {
                    count += 1;
                }
            }
            if count > 0
                && let Some(inventory) = command_inventory(state, connection)
            {
                inventory.broadcast_changes();
                if crafting {
                    inventory.inventory_slots_changed();
                }
            }
            // Vanilla's advancement listener announces inside the broadcast, so the
            // announcement precedes the command's feedback.
            let messages = state
                .players
                .get_mut(&connection)
                .map_or_default(crate::game::player::Player::take_advancement_messages);
            for message in messages {
                let board = &state.scoreboard.board;
                let message = crate::game::scoreboard::with_team_name(board, message);
                crate::game::chat::broadcast_advancement(state, message);
            }
            Ok(count)
        }
        Target::Entity(entity, level) => {
            // The entity lives in its own level; unpack a vehicle container's loot table
            // there, then write its slots.
            let Some(count) = state.in_level(level, false, |state| {
                let mut world = state.level_blocks();
                unpack_vehicle(&mut world, entity, None);
                writes
                    .iter()
                    .filter(|(id, stack)| {
                        set_entity_stack_telling(&mut world, entity, *id, stack.clone())
                    })
                    .count()
            }) else {
                return Ok(0);
            };
            Ok(count)
        }
    }
}

/// Sets one slot of `target` without broadcasting (`/loot replace entity`'s per-slot set;
/// the caller broadcasts a player's changes once after the slots, like vanilla). A block
/// target is not set here: `/loot replace block` works on the container itself.
pub(super) fn set_target_slot(
    state: &mut ServerState,
    target: Target,
    id: i32,
    stack: ItemStack,
) -> bool {
    match target {
        Target::Player(connection) => set_player_stack_telling(state, connection, id, stack),
        Target::Entity(entity, level) => state
            .in_level(level, false, |state| {
                let mut world = state.level_blocks();
                unpack_vehicle(&mut world, entity, None);
                set_entity_stack_telling(&mut world, entity, id, stack)
            })
            .unwrap_or(false),
        Target::Block(_) => false,
    }
}

/// Broadcasts a player's slot changes after a `/loot replace entity` (the menu broadcast,
/// the crafting result when a crafting slot changed, then the advancement announcements
/// the broadcast completed, ahead of the command's feedback).
pub(super) fn broadcast_player_changes(
    state: &mut ServerState,
    connection: ConnectionId,
    crafting: bool,
) {
    if let Some(inventory) = command_inventory(state, connection) {
        inventory.broadcast_changes();
        if crafting {
            inventory.inventory_slots_changed();
        }
    }
    let messages = state
        .players
        .get_mut(&connection)
        .map_or_default(crate::game::player::Player::take_advancement_messages);
    for message in messages {
        let board = &state.scoreboard.board;
        let message = crate::game::scoreboard::with_team_name(board, message);
        crate::game::chat::broadcast_advancement(state, message);
    }
}

// =============================================================================================
// Executors
// =============================================================================================

/// The block position of the source (`BlockPos.containing`), the loot origin.
fn source_pos(exec: &Exec<'_>) -> BlockPos {
    let pos = exec.source().pos;
    #[allow(clippy::cast_possible_truncation)] // vanilla floors to an int too
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// Applies an item modifier to `stack` with the level random (the origin is the source
/// position); `None` when the function discards or empties it.
fn apply_modifier(
    state: &mut ServerState,
    function: &Function,
    stack: &ItemStack,
    origin: BlockPos,
) -> Option<ItemStack> {
    let mut world = state.level_blocks();
    let mut random = world.context().random.clone();
    let result = eval::apply_function(function, stack, &world, origin, None, &mut random);
    world.context().random = random;
    result
}

/// The decoded `modifier` argument.
fn decode_modifier(context: &Context) -> Result<Function, CommandSyntaxError> {
    let value = context.argument::<LootModifierValue>("modifier")?;
    if let Some(id) = value.reference() {
        return Err(no_such_element(id.to_string(), "minecraft:item_modifier"));
    }
    let json = value.inline_json().unwrap_or(serde_json::Value::Null);
    table::decode_function(&json).map_err(|error| {
        arg_error(
            "argument.resource_or_id.failed_to_parse",
            vec![text_arg(error)],
        )
    })
}

fn no_such_element(id: String, registry: &str) -> CommandSyntaxError {
    arg_error(
        "argument.resource_or_id.no_such_element",
        vec![text_arg(id), text_arg(registry.to_owned())],
    )
}

/// `commands.item.<kind>.not_a_container` (kind `target` or `source`).
pub(super) fn not_a_container(pos: BlockPos, source: bool) -> CommandSyntaxError {
    command_error_key_with(
        if source {
            "commands.item.source.not_a_container"
        } else {
            "commands.item.target.not_a_container"
        },
        vec![
            TranslationArg::Int(pos.x),
            TranslationArg::Int(pos.y),
            TranslationArg::Int(pos.z),
        ],
    )
}

/// `commands.item.<kind>.no_such_slot` for a named range.
fn no_such_slot(name: &str, source: bool) -> CommandSyntaxError {
    command_error_key_with(
        if source {
            "commands.item.source.no_such_slot"
        } else {
            "commands.item.target.no_such_slot"
        },
        vec![TranslationArg::Component(TextComponent::text(
            name.to_owned(),
        ))],
    )
}

/// `commands.item.target.failed` (with the known item when there is one; the argument is
/// the stack's plain text form, `count` and registry id, as vanilla passes the stack).
fn target_failed(known: Option<&ItemStack>) -> CommandSyntaxError {
    match known {
        Some(stack) => command_error_key_with(
            "commands.item.target.failed.known_item",
            vec![TranslationArg::Component(TextComponent::text(format!(
                "{} {}",
                stack.count(),
                stack.item().name()
            )))],
        ),
        None => command_error_key("commands.item.target.failed", Vec::new()),
    }
}

/// `setItem`: one stack into the range.
fn set_with(
    context: &Context,
    exec: &mut Exec<'_>,
    access: Access,
    distributor: Distributor,
    count: i32,
) -> CommandOutcome {
    let input = context.argument::<ItemInput>("item")?;
    let stack = input.create_stack(count)?;
    let slot_source = context.argument::<SlotSourceValue>("slots")?.clone();
    let targets = resolve_targets(context, exec, access, "target")?;
    let items = [stack.clone()];
    distribute(
        exec,
        &targets,
        &slot_source,
        distributor,
        &items,
        Some(&stack),
        None,
    )
}

/// `setItems` from a source range (with an optional item modifier).
fn set_from(
    context: &Context,
    exec: &mut Exec<'_>,
    access: Access,
    distributor: Distributor,
    source: Access,
    modifier: Option<&Function>,
) -> CommandOutcome {
    let slot_source = context.argument::<SlotSourceValue>("slots")?.clone();
    let source_slots = context.argument::<SlotSourceValue>("sourceSlots")?.clone();
    let targets = resolve_targets(context, exec, access, "target")?;
    let sources = resolve_targets(context, exec, source, "source")?;
    let origin = source_pos(exec);
    let mut items = Vec::new();
    for named in &sources {
        let found =
            read_slots(exec.state(), named.target, &source_slots.slots).map_err(
                |()| match named.target {
                    Target::Block(pos) => not_a_container(pos, true),
                    _ => no_such_slot(&source_slots.name, true),
                },
            )?;
        for (_, stack) in found {
            items.push(match modifier {
                Some(function) => apply_modifier(exec.state(), function, &stack, origin)
                    .unwrap_or(ItemStack::EMPTY),
                None => stack,
            });
        }
    }
    if items.is_empty() {
        return Err(no_such_slot(&source_slots.name, true));
    }
    distribute(
        exec,
        &targets,
        &slot_source,
        distributor,
        &items,
        None,
        None,
    )
}

/// `modifyItems`: the modifier over every non-empty slot.
fn modify(context: &Context, exec: &mut Exec<'_>, access: Access) -> CommandOutcome {
    let modifier = decode_modifier(context)?;
    let slot_source = context.argument::<SlotSourceValue>("slots")?.clone();
    let targets = resolve_targets(context, exec, access, "target")?;
    distribute(
        exec,
        &targets,
        &slot_source,
        Distributor::Replace,
        &[],
        None,
        Some(&modifier),
    )
}

// =============================================================================================
// Distribution
// =============================================================================================

/// What distributing into the targets did (vanilla's `CommandResponseTracker`).
#[derive(Debug, Default)]
struct Tracker {
    /// Total changed slots over every target.
    total: usize,
    /// Each target's display name and changed slot count.
    per_target: Vec<(TextComponent, usize)>,
}

impl Tracker {
    fn track(&mut self, name: TextComponent, changed: usize) {
        self.total += changed;
        self.per_target.push((name, changed));
    }

    /// The targets whose count is non-zero.
    fn non_zero(&self) -> Vec<&(TextComponent, usize)> {
        self.per_target
            .iter()
            .filter(|(_, changed)| *changed > 0)
            .collect()
    }
}

/// Replaces or modifies the target range and reports like vanilla.
#[allow(clippy::too_many_arguments, reason = "one path of vanilla's setItems")]
fn distribute(
    exec: &mut Exec<'_>,
    targets: &[NamedTarget],
    slot_source: &SlotSourceValue,
    distributor: Distributor,
    items: &[ItemStack],
    known: Option<&ItemStack>,
    modifier: Option<&Function>,
) -> CommandOutcome {
    let origin = source_pos(exec);
    let mut tracker = Tracker::default();
    let mut selected = 0usize;
    for named in targets {
        let found =
            read_slots(exec.state(), named.target, &slot_source.slots).map_err(|()| match named
                .target
            {
                Target::Block(pos) => not_a_container(pos, false),
                _ => no_such_slot(&slot_source.name, false),
            })?;
        let mut writes = Vec::new();
        let mut selected_here = 0usize;
        let mut item_index = 0usize;
        for (id, current) in found {
            if let Some(modifier) = modifier {
                if current.is_empty() {
                    continue;
                }
                selected_here += 1;
                let next = apply_modifier(exec.state(), modifier, &current, origin)
                    .unwrap_or(ItemStack::EMPTY);
                writes.push((id, next));
            } else {
                let Some(next) = distributor.next(items, item_index) else {
                    break;
                };
                selected_here += 1;
                item_index += 1;
                writes.push((id, next));
            }
        }
        selected += selected_here;
        let changed =
            write_slots(exec.state(), named.target, &writes).map_err(|()| match named.target {
                Target::Block(pos) => not_a_container(pos, false),
                _ => no_such_slot(&slot_source.name, false),
            })?;
        // Vanilla builds the feedback from the entity's live display name, so an item
        // entity names its new stack, not the one it held at targeting time.
        let name = match named.target {
            Target::Entity(id, _) => exec
                .state()
                .command_entities()
                .into_iter()
                .find(|view| view.id == id)
                .map_or_else(|| named.name.clone(), |view| view.display_name),
            _ => named.name.clone(),
        };
        tracker.track(name, changed);
    }
    if selected == 0 {
        return Err(no_such_slot(&slot_source.name, false));
    }
    let block = match targets {
        [
            NamedTarget {
                target: Target::Block(pos),
                ..
            },
        ] => Some(*pos),
        _ => None,
    };
    finish(exec, &tracker, known, modifier.is_some(), block)
}

/// Sends the feedback of a finished operation and returns its result (the total changed).
fn finish(
    exec: &mut Exec<'_>,
    tracker: &Tracker,
    known: Option<&ItemStack>,
    modify: bool,
    block: Option<BlockPos>,
) -> CommandOutcome {
    let total = tracker.total;
    if let Some(pos) = block {
        if total == 0 {
            return Err(target_failed(known));
        }
        let count = TranslationArg::Int(i32::try_from(total).unwrap_or(i32::MAX));
        let message = match (modify, known) {
            (false, Some(stack)) => TextComponent::translatable_with(
                "commands.item.block.replace.success.known_item",
                vec![
                    count,
                    TranslationArg::Int(pos.x),
                    TranslationArg::Int(pos.y),
                    TranslationArg::Int(pos.z),
                    TranslationArg::Component(display_name(stack)),
                ],
            ),
            (true, _) => TextComponent::translatable_with(
                "commands.item.block.modify.success",
                vec![
                    count,
                    TranslationArg::Int(pos.x),
                    TranslationArg::Int(pos.y),
                    TranslationArg::Int(pos.z),
                ],
            ),
            (false, None) => TextComponent::translatable_with(
                "commands.item.block.replace.success",
                vec![
                    count,
                    TranslationArg::Int(pos.x),
                    TranslationArg::Int(pos.y),
                    TranslationArg::Int(pos.z),
                ],
            ),
        };
        exec.success(message, true);
        return Ok(i32::try_from(total).unwrap_or(i32::MAX).into());
    }
    let changed = tracker.non_zero();
    if changed.is_empty() {
        return Err(target_failed(known));
    }
    let message = success_message(tracker, known, modify);
    exec.success(message, true);
    Ok(i32::try_from(total).unwrap_or(i32::MAX).into())
}

/// The success message: one target uses the single form with the total, several the
/// multiple form with the number of changed targets.
fn success_message(tracker: &Tracker, known: Option<&ItemStack>, modify: bool) -> TextComponent {
    let non_zero = tracker.non_zero();
    let total = i32::try_from(tracker.total).unwrap_or(i32::MAX);
    if let [one] = non_zero.as_slice() {
        return entity_message(total, &one.0, known, modify);
    }
    let count = i32::try_from(non_zero.len()).unwrap_or(i32::MAX);
    if let Some(stack) = known {
        TextComponent::translatable_with(
            "commands.item.entity.replace.success.multiple.known_item",
            vec![
                TranslationArg::Int(count),
                TranslationArg::Component(display_name(stack)),
            ],
        )
    } else if modify {
        TextComponent::translatable_with(
            "commands.item.entity.modify.success.multiple",
            vec![TranslationArg::Int(count)],
        )
    } else {
        TextComponent::translatable_with(
            "commands.item.entity.replace.success.multiple",
            vec![TranslationArg::Int(count)],
        )
    }
}

fn entity_message(
    slot_count: i32,
    name: &TextComponent,
    known: Option<&ItemStack>,
    modify: bool,
) -> TextComponent {
    if let Some(stack) = known {
        return TextComponent::translatable_with(
            "commands.item.entity.replace.success.single.known_item",
            vec![
                TranslationArg::Int(slot_count),
                TranslationArg::Component(name.clone()),
                TranslationArg::Component(display_name(stack)),
            ],
        );
    }
    TextComponent::translatable_with(
        if modify {
            "commands.item.entity.modify.success.single"
        } else {
            "commands.item.entity.replace.success.single"
        },
        vec![
            TranslationArg::Int(slot_count),
            TranslationArg::Component(name.clone()),
        ],
    )
}

fn block_message(
    pos: BlockPos,
    slot_count: i32,
    known: Option<&ItemStack>,
    modify: bool,
) -> TextComponent {
    if let Some(stack) = known {
        return TextComponent::translatable_with(
            "commands.item.block.replace.success.known_item",
            vec![
                TranslationArg::Int(slot_count),
                TranslationArg::Int(pos.x),
                TranslationArg::Int(pos.y),
                TranslationArg::Int(pos.z),
                TranslationArg::Component(display_name(stack)),
            ],
        );
    }
    TextComponent::translatable_with(
        if modify {
            "commands.item.block.modify.success"
        } else {
            "commands.item.block.replace.success"
        },
        vec![
            TranslationArg::Int(slot_count),
            TranslationArg::Int(pos.x),
            TranslationArg::Int(pos.y),
            TranslationArg::Int(pos.z),
        ],
    )
}

#[cfg(test)]
mod tests {
    use plank_game::world::BlockWorld;
    use plank_items::{ItemId, ItemStack};

    use super::super::setblock::test_support::{key, server};
    use super::*;

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    #[test]
    fn replaces_the_main_hand() {
        let mut server = server();
        server.run("item replace entity @s weapon.mainhand with minecraft:diamond");
        // Vanilla announces the advancement it completes before the command's feedback.
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "chat.type.advancement.task");
        assert_eq!(
            key(&chats[1]),
            "commands.item.entity.replace.success.single.known_item"
        );
        let inventory = &server.state.players[&1].inventory().items;
        assert_eq!(inventory.main_hand_stack(), stack("minecraft:diamond", 1));
    }

    #[test]
    fn replaces_with_a_count_and_reads_the_stack() {
        let mut server = server();
        server.run("item replace entity @s hotbar.0 with minecraft:stick 5");
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        assert_eq!(
            server.state.players[&1].inventory().items.stack(0),
            Some(stack("minecraft:stick", 5))
        );
    }

    /// The wildcard ranges work in `/item` and `execute if|unless items`, in both versions.
    #[test]
    fn wildcard_slot_ranges_work_in_commands() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                for (slot, range) in [
                    ("container.3", "container.*"),
                    ("hotbar.3", "hotbar.*"),
                    ("inventory.3", "inventory.*"),
                    ("weapon.offhand", "weapon.*"),
                    ("armor.head", "armor.*"),
                ] {
                    server.run(&format!(
                        "item replace entity @s {slot} with minecraft:diamond"
                    ));
                    server.chats();
                    server.run(&format!(
                        "execute if items entity @s {range} minecraft:diamond"
                    ));
                    assert_eq!(
                        server.only_key(),
                        "commands.execute.conditional.pass_count",
                        "{version} {range}"
                    );
                    server.run(&format!(
                        "execute unless items entity @s {range} minecraft:diamond"
                    ));
                    assert_eq!(
                        server.only_key(),
                        "commands.execute.conditional.fail_count",
                        "{version} {range}"
                    );
                    server.run(&format!("item replace entity @s {slot} with minecraft:air"));
                    server.chats();
                }
                server.run("item replace entity @s hotbar.* with minecraft:stick 2");
                assert_eq!(
                    server.only_key(),
                    "commands.item.entity.replace.success.single.known_item",
                    "{version}"
                );
                // `replace` hands each item out once: one item fills the first slot.
                assert_eq!(
                    server.state.players[&1].inventory().items.stack(0),
                    Some(stack("minecraft:stick", 2)),
                    "{version}"
                );
            });
        }
    }

    #[test]
    fn modifies_with_set_count() {
        let mut server = server();
        server.run("item replace entity @s weapon.mainhand with minecraft:stick 3");
        server.chats();
        server.run("item modify entity @s weapon.mainhand {type:\"minecraft:set_count\",count:7}");
        assert_eq!(
            server.only_key(),
            "commands.item.entity.modify.success.single"
        );
        assert_eq!(
            server.state.players[&1].inventory().items.main_hand_stack(),
            stack("minecraft:stick", 7)
        );
        server.run(
            "item modify entity @s weapon.mainhand {type:\"minecraft:set_count\",count:2,add:true}",
        );
        assert_eq!(
            server.state.players[&1].inventory().items.main_hand_stack(),
            stack("minecraft:stick", 9)
        );
    }

    #[test]
    fn slots_cover_armor_ender_chest_and_the_cursor() {
        let mut server = server();
        server.run("item replace entity @s armor.head with minecraft:golden_helmet");
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        assert_eq!(
            server.state.players[&1]
                .inventory()
                .items
                .equipment_slot(EquipmentSlot::Head)
                .stack(),
            Some(&stack("minecraft:golden_helmet", 1))
        );
        server.run("item replace entity @s enderchest.0 with minecraft:diamond 3");
        assert_eq!(
            server.state.players[&1].inventory().ender.slots()[0].stack(),
            Some(&stack("minecraft:diamond", 3))
        );
        server.run("item replace entity @s player.cursor with minecraft:apple");
        assert_eq!(
            server.state.players[&1]
                .inventory()
                .menus
                .inventory
                .core
                .carried,
            stack("minecraft:apple", 1)
        );
    }

    #[test]
    fn copies_from_another_slot() {
        let mut server = server();
        server.run("item replace entity @s hotbar.0 with minecraft:apple 4");
        server.chats();
        server.run("item replace entity @s hotbar.1 from entity @s hotbar.0");
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single"
        );
        assert_eq!(
            server.state.players[&1].inventory().items.stack(1),
            Some(stack("minecraft:apple", 4))
        );
    }

    #[test]
    fn block_targets_use_the_container() {
        let mut server = server();
        server.run("setblock 0 -60 0 chest");
        server.chats();
        server.run("item replace block 0 -60 0 container.0 with minecraft:stone 7");
        assert_eq!(
            server.only_key(),
            "commands.item.block.replace.success.known_item"
        );
        let nbt = server
            .state
            .level_blocks()
            .block_entity(BlockPos::new(0, -60, 0))
            .unwrap()
            .nbt
            .clone();
        let (contents, _) =
            plank_game::container::block_entity::ContainerContents::decode(&nbt, 27);
        assert_eq!(
            contents.slots().first().and_then(ItemSlot::stack),
            Some(&stack("minecraft:stone", 7))
        );
    }

    /// The items a broken block left, by name: in the outbox or already in the level.
    fn left_behind(
        server: &crate::game::commands::builtin::setblock::test_support::Server,
    ) -> Vec<(&'static str, i32)> {
        use plank_game::entity::EntityKind;
        use plank_game::world::events::WorldEvent;

        let context = &server.state.block_changes.context;
        let mut left: Vec<(&'static str, i32)> = context
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::SpawnItem { stack, .. } => Some((stack.item().name(), stack.count())),
                _ => None,
            })
            .chain(context.entities.iter().filter_map(|e| match &e.kind {
                EntityKind::Item(item) => Some((item.stack().item().name(), item.stack().count())),
                _ => None,
            }))
            .collect();
        left.sort_unstable();
        left
    }

    /// A furnace's `setItem` counts no change for its fuel, its result or a new count of the
    /// same input; the command's write stands in the block entity all the same.
    #[test]
    fn a_broken_furnace_gives_what_a_command_put_into_it() {
        for kind in ["furnace", "smoker", "blast_furnace"] {
            let mut server = server();
            server.run(&format!("setblock 0 -60 0 {kind}"));
            server.run("item replace block 0 -60 0 container.0 with minecraft:cobblestone 1");
            for (slot, item) in [(0, "cobblestone 7"), (1, "coal 3"), (2, "stone 2")] {
                server.run(&format!(
                    "item replace block 0 -60 0 container.{slot} with minecraft:{item}"
                ));
            }
            server.run("setblock 0 -60 0 air destroy");
            let left = left_behind(&server);
            for stack in [
                ("minecraft:coal", 3),
                ("minecraft:cobblestone", 7),
                ("minecraft:stone", 2),
            ] {
                assert!(left.contains(&stack), "{kind}: {left:?}");
            }
        }
    }

    /// A target in another level is read and written there, not in the command's level.
    #[test]
    fn an_entity_target_in_another_level_is_read_and_written_there() {
        use plank_ports::LevelId;
        use plank_types::Vec3;

        use crate::game::commands::builtin::setblock::test_support::join;
        use crate::game::tests::levels::{run, saved_in, state_with_levels, three_levels};

        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(plank_types::GameProfile::offline("Alex").id, saved_in(1));
        let _alex = join(&mut state, &storage, &channel, 1, "Alex");
        run(&mut state, &storage, &channel, 8);
        // A pig in the nether; the command below runs in the overworld.
        let pig = state
            .in_level(LevelId::NETHER, false, |state| {
                state.summon_entity("minecraft:pig", Vec3::new(0.5, 64.0, 0.5), None)
            })
            .unwrap()
            .unwrap();
        let held = |state: &mut crate::game::ServerState| {
            state
                .in_level(LevelId::NETHER, false, |state| {
                    let world = state.level_blocks();
                    let entity = world.context_ref().entities.get(pig)?;
                    let EntityKind::Mob(mob) = &entity.kind else {
                        return None;
                    };
                    Some(mob.mob.equipment.get(EquipmentSlot::Mainhand).clone())
                })
                .flatten()
        };
        let stone = plank_items::ItemId::from_name("minecraft:stone").unwrap();
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                state.console_command(
                    "item replace entity @e[type=minecraft:pig] weapon.mainhand with minecraft:stone",
                );
                assert_eq!(
                    held(&mut state).map(|stack| stack.item()),
                    Some(stone),
                    "{version}"
                );
            });
        }
    }

    #[test]
    fn item_modify_follows_the_running_version() {
        let mut server = server();
        server.run("item replace entity @s weapon.mainhand with minecraft:potion");
        server.chats();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            server.run(
                "item modify entity @s weapon.mainhand {type:\"minecraft:set_potion\",id:\"minecraft:freezing\"}",
            );
            assert_eq!(server.only_key(), "argument.resource_or_id.failed_to_parse");
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run(
                "item modify entity @s weapon.mainhand {type:\"minecraft:set_potion\",id:\"minecraft:freezing\"}",
            );
            assert_eq!(
                server.only_key(),
                "commands.item.entity.modify.success.single"
            );
        });
    }

    #[test]
    fn errors_follow_vanilla() {
        let mut server = server();
        server.run("item replace entity @s mob.inventory.0 with minecraft:stone");
        assert_eq!(server.only_key(), "commands.item.target.no_such_slot");
        server.run("item replace block 0 -60 0 container.0 with minecraft:stone");
        assert_eq!(server.only_key(), "commands.item.target.not_a_container");
        server.run("item replace entity @s weapon.mainhand from entity @s horse.14");
        assert_eq!(server.only_key(), "commands.item.source.no_such_slot");
        server.run("item modify entity @s weapon.mainhand {type:\"minecraft:nope\"}");
        assert_eq!(server.only_key(), "argument.resource_or_id.failed_to_parse");
        server.run("item replace entity @s weapon.mainhand from block 0 -60 0 container.0");
        assert_eq!(server.only_key(), "commands.item.source.not_a_container");
    }

    /// A replaced armor slot posts its equip event, for a player and for a mob.
    #[test]
    fn replacing_an_armor_slot_posts_the_equip_event() {
        use plank_game::entity::EntityRef;
        use plank_game::world::game_event::GameEvent;

        let mut server = server();
        let feet = server.state.players[&1].pos();
        let player = EntityRef::Player(server.state.players[&1].entity_id());
        let zombie = server
            .state
            .summon_entity("minecraft:zombie", feet, None)
            .unwrap();
        server
            .state
            .block_changes
            .context
            .entities
            .get_mut(zombie)
            .unwrap()
            .base
            .tick_count = 1;
        server.state.capture_game_events(feet);
        let posted = |server: &mut super::super::setblock::test_support::Server, command: &str| {
            server.run(command);
            server
                .state
                .take_captured_game_events()
                .into_iter()
                .filter(|post| post.event == GameEvent::EQUIP || post.event == GameEvent::UNEQUIP)
                .map(|post| (post.event, post.context.source))
                .collect::<Vec<_>>()
        };
        let zombie = EntityRef::Stored(zombie);
        for (target, source) in [("@s", player), ("@e[type=minecraft:zombie]", zombie)] {
            let put = format!("item replace entity {target} armor.head with minecraft:iron_helmet");
            assert_eq!(
                posted(&mut server, &put),
                [(GameEvent::EQUIP, Some(source))],
                "{target}"
            );
            let clear = format!("item replace entity {target} armor.head with minecraft:air");
            assert_eq!(
                posted(&mut server, &clear),
                [(GameEvent::UNEQUIP, Some(source))],
                "{target}"
            );
        }
    }

    #[test]
    fn the_tree_has_the_four_operations() {
        use plank_protocol::packets::play::command::CommandNodeKind;

        use crate::game::commands::tree::commands_packet;

        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let mut operations = Vec::new();
        for root in &packet.nodes[0].children {
            let node = &packet.nodes[usize::try_from(*root).unwrap()];
            if let CommandNodeKind::Literal { name } = &node.kind
                && name == "item"
            {
                for child in &node.children {
                    let child = &packet.nodes[usize::try_from(*child).unwrap()];
                    if let CommandNodeKind::Literal { name } = &child.kind {
                        operations.push(name.clone());
                    }
                }
            }
        }
        operations.sort();
        assert_eq!(operations, ["fill", "modify", "override", "replace"]);
    }

    // ---------------------------------------------------------------------------------------
    // Every entity's slots (`Entity.getSlot` and its overrides), shared with `/loot replace`.
    // ---------------------------------------------------------------------------------------

    use plank_game::entity::mob::species::Species;
    use plank_types::Vec3;

    use super::super::setblock::test_support::Server;

    fn mob_of(server: &Server, id: i32) -> &Mob {
        let entity = server
            .state
            .block_changes
            .context
            .entities
            .get(id)
            .expect("entity");
        match &entity.kind {
            EntityKind::Mob(mob) => mob.as_ref(),
            _ => panic!("a mob"),
        }
    }

    #[test]
    fn item_entity_and_frame_contents_slots() {
        let mut server = server();
        let mut nbt = plank_nbt::Compound::new();
        nbt.insert(
            "Item",
            plank_nbt::Tag::Compound(stack("minecraft:apple", 2).to_nbt().unwrap()),
        );
        let item = server
            .state
            .summon_entity("minecraft:item", Vec3::new(0.5, -60.0, 0.5), Some(&nbt))
            .unwrap();
        let frame = server
            .state
            .summon_entity("minecraft:item_frame", Vec3::new(2.5, -60.0, 2.5), None)
            .unwrap();
        server.chats();
        server.run(
            "item replace entity @e[type=minecraft:item,limit=1] contents with minecraft:stick 5",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        let entity = server
            .state
            .block_changes
            .context
            .entities
            .get(item)
            .unwrap();
        let EntityKind::Item(held) = &entity.kind else {
            panic!("an item entity");
        };
        assert_eq!(held.stack(), &stack("minecraft:stick", 5));
        server.run(
            "item replace entity @e[type=minecraft:item_frame,limit=1] contents with minecraft:apple 3",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        let entity = server
            .state
            .block_changes
            .context
            .entities
            .get(frame)
            .unwrap();
        let EntityKind::Static(stored) = &entity.kind else {
            panic!("a static entity");
        };
        assert_eq!(stored.frame_item(), stack("minecraft:apple", 1));
    }

    #[test]
    fn armor_stand_and_equipment_validation() {
        let mut server = server();
        let stand = server
            .state
            .summon_entity("minecraft:armor_stand", Vec3::new(0.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        // A plain block is no chestplate: the equipment slot access refuses it.
        server.run(
            "item replace entity @e[type=minecraft:armor_stand,limit=1] armor.chest with minecraft:stone",
        );
        assert_eq!(server.only_key(), "commands.item.target.failed.known_item");
        server.run(
            "item replace entity @e[type=minecraft:armor_stand,limit=1] armor.chest with minecraft:iron_chestplate",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        let entity = server
            .state
            .block_changes
            .context
            .entities
            .get(stand)
            .unwrap();
        let EntityKind::Static(stored) = &entity.kind else {
            panic!("a static entity");
        };
        assert_eq!(
            plank_game::entity::static_entity::armor_stand::item_in(stored, EquipmentSlot::Chest),
            stack("minecraft:iron_chestplate", 1)
        );
        // The same refusal on the player, and the baby pig's saddle slot.
        server.run("item replace entity @s armor.chest with minecraft:stone");
        assert_eq!(server.only_key(), "commands.item.target.failed.known_item");
        let mut pig_nbt = plank_nbt::Compound::new();
        pig_nbt.insert("Age", plank_nbt::Tag::Int(-1000));
        let pig = server
            .state
            .summon_entity("minecraft:pig", Vec3::new(3.5, -60.0, 0.5), Some(&pig_nbt))
            .unwrap();
        server.chats();
        server
            .run("item replace entity @e[type=minecraft:pig,limit=1] saddle with minecraft:saddle");
        assert_eq!(server.only_key(), "commands.item.target.failed.known_item");
        assert!(
            mob_of(&server, pig)
                .mob
                .equipment
                .get(EquipmentSlot::Saddle)
                .is_empty()
        );
        // A sulfur cube takes a swallowable block in its body slot.
        server
            .state
            .summon_entity("minecraft:sulfur_cube", Vec3::new(5.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run(
            "item replace entity @e[type=minecraft:sulfur_cube,limit=1] armor.body with minecraft:oak_planks",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
    }

    #[test]
    fn vehicle_container_slots() {
        use plank_game::entity::vehicle::{VehicleData, VehicleKind};

        let mut server = server();
        let cart = server
            .state
            .summon_entity("minecraft:chest_minecart", Vec3::new(0.5, -60.0, 0.5), None)
            .unwrap();
        let boat = server
            .state
            .summon_entity("minecraft:oak_chest_boat", Vec3::new(3.5, -60.0, 0.5), None)
            .unwrap();
        server
            .state
            .summon_entity("minecraft:oak_boat", Vec3::new(5.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run(
            "item replace entity @e[type=minecraft:chest_minecart,limit=1] container.0 with minecraft:stone 7",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        server.run(
            "item replace entity @e[type=minecraft:oak_chest_boat,limit=1] contents with minecraft:apple 2",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        server.run(
            "item replace entity @e[type=minecraft:oak_boat,limit=1] container.0 with minecraft:stone",
        );
        assert_eq!(server.only_key(), "commands.item.target.no_such_slot");
        let slots_of = |server: &Server, id: i32| {
            let entity = server.state.block_changes.context.entities.get(id).unwrap();
            let EntityKind::Vehicle(vehicle) = &entity.kind else {
                panic!("a vehicle");
            };
            match (&vehicle.kind, &vehicle.data) {
                (VehicleKind::Minecart(kind), VehicleData::Minecart(data)) => data
                    .container
                    .as_ref()
                    .unwrap()
                    .slots(kind.container_size().unwrap())[0]
                    .stack()
                    .cloned(),
                (VehicleKind::Boat { .. }, VehicleData::Boat(data)) => {
                    data.container.as_ref().unwrap().slots(27)[0]
                        .stack()
                        .cloned()
                }
                _ => None,
            }
        };
        assert_eq!(slots_of(&server, cart), Some(stack("minecraft:stone", 7)));
        assert_eq!(slots_of(&server, boat), Some(stack("minecraft:apple", 2)));
    }

    #[test]
    fn mob_inventory_slots() {
        let mut server = server();
        let villager = server
            .state
            .summon_entity("minecraft:villager", Vec3::new(0.5, -60.0, 0.5), None)
            .unwrap();
        let piglin = server
            .state
            .summon_entity("minecraft:piglin", Vec3::new(3.5, -60.0, 0.5), None)
            .unwrap();
        let pillager = server
            .state
            .summon_entity("minecraft:pillager", Vec3::new(5.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run(
            "item replace entity @e[type=minecraft:villager,limit=1] mob.inventory.0 with minecraft:bread 3",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        server.run(
            "item replace entity @e[type=minecraft:piglin,limit=1] mob.inventory.1 with minecraft:gold_ingot 4",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        server.run(
            "item replace entity @e[type=minecraft:pillager,limit=1] mob.inventory.4 with minecraft:crossbow",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        server.run(
            "item replace entity @e[type=minecraft:pillager,limit=1] mob.inventory.5 with minecraft:crossbow",
        );
        assert_eq!(server.only_key(), "commands.item.target.no_such_slot");
        let Species::Villager(state) = &mob_of(&server, villager).species else {
            panic!("a villager");
        };
        assert_eq!(state.inventory.get_item(0), stack("minecraft:bread", 3));
        let Species::Piglin(data) = &mob_of(&server, piglin).species else {
            panic!("a piglin");
        };
        assert_eq!(data.inventory[1], stack("minecraft:gold_ingot", 4));
        let Species::Pillager(data) = &mob_of(&server, pillager).species else {
            panic!("a pillager");
        };
        assert_eq!(data.inventory[4], stack("minecraft:crossbow", 1));
    }

    /// A llama's pack is made anew only when the chest flag changes; anything that is not a
    /// chest is refused.
    #[test]
    fn a_llama_pack_is_rebuilt_only_when_the_chest_changes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut data = LlamaData {
            strength: 3,
            ..LlamaData::default()
        };
        assert!(set_llama_chest(&mut data, &stack("minecraft:chest", 1)));
        assert!(data.chested);
        let held = stack("minecraft:stick", 2);
        data.horse
            .inventory
            .set(1, plank_items::ItemSlot::from_stack(held.clone()));
        assert!(set_llama_chest(&mut data, &stack("minecraft:chest", 3)));
        assert!(!set_llama_chest(&mut data, &stack("minecraft:stone", 1)));
        assert_eq!(data.horse.inventory.get(1).stack(), Some(&held));
        assert!(set_llama_chest(&mut data, &ItemStack::EMPTY));
        assert!(!data.chested);
        assert_eq!(data.horse.inventory.get(1).stack(), None);
    }

    #[test]
    fn horse_family_slots() {
        let mut server = server();
        // A chested donkey: `horse.N` is the chest container (fifteen slots), `horse.chest`
        // the chest flag slot.
        let mut items = plank_nbt::Compound::new();
        items.insert("ChestedHorse", plank_nbt::Tag::Byte(1));
        items.insert(
            "Items",
            plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(
                stack("minecraft:apple", 2)
                    .to_nbt()
                    .unwrap()
                    .with("Slot", plank_nbt::Tag::Byte(0)),
            )]),
        );
        let donkey = server
            .state
            .summon_entity("minecraft:donkey", Vec3::new(0.5, -60.0, 0.5), Some(&items))
            .unwrap();
        server
            .state
            .summon_entity("minecraft:horse", Vec3::new(3.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run(
            "item replace entity @e[type=minecraft:donkey,limit=1] horse.0 with minecraft:stick 7",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        // `horse.15` is no slot range name at all (the ranges stop at 14): a parse error.
        server.run(
            "item replace entity @e[type=minecraft:donkey,limit=1] horse.15 with minecraft:stick",
        );
        assert_eq!(server.only_key(), "argument.resource_or_id.no_such_element");
        server.run(
            "item replace entity @e[type=minecraft:horse,limit=1] horse.0 with minecraft:stick",
        );
        assert_eq!(server.only_key(), "commands.item.target.no_such_slot");
        let donkey_chest = |server: &Server| {
            let Species::Donkey(data) = &mob_of(server, donkey).species else {
                panic!("a donkey");
            };
            (
                data.chest.chested,
                data.horse
                    .inventory
                    .get(plank_game::entity::mob::inventory::CHEST_START)
                    .stack()
                    .cloned(),
            )
        };
        assert_eq!(
            donkey_chest(&server),
            (true, Some(stack("minecraft:stick", 7)))
        );
        // The chest slot takes a chest and nothing else; clearing it takes the pack away.
        server.run(
            "item replace entity @e[type=minecraft:donkey,limit=1] horse.chest with minecraft:stone",
        );
        assert_eq!(server.only_key(), "commands.item.target.failed.known_item");
        server.run(
            "item replace entity @e[type=minecraft:donkey,limit=1] horse.chest with minecraft:air",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        assert_eq!(donkey_chest(&server), (false, None));
        // A chested llama of strength 3 has nine chest slots.
        let mut llama_nbt = plank_nbt::Compound::new();
        llama_nbt.insert("ChestedHorse", plank_nbt::Tag::Byte(1));
        llama_nbt.insert("Strength", plank_nbt::Tag::Int(3));
        let llama = server
            .state
            .summon_entity(
                "minecraft:llama",
                Vec3::new(5.5, -60.0, 0.5),
                Some(&llama_nbt),
            )
            .unwrap();
        server.chats();
        server.run(
            "item replace entity @e[type=minecraft:llama,limit=1] horse.8 with minecraft:stick 2",
        );
        assert_eq!(
            server.only_key(),
            "commands.item.entity.replace.success.single.known_item"
        );
        server.run(
            "item replace entity @e[type=minecraft:llama,limit=1] horse.9 with minecraft:stick",
        );
        assert_eq!(server.only_key(), "commands.item.target.no_such_slot");
        let Species::Llama(data) = &mob_of(&server, llama).species else {
            panic!("a llama");
        };
        assert_eq!(
            data.horse.inventory.get(8).stack(),
            Some(&stack("minecraft:stick", 2))
        );
    }
}
