//! `/item replace|fill|override|modify` (level 2; vanilla `ItemCommands`).
//!
//! A target is a block position (`block`) or any number of entities (`entity`), followed by
//! a slot source: a range name of vanilla's global `SlotRanges` table (`container.N`,
//! `hotbar.N`, `inventory.N`, `enderchest.N`, `horse.N`, `armor.*`, `weapon.mainhand`,
//! `player.cursor`, `player.crafting.N`, ...). `replace`, `fill` and `override` take items
//! from `with <item> [count]` or `from <block|entity> <source> <sourceSlots> [modifier]`;
//! `modify` applies a `modifier` to every non-empty slot.
//!
//! An entity resolves its slot ids through its inventory, equipment and (for the horse
//! family) mount inventory; a block through its container block entity.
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
use plank_game::entity::EntityKind;
use plank_game::entity::mob::Mob;
use plank_game::entity::mob::inventory::HORSE_SLOTS;
use plank_game::entity::mob::kinds::abstract_horse::{with_horse, with_horse_mut};
use plank_game::inventory::player::{CONTAINER_SIZE, inventory_index};
use plank_game::loot::eval;
use plank_game::loot::table::{self, Function};
use plank_game::menu::{Menu, PlayerMenus, Storage};
use plank_game::world::BlockWorld;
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

/// The stack of slot `id` of a mob: equipment, then the horse family's mount inventory.
fn mob_stack(mob: &mut Mob, id: i32) -> Option<ItemStack> {
    if let Some(slot) = equipment_slot(id) {
        return Some(mob.mob.equipment.get(slot).clone());
    }
    let index = usize::try_from(id.checked_sub(500)?).ok()?;
    if index >= HORSE_SLOTS {
        return None;
    }
    with_horse(mob, |horse| slot_value(horse.inventory.get(index))).flatten()
}

/// Sets slot `id` of a mob; whether it took the stack.
fn set_mob_stack(mob: &mut Mob, id: i32, stack: ItemStack) -> bool {
    if let Some(slot) = equipment_slot(id) {
        mob.mob.equipment.set(slot, stack);
        return true;
    }
    let Some(index) = id
        .checked_sub(500)
        .and_then(|index| usize::try_from(index).ok())
        .filter(|index| *index < HORSE_SLOTS)
    else {
        return false;
    };
    with_horse_mut(mob, |horse| {
        if horse.inventory.get(index).is_locked() {
            return false;
        }
        horse.inventory.set(index, ItemSlot::from_stack(stack));
        true
    })
    .unwrap_or(false)
}

/// Runs `f` over a container block entity's storage at `pos` and commits the changes;
/// `None` when the block has no container block entity.
fn with_block_storage<R>(
    state: &mut ServerState,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn Storage) -> R,
) -> Option<R> {
    let mut world = state.level_blocks();
    block_entity::ensure(&mut world, pos)?;
    let result = {
        let store = &mut world.context().block_entities;
        let live = store.get_mut(pos)?;
        let mut storage = live.storage()?;
        f(&mut storage)
    };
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
            // The entity lives in its own level; read its inventory there.
            let Some(found) = state.in_level(level, false, |state| {
                let Some(entity) = state.block_changes.context.entities.get_mut(entity) else {
                    return Vec::new();
                };
                let EntityKind::Mob(mob) = &mut entity.kind else {
                    return Vec::new();
                };
                ids.iter()
                    .filter_map(|id| Some((*id, mob_stack(mob, *id)?)))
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
            let Some(player) = state.players.get_mut(&connection) else {
                return Ok(0);
            };
            let mut count = 0;
            let mut crafting = false;
            for (id, stack) in writes {
                if (500..504).contains(id) {
                    crafting = true;
                }
                if set_player_stack(player, *id, stack.clone()) {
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
                crate::game::chat::broadcast_advancement(&mut state.players, message);
            }
            Ok(count)
        }
        Target::Entity(entity, level) => {
            // The entity lives in its own level; write its inventory there.
            let Some(count) = state.in_level(level, false, |state| {
                let Some(entity) = state.block_changes.context.entities.get_mut(entity) else {
                    return 0;
                };
                let EntityKind::Mob(mob) = &mut entity.kind else {
                    return 0;
                };
                writes
                    .iter()
                    .filter(|(id, stack)| set_mob_stack(mob, *id, stack.clone()))
                    .count()
            }) else {
                return Ok(0);
            };
            Ok(count)
        }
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
fn not_a_container(pos: BlockPos, source: bool) -> CommandSyntaxError {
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

/// `commands.item.target.failed` (with the known item when there is one).
fn target_failed(known: Option<&ItemStack>) -> CommandSyntaxError {
    match known {
        Some(stack) => command_error_key_with(
            "commands.item.target.failed.known_item",
            vec![TranslationArg::Component(display_name(stack))],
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
        tracker.track(named.name.clone(), changed);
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
}
