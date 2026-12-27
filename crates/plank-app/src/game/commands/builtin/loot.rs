//! `/loot give|insert|spawn|replace <target> <source...>` (level 2; vanilla `LootCommand`).
//!
//! The targets give to players' inventories, insert into a container block, spawn item
//! entities in the world, or replace a run of slots of a block container or of entities
//! (through the same slot code as `/item`). The sources roll a loot table by id or inline
//! (`fish`, with the fishing tool), the block's own table (`mine`, with the tool), or the
//! target entity's table (`kill`); every context parameter is the one the official source
//! builds for that source (origin, tool, this entity, the block state and block entity, the
//! attacking and last-damage players and the magic damage source for a kill). The command
//! source's entity is `this` of a `fish`, `loot` or `mine` roll.
//!
//! The feedback counts tracked drops (one per successful placement, empty replacements
//! included) and is not broadcast to operators; the result is that count.
//!
//! In 26.4 a table argument that reads a parameter its source does not offer fails the
//! parse (`argument.resource.validation_failed`).
//!
//! Differences from vanilla: a loot table id Plank does not load is an unknown element. A
//! `replace block` run past the container's end fails after the slots before it, as
//! vanilla's out-of-range `setItem` does (`command.failed`; without the Java exception text
//! in its hover).

use plank_brigadier::arguments::integer_min;
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::enchant::condition::{EntityFacts, player_type};
use plank_game::enchant::location::facts_from_world;
use plank_game::entity::static_entity::StaticKind;
use plank_game::entity::{EntityKind, EntityRef};
use plank_game::loot::entity::{default_table_id, roll_table};
use plank_game::loot::eval::EntityRoll;
use plank_game::loot::table::LootTable;
use plank_game::menu::Storage;
use plank_game::world::BlockWorld;
use plank_game::world::events::WorldEvent;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemSlot, ItemStack};
use plank_types::text::{TextComponent, TranslationArg};
use plank_types::{BlockPos, Vec3};

use super::admin_common::players;
use super::give::{CommandInventory as _, command_inventory};
use super::item::{
    Access, Target, broadcast_player_changes, not_a_container, resolve_targets, set_target_slot,
    with_block_storage,
};
use super::setblock::loaded_block_pos;
use crate::game::ServerState;
use crate::game::commands::arguments::{
    BlockPosArgument, Coordinates, EntityArgument, EntitySelector, ItemArgument, ItemInput,
    LootTableArgument, LootTableValue, SlotArgument, Vec3Argument, display_name,
};
use crate::game::commands::level_change::with_level;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// Which target a source feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    ReplaceEntity,
    ReplaceBlock,
    Insert,
    Give,
    Spawn,
}

/// Where a roll comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Fish,
    Loot,
    Kill,
    Mine,
}

/// The tool of a `fish` or `mine` source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    /// No tool argument: the empty stack.
    None,
    /// The `tool` item argument, one stack.
    Item,
    /// The source entity's main hand.
    Mainhand,
    /// The source entity's off hand.
    Offhand,
}

/// One source branch of the tree.
#[derive(Debug, Clone, Copy)]
struct SourceSpec {
    kind: SourceKind,
    tool: ToolKind,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("loot")
        .requires(Requirement::Level(LEVEL))
        .then(replace_tree(registry))
        .then(literal("insert").then(add_sources(
            argument("targetPos", BlockPosArgument),
            registry,
            Tail::Insert,
        )))
        .then(literal("give").then(add_sources(
            argument("players", EntityArgument::players()),
            registry,
            Tail::Give,
        )))
        .then(literal("spawn").then(add_sources(
            argument("targetPos", Vec3Argument::vec3()),
            registry,
            Tail::Spawn,
        )));
    registry.register(node);
}

const fn spec(kind: SourceKind) -> SourceSpec {
    SourceSpec {
        kind,
        tool: ToolKind::None,
    }
}

fn replace_tree(registry: &mut CommandRegistry) -> Builder {
    literal("replace")
        .then(
            literal("entity").then(
                argument("entities", EntityArgument::entities())
                    .then(slot_tail(registry, Tail::ReplaceEntity)),
            ),
        )
        .then(literal("block").then(
            argument("targetPos", BlockPosArgument).then(slot_tail(registry, Tail::ReplaceBlock)),
        ))
}

fn slot_tail(registry: &mut CommandRegistry, tail: Tail) -> Builder {
    let slot = argument("slot", SlotArgument);
    let slot = slot.then(add_sources(
        argument("count", integer_min(0)),
        registry,
        tail,
    ));
    add_sources(slot, registry, tail)
}

/// Adds the four source branches (`fish`, `loot`, `kill`, `mine`) under `parent`.
fn add_sources(parent: Builder, registry: &mut CommandRegistry, tail: Tail) -> Builder {
    let fish = literal("fish").then(
        argument("loot_table", LootTableArgument::fishing()).then(
            argument("pos", BlockPosArgument)
                .runs(registry, move |context, exec| {
                    execute(context, exec, tail, spec(SourceKind::Fish))
                })
                .then(
                    argument("tool", ItemArgument).runs(registry, move |context, exec| {
                        execute(
                            context,
                            exec,
                            tail,
                            SourceSpec {
                                kind: SourceKind::Fish,
                                tool: ToolKind::Item,
                            },
                        )
                    }),
                )
                .then(literal("mainhand").runs(registry, move |context, exec| {
                    execute(
                        context,
                        exec,
                        tail,
                        SourceSpec {
                            kind: SourceKind::Fish,
                            tool: ToolKind::Mainhand,
                        },
                    )
                }))
                .then(literal("offhand").runs(registry, move |context, exec| {
                    execute(
                        context,
                        exec,
                        tail,
                        SourceSpec {
                            kind: SourceKind::Fish,
                            tool: ToolKind::Offhand,
                        },
                    )
                })),
        ),
    );
    let loot = literal("loot").then(
        argument("loot_table", LootTableArgument::chest()).runs(registry, move |context, exec| {
            execute(context, exec, tail, spec(SourceKind::Loot))
        }),
    );
    let kill = literal("kill").then(
        argument("target", EntityArgument::entity()).runs(registry, move |context, exec| {
            execute(context, exec, tail, spec(SourceKind::Kill))
        }),
    );
    let mine = literal("mine").then(
        argument("pos", BlockPosArgument)
            .runs(registry, move |context, exec| {
                execute(context, exec, tail, spec(SourceKind::Mine))
            })
            .then(
                argument("tool", ItemArgument).runs(registry, move |context, exec| {
                    execute(
                        context,
                        exec,
                        tail,
                        SourceSpec {
                            kind: SourceKind::Mine,
                            tool: ToolKind::Item,
                        },
                    )
                }),
            )
            .then(literal("mainhand").runs(registry, move |context, exec| {
                execute(
                    context,
                    exec,
                    tail,
                    SourceSpec {
                        kind: SourceKind::Mine,
                        tool: ToolKind::Mainhand,
                    },
                )
            }))
            .then(literal("offhand").runs(registry, move |context, exec| {
                execute(
                    context,
                    exec,
                    tail,
                    SourceSpec {
                        kind: SourceKind::Mine,
                        tool: ToolKind::Offhand,
                    },
                )
            })),
    );
    parent.then(fish).then(loot).then(kill).then(mine)
}

/// The tracked drops of one roll (`CommandResponseTracker` with the value 1 per track).
#[derive(Debug, Default)]
struct Tracker {
    total: i32,
    count: i32,
    only: Option<ItemStack>,
}

impl Tracker {
    fn track(&mut self, item: &ItemStack) {
        self.total += 1;
        self.count += 1;
        if self.count == 1 {
            self.only = Some(item.clone());
        } else {
            self.only = None;
        }
    }
}

/// A finished roll: its drops and, for `mine` and `kill`, its table's id.
struct Roll {
    drops: Vec<ItemStack>,
    table_id: Option<String>,
}

fn execute(
    context: &Context,
    exec: &mut Exec<'_>,
    tail: Tail,
    source: SourceSpec,
) -> CommandOutcome {
    let roll = roll_source(context, exec, source)?;
    let tracker = apply_tail(context, exec, tail, &roll.drops)?;
    Ok(finish(exec, &tracker, roll.table_id.as_deref()))
}

/// Sends the feedback and returns the tracked count as the result.
fn finish(
    exec: &mut Exec<'_>,
    tracker: &Tracker,
    table_id: Option<&str>,
) -> crate::game::commands::CommandResult {
    let message = match (tracker.count, table_id, tracker.only.as_ref()) {
        (1, None, Some(drop)) => TextComponent::translatable_with(
            "commands.drop.success.single",
            vec![
                TranslationArg::Int(drop.count()),
                TranslationArg::Component(display_name(drop)),
            ],
        ),
        (1, Some(id), Some(drop)) => TextComponent::translatable_with(
            "commands.drop.success.single_with_table",
            vec![
                TranslationArg::Int(drop.count()),
                TranslationArg::Component(display_name(drop)),
                TranslationArg::Component(TextComponent::text(id.to_owned())),
            ],
        ),
        (_, Some(id), _) => TextComponent::translatable_with(
            "commands.drop.success.multiple_with_table",
            vec![
                TranslationArg::Int(tracker.count),
                TranslationArg::Component(TextComponent::text(id.to_owned())),
            ],
        ),
        _ => TextComponent::translatable_with(
            "commands.drop.success.multiple",
            vec![TranslationArg::Int(tracker.count)],
        ),
    };
    exec.success(message, false);
    tracker.total.into()
}

/// The block position of `pos` (`BlockPos.containing`), a roll's origin.
fn containing(pos: Vec3) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla floors to an int too"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The facts of the command source's entity (`THIS_ENTITY`), with whether it is a
/// player, as its own level knows it.
fn source_entity(exec: &mut Exec<'_>) -> Option<(EntityFacts, bool)> {
    let source = exec.source().clone();
    if let Some(connection) = source.entity {
        let state = exec.state();
        let player = state.players.get(&connection)?;
        let (id, level) = (player.entity_id(), player.level());
        let found = state.in_level(level, false, |state| {
            facts_from_world(&state.level_blocks(), EntityRef::Player(id))
        });
        let facts = found.flatten().unwrap_or_else(|| {
            let mut facts = EntityFacts::at(EntityRef::Player(id), source.pos);
            facts.type_id = player_type();
            facts
        });
        return Some((facts, true));
    }
    let id = source.store_entity?;
    let level = exec
        .state()
        .command_entities()
        .iter()
        .find(|view| view.id == id)
        .map_or(source.level, |view| view.level);
    let found = exec.state().in_level(level, false, |state| {
        facts_from_world(&state.level_blocks(), EntityRef::Stored(id))
    });
    Some((found.flatten()?, false))
}

/// The entity parameters of a `fish`, `loot` or `mine` roll: the source entity as `this`.
fn source_roll(this: &EntityFacts) -> EntityRoll<'_> {
    EntityRoll {
        this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    }
}

/// The tool stack of a `fish` or `mine` branch.
fn resolve_tool(
    context: &Context,
    exec: &mut Exec<'_>,
    kind: ToolKind,
) -> Result<ItemStack, CommandSyntaxError> {
    match kind {
        ToolKind::None => Ok(ItemStack::EMPTY),
        ToolKind::Item => {
            let input = context.argument::<ItemInput>("tool")?;
            input.create_stack(1)
        }
        ToolKind::Mainhand => source_hand_item(exec, true),
        ToolKind::Offhand => source_hand_item(exec, false),
    }
}

/// `getSourceHandItem`: the source entity's hand item, or its errors.
fn source_hand_item(exec: &mut Exec<'_>, mainhand: bool) -> Result<ItemStack, CommandSyntaxError> {
    let source = exec.source().clone();
    let slot = if mainhand {
        EquipmentSlot::Mainhand
    } else {
        EquipmentSlot::Offhand
    };
    if let Some(connection) = source.entity {
        let state = exec.state();
        let Some(player) = state.players.get(&connection) else {
            return Err(command_error_key("permissions.requires.entity", vec![]));
        };
        return Ok(player
            .inventory()
            .items
            .equipment_slot(slot)
            .stack()
            .cloned()
            .unwrap_or(ItemStack::EMPTY));
    }
    let Some(id) = source.store_entity else {
        return Err(command_error_key("permissions.requires.entity", vec![]));
    };
    let state = exec.state();
    let found = state.in_level(source.level, false, |state| {
        let entity = state.block_changes.context.entities.get(id)?;
        match &entity.kind {
            EntityKind::Mob(mob) => Some(mob.mob.equipment.get(slot).clone()),
            EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand) => Some(
                plank_game::entity::static_entity::armor_stand::item_in(stored, slot),
            ),
            _ => None,
        }
    });
    if let Some(Some(stack)) = found {
        return Ok(stack);
    }
    let name = exec
        .state()
        .command_entities()
        .iter()
        .find(|view| view.id == id)
        .map_or_else(
            || TextComponent::text(source.text_name.clone()),
            |view| view.display_name.clone(),
        );
    Err(command_error_key_with(
        "commands.drop.no_held_items",
        vec![TranslationArg::Component(name)],
    ))
}

/// Rolls the source's drops.
fn roll_source(
    context: &Context,
    exec: &mut Exec<'_>,
    source: SourceSpec,
) -> Result<Roll, CommandSyntaxError> {
    match source.kind {
        SourceKind::Fish => {
            let value = context.argument::<LootTableValue>("loot_table")?.clone();
            let pos = loaded_block_pos(context, exec, "pos")?;
            let tool = resolve_tool(context, exec, source.tool)?;
            let this = source_entity(exec);
            let params = this.as_ref().map(|(facts, _)| source_roll(facts));
            let drops = {
                let mut world = exec.state().level_blocks();
                roll_table(
                    &mut world,
                    &value.table,
                    pos,
                    0,
                    None,
                    Some(&tool),
                    params.is_some(),
                    params.as_ref(),
                )
            };
            Ok(Roll {
                drops,
                table_id: None,
            })
        }
        SourceKind::Loot => {
            let value = context.argument::<LootTableValue>("loot_table")?.clone();
            let origin = containing(exec.source().pos);
            let this = source_entity(exec);
            let params = this.as_ref().map(|(facts, _)| source_roll(facts));
            let drops = {
                let mut world = exec.state().level_blocks();
                roll_table(
                    &mut world,
                    &value.table,
                    origin,
                    0,
                    None,
                    None,
                    params.is_some(),
                    params.as_ref(),
                )
            };
            Ok(Roll {
                drops,
                table_id: None,
            })
        }
        SourceKind::Mine => {
            let pos = loaded_block_pos(context, exec, "pos")?;
            let tool = resolve_tool(context, exec, source.tool)?;
            let this = source_entity(exec);
            let params = this.as_ref().map(|(facts, _)| source_roll(facts));
            let (state_id, table, table_id) = {
                let world = exec.state().level_blocks();
                let state_id = world.state(pos);
                let Some(table) = plank_game::loot::block_table(state_id) else {
                    return Err(command_error_key_with(
                        "commands.drop.no_loot_table.block",
                        vec![TranslationArg::Component(block_name_component(state_id))],
                    ));
                };
                (state_id, table, block_table_id(state_id))
            };
            let drops = {
                let mut world = exec.state().level_blocks();
                roll_table(
                    &mut world,
                    table,
                    pos,
                    state_id,
                    Some(pos),
                    Some(&tool),
                    params.is_some(),
                    params.as_ref(),
                )
            };
            Ok(Roll {
                drops,
                table_id: Some(table_id),
            })
        }
        SourceKind::Kill => roll_kill(context, exec),
    }
}

/// The loot table id of a block state (`minecraft:blocks/<name>`, a wall block's with the name
/// of its standing block).
fn block_table_id(state: u16) -> String {
    let name = plank_game::loot::block_table_source(state)
        .and_then(|id| {
            plank_data::registry::static_registry("minecraft:block")
                .and_then(|registry| registry.entry(id))
        })
        .unwrap_or("minecraft:air");
    format!(
        "minecraft:blocks/{}",
        name.strip_prefix("minecraft:").unwrap_or(name)
    )
}

/// The block's name component (`Block.getName`).
fn block_name_component(state: u16) -> TextComponent {
    let name = plank_data::blocks::block_index(state)
        .and_then(|index| u32::try_from(index).ok())
        .and_then(|id| {
            plank_data::registry::static_registry("minecraft:block")
                .and_then(|registry| registry.entry(id))
        })
        .unwrap_or("minecraft:air");
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    TextComponent::translatable(format!("block.{namespace}.{path}"), vec![])
}

/// The facts of a stored entity in the level being worked on, with its death loot table
/// override and type name.
fn stored_facts(
    state: &mut ServerState,
    id: i32,
) -> Option<(EntityFacts, Option<String>, Option<&'static str>)> {
    let entity = state.block_changes.context.entities.get(id)?;
    let type_name = plank_game::entity::types::type_name(entity.base.type_id);
    let death_table = match &entity.kind {
        EntityKind::Mob(mob) => mob
            .mob
            .death_loot_table
            .as_ref()
            .map(|(table, _seed)| table.clone()),
        _ => None,
    };
    let facts = facts_from_world(&state.level_blocks(), EntityRef::Stored(id))?;
    Some((facts, death_table, type_name))
}

/// `dropKillLoot`: the target's table with the entity param set.
fn roll_kill(context: &Context, exec: &mut Exec<'_>) -> Result<Roll, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("target")?.clone();
    let source = exec.source().clone();
    let target = {
        let state = exec.state();
        let entities = state.command_entities();
        selector.target(&source, &StateWorld::new(state), &entities)?
    };
    let (facts, table_id, has_override) = match &target {
        SelectorTarget::Player(view) => {
            let state = exec.state();
            let Some(player) = state.players.get(&view.connection) else {
                return Err(command_error_key("commands.data.entity.invalid", vec![]));
            };
            let mut facts = EntityFacts::at(EntityRef::Player(player.entity_id()), view.pos);
            facts.type_id = player_type();
            (facts, "minecraft:entities/player".to_owned(), false)
        }
        SelectorTarget::Entity(view) => {
            let found = exec
                .state()
                .in_level(view.level, false, |state| stored_facts(state, view.id));
            let Some((facts, death_table, type_name)) = found.flatten() else {
                return Err(command_error_key("commands.data.entity.invalid", vec![]));
            };
            let has_override = death_table.is_some();
            let table_id =
                death_table.unwrap_or_else(|| type_name.map_or_default(default_table_id));
            (facts, table_id, has_override)
        }
    };
    let table: &LootTable = match plank_game::loot::table_by_id(&table_id) {
        Some(table) => table,
        None if has_override => {
            return Ok(Roll {
                drops: Vec::new(),
                table_id: Some(table_id),
            });
        }
        None => {
            return Err(command_error_key_with(
                "commands.drop.no_loot_table.entity",
                vec![TranslationArg::Component(target.display_name().clone())],
            ));
        }
    };
    let killer = source_entity(exec);
    let killed_by_player = killer.as_ref().is_some_and(|(_, player)| *player);
    let killer = killer.map(|(facts, _)| facts);
    let magic = plank_game::living::damage::DamageSource::of("minecraft:magic");
    let entity_roll = EntityRoll {
        this: &facts,
        attacker: killer.as_ref(),
        direct_attacker: killer.as_ref(),
        source: Some(&magic),
        killed_by_player,
        attacking_player: killer.as_ref().filter(|_| killed_by_player),
    };
    let origin = containing(exec.source().pos);
    let drops = {
        let mut world = exec.state().level_blocks();
        roll_table(
            &mut world,
            table,
            origin,
            0,
            None,
            None,
            true,
            Some(&entity_roll),
        )
    };
    Ok(Roll {
        drops,
        table_id: Some(table_id),
    })
}

/// Feeds the roll's drops to the target, tracking what took.
fn apply_tail(
    context: &Context,
    exec: &mut Exec<'_>,
    tail: Tail,
    drops: &[ItemStack],
) -> Result<Tracker, CommandSyntaxError> {
    match tail {
        Tail::Give => {
            let targets = players(context, exec, "players")?;
            let mut tracker = Tracker::default();
            for target in &targets {
                with_level(exec, target.level, |exec| {
                    if let Some(inventory) = command_inventory(exec.state(), target.connection) {
                        for drop in drops {
                            let mut copy = drop.clone();
                            if inventory.add_item(&mut copy) && copy.is_empty() {
                                tracker.track(drop);
                            }
                        }
                    }
                });
            }
            Ok(tracker)
        }
        Tail::Spawn => {
            let coordinates = *context.argument::<Coordinates>("targetPos")?;
            let source = exec.source().clone();
            let pos = coordinates.position(&source, &StateWorld::new(exec.state()));
            let mut tracker = Tracker::default();
            for drop in drops {
                exec.state()
                    .block_changes
                    .context
                    .events
                    .push(WorldEvent::SpawnItem {
                        pos: [pos.x, pos.y, pos.z],
                        stack: drop.clone(),
                        motion: None,
                        pickup_delay: plank_game::entity::item::DEFAULT_PICKUP_DELAY,
                        thrower: None,
                        owner: None,
                        motion_drawn: false,
                    });
                tracker.track(drop);
            }
            Ok(tracker)
        }
        Tail::Insert => {
            let pos = loaded_block_pos(context, exec, "targetPos")?;
            let found = with_block_storage(exec.state(), pos, |storage| {
                let mut tracker = Tracker::default();
                for drop in drops {
                    if distribute_to_container(storage, drop.clone()) {
                        tracker.track(drop);
                    }
                }
                tracker
            });
            found.ok_or_else(|| not_a_container(pos, false))
        }
        Tail::ReplaceBlock => {
            let pos = loaded_block_pos(context, exec, "targetPos")?;
            let start = *context.argument::<i32>("slot")?;
            let count = slot_count(context, drops);
            let found = with_block_storage(exec.state(), pos, |storage| {
                replace_block_in(storage, start, count, drops)
            });
            match found {
                Some(result) => result,
                None => Err(not_a_container(pos, false)),
            }
        }
        Tail::ReplaceEntity => {
            let start = *context.argument::<i32>("slot")?;
            let count = slot_count(context, drops);
            let targets = resolve_targets(context, exec, Access::Entity, "entities")?;
            let mut tracker = Tracker::default();
            for named in targets {
                let mut crafting = false;
                let mut any = false;
                for index in 0..count.max(0) {
                    let id = start + index;
                    let item = drops
                        .get(usize::try_from(index).unwrap_or(usize::MAX))
                        .cloned();
                    let item = item.unwrap_or(ItemStack::EMPTY);
                    if set_target_slot(exec.state(), named.target, id, item.clone()) {
                        tracker.track(&item);
                        any = true;
                        if (500..504).contains(&id) {
                            crafting = true;
                        }
                    }
                }
                if let Target::Player(connection) = named.target
                    && any
                {
                    broadcast_player_changes(exec.state(), connection, crafting);
                }
            }
            Ok(tracker)
        }
    }
}

/// The `count` argument, or the number of drops when the branch has none.
fn slot_count(context: &Context, drops: &[ItemStack]) -> i32 {
    context
        .argument::<i32>("count")
        .ok()
        .copied()
        .unwrap_or_else(|| i32::try_from(drops.len()).unwrap_or(i32::MAX))
}

/// `distributeToContainer`: as much of `stack` as fits, slots in order; whether anything
/// was placed or merged.
fn distribute_to_container(storage: &mut dyn Storage, mut stack: ItemStack) -> bool {
    let mut changed = false;
    for slot in 0..storage.size() {
        if stack.is_empty() {
            break;
        }
        if storage.get(slot).is_locked() {
            continue;
        }
        let current = storage
            .get(slot)
            .stack()
            .cloned()
            .unwrap_or(ItemStack::EMPTY);
        if current.is_empty() {
            storage.set(slot, ItemSlot::from_stack(stack));
            changed = true;
            break;
        }
        if can_merge(&current, &stack) {
            let space = stack.max_stack_size() - current.count();
            let moved = stack.count().min(space.max(0));
            if moved > 0 {
                storage.set(
                    slot,
                    ItemSlot::from_stack(current.copy_with_count(current.count() + moved)),
                );
                stack = stack.copy_with_count(stack.count() - moved);
                changed = true;
            }
        }
    }
    changed
}

/// `canMergeItems`: the same item and components, and room below the max size.
fn can_merge(a: &ItemStack, b: &ItemStack) -> bool {
    a.count() <= a.max_stack_size() && a.is_same_item_same_components(b)
}

/// `blockReplace` over a block container: the run of `count` slots from `start`, empty
/// stacks past the roll's end; an out-of-range start is the inapplicable-slot error. A run
/// that reaches past the container's last slot fails like vanilla's `setItem` there (an
/// unchecked exception, reported as `command.failed`) after the slots before it were set.
fn replace_block_in(
    storage: &mut dyn Storage,
    start: i32,
    count: i32,
    drops: &[ItemStack],
) -> Result<Tracker, CommandSyntaxError> {
    let size = i32::try_from(storage.size()).unwrap_or(i32::MAX);
    if start < 0 || start >= size {
        return Err(command_error_key_with(
            "commands.item.target.no_such_slot",
            vec![TranslationArg::Int(start)],
        ));
    }
    let mut tracker = Tracker::default();
    for index in 0..count.max(0) {
        let slot = start + index;
        let Ok(slot_index) = usize::try_from(slot) else {
            continue;
        };
        if slot_index >= storage.size() {
            return Err(command_error_key("command.failed", vec![]));
        }
        if storage.get(slot_index).is_locked() {
            continue;
        }
        let item = drops
            .get(usize::try_from(index).unwrap_or(usize::MAX))
            .cloned()
            .unwrap_or(ItemStack::EMPTY);
        storage.set(slot_index, ItemSlot::from_stack(item.clone()));
        tracker.track(&item);
    }
    Ok(tracker)
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_types::Vec3;

    use super::super::setblock::test_support::{args, key, server};
    use super::*;

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    /// An inline table with one stone stack of three.
    const STONE3: &str = "{pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:stone\",modifier:[{type:\"minecraft:set_count\",count:3}]}]}]}";

    fn held(server: &super::super::setblock::test_support::Server, name: &str, count: i32) -> bool {
        let items = &server.state.players[&1].inventory().items;
        (0..36).any(|slot| items.stack(slot) == Some(stack(name, count)))
    }

    fn chest_slots(
        server: &mut super::super::setblock::test_support::Server,
        pos: BlockPos,
        size: usize,
    ) -> Vec<ItemSlot> {
        let nbt = server
            .state
            .level_blocks()
            .block_entity(pos)
            .unwrap()
            .nbt
            .clone();
        let (contents, _) =
            plank_game::container::block_entity::ContainerContents::decode(&nbt, size);
        contents.slots().to_vec()
    }

    #[test]
    fn a_wall_block_reports_the_table_of_its_standing_block() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for (block, table) in [
            ("minecraft:wall_torch", "minecraft:blocks/torch"),
            ("minecraft:oak_wall_sign", "minecraft:blocks/oak_sign"),
            ("minecraft:stone", "minecraft:blocks/stone"),
        ] {
            let state = plank_data::blocks::default_state(block).unwrap();
            assert_eq!(super::block_table_id(state), table);
        }
    }

    #[test]
    fn gives_a_chest_table_and_an_inline_one() {
        let mut server = server();
        server.run("loot give @s loot minecraft:chests/simple_dungeon");
        let chats = server.chats();
        assert!(!chats.is_empty(), "feedback sent");
        assert!(
            (0..36).any(|slot| server.state.players[&1]
                .inventory()
                .items
                .stack(slot)
                .is_some()),
            "something was given"
        );
        server.run(&format!("loot give @s loot {STONE3}"));
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.drop.success.single");
        assert_eq!(args(&chats[0])[0], "3");
        assert!(held(&server, "minecraft:stone", 3));
    }

    #[test]
    fn table_errors_follow_vanilla() {
        let mut server = server();
        server.run("loot give @s loot minecraft:nope");
        assert_eq!(server.only_key(), "argument.resource_or_id.no_such_element");
        server.run("loot give @s loot {pools:\"x\"}");
        assert_eq!(server.only_key(), "argument.resource_or_id.failed_to_parse");
        server.run("loot replace entity @s weapon.* loot minecraft:chests/simple_dungeon");
        assert_eq!(server.only_key(), "slot.only_single_allowed");
        server.run("loot replace entity @s nope.slot loot minecraft:chests/simple_dungeon");
        assert_eq!(server.only_key(), "slot.unknown");
    }

    #[test]
    fn spawns_items_in_the_world() {
        let mut server = server();
        server.run(&format!("loot spawn 0.5 -60 0.5 loot {STONE3}"));
        assert_eq!(server.only_key(), "commands.drop.success.single");
        server.state.tick(std::time::Instant::now());
        let items: Vec<ItemStack> = server
            .state
            .block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(item) => Some(item.stack().clone()),
                _ => None,
            })
            .collect();
        assert_eq!(items, vec![stack("minecraft:stone", 3)]);
    }

    #[test]
    fn inserts_and_replaces_in_a_block_container() {
        let mut server = server();
        let pos = BlockPos::new(0, -60, 0);
        server.run("setblock 0 -60 0 chest");
        server.chats();
        server.run(&format!("loot insert 0 -60 0 loot {STONE3}"));
        assert_eq!(server.only_key(), "commands.drop.success.single");
        assert_eq!(
            chest_slots(&mut server, pos, 27)[0].stack(),
            Some(&stack("minecraft:stone", 3))
        );
        // An explicit count replaces the run, empty stacks past the roll's end included.
        server.run(&format!(
            "loot replace block 0 -60 0 container.0 3 loot {STONE3}"
        ));
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.drop.success.multiple");
        assert_eq!(args(&chats[0]), ["3"]);
        let slots = chest_slots(&mut server, pos, 27);
        assert_eq!(slots[0].stack(), Some(&stack("minecraft:stone", 3)));
        assert!(slots[1].is_empty() && slots[2].is_empty());
        // A start past a barrel's end is the inapplicable-slot error.
        server.run("setblock 3 -60 0 barrel");
        server.chats();
        server.run("loot replace block 3 -60 0 container.27 loot minecraft:chests/simple_dungeon");
        assert_eq!(server.only_key(), "commands.item.target.no_such_slot");
    }

    #[test]
    fn a_replace_run_past_the_container_fails_after_the_slots_before_it() {
        let mut server = server();
        let pos = BlockPos::new(0, -60, 0);
        server.run("setblock 0 -60 0 chest");
        server.chats();
        // A chest has 27 slots: from 26, the run reaches slot 27. Vanilla's `blockReplace`
        // sets slot 26, then `setItem(27, ...)` throws (the command fails); Plank used to
        // skip the past-the-end slots and report success.
        server.run(&format!(
            "loot replace block 0 -60 0 container.26 5 loot {STONE3}"
        ));
        assert_eq!(server.only_key(), "command.failed");
        let slots = chest_slots(&mut server, pos, 27);
        assert_eq!(slots[26].stack(), Some(&stack("minecraft:stone", 3)));
    }

    #[test]
    fn replaces_entity_slots_through_the_item_code() {
        let mut server = server();
        let pig = server
            .state
            .summon_entity("minecraft:pig", Vec3::new(0.5, -60.0, 0.5), None)
            .unwrap();
        let cart = server
            .state
            .summon_entity("minecraft:chest_minecart", Vec3::new(3.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run(&format!(
            "loot replace entity @e[type=minecraft:pig,limit=1] weapon.mainhand loot {STONE3}"
        ));
        assert_eq!(server.only_key(), "commands.drop.success.single");
        let entity = &server
            .state
            .block_changes
            .context
            .entities
            .get(pig)
            .unwrap()
            .kind;
        let EntityKind::Mob(mob) = entity else {
            panic!("a pig");
        };
        assert_eq!(
            mob.mob.equipment.get(EquipmentSlot::Mainhand),
            &stack("minecraft:stone", 3)
        );
        server.run(&format!(
            "loot replace entity @e[type=minecraft:chest_minecart,limit=1] container.0 loot {STONE3}"
        ));
        assert_eq!(server.only_key(), "commands.drop.success.single");
        let entity = &server
            .state
            .block_changes
            .context
            .entities
            .get(cart)
            .unwrap()
            .kind;
        let EntityKind::Vehicle(vehicle) = entity else {
            panic!("a minecart");
        };
        let plank_game::entity::vehicle::VehicleData::Minecart(data) = &vehicle.data else {
            panic!("a minecart data");
        };
        assert_eq!(
            data.container.as_ref().unwrap().slots(27)[0].stack(),
            Some(&stack("minecraft:stone", 3))
        );
    }

    #[test]
    fn kill_rolls_the_entity_table() {
        let mut server = server();
        server
            .state
            .summon_entity("minecraft:pig", Vec3::new(0.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run("loot give @s kill @e[type=minecraft:pig,limit=1]");
        let chats = server.chats();
        let k = key(&chats[0]);
        assert!(
            k == "commands.drop.success.single_with_table"
                || k == "commands.drop.success.multiple_with_table",
            "{k}"
        );
        assert_eq!(args(&chats[0]).last().unwrap(), "minecraft:entities/pig");
        // A frame has no loot table.
        server
            .state
            .summon_entity("minecraft:item_frame", Vec3::new(3.5, -60.0, 0.5), None)
            .unwrap();
        server.chats();
        server.run("loot give @s kill @e[type=minecraft:item_frame,limit=1]");
        assert_eq!(server.only_key(), "commands.drop.no_loot_table.entity");
        // An explicit empty death table rolls nothing and counts nothing.
        let mut nbt = plank_nbt::Compound::new();
        nbt.insert(
            "DeathLootTable",
            plank_nbt::Tag::String("minecraft:empty".to_owned()),
        );
        nbt.insert(
            "Tags",
            plank_nbt::Tag::List(vec![plank_nbt::Tag::String("emptypig".to_owned())]),
        );
        server
            .state
            .summon_entity("minecraft:pig", Vec3::new(5.5, -60.0, 0.5), Some(&nbt))
            .unwrap();
        server.chats();
        server.run("loot give @s kill @e[tag=emptypig,limit=1]");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.drop.success.multiple_with_table");
        assert_eq!(args(&chats[0]), ["0", "minecraft:empty"]);
    }

    #[test]
    fn mines_a_block_and_names_its_table() {
        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.chats();
        server.run("loot give @s mine 0 -60 0");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.drop.success.single_with_table");
        assert_eq!(args(&chats[0])[2], "minecraft:blocks/stone");
        assert!(held(&server, "minecraft:cobblestone", 1));
        server.run("setblock 3 -60 0 bedrock");
        server.chats();
        server.run("loot give @s mine 3 -60 0");
        assert_eq!(server.only_key(), "commands.drop.no_loot_table.block");
    }

    #[test]
    fn fishes_with_the_tool_argument() {
        let mut server = server();
        server.run("loot give @s fish minecraft:gameplay/fishing 0 -60 0 minecraft:fishing_rod");
        assert_eq!(server.only_key(), "commands.drop.success.single");
    }

    fn item_names(server: &mut super::super::setblock::test_support::Server) -> Vec<String> {
        server.state.tick(std::time::Instant::now());
        server
            .state
            .block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(item) => Some(item.stack().item().name().to_owned()),
                _ => None,
            })
            .collect()
    }

    /// `dropChestLoot` passes the source's entity as `this`: the chicken's variant picks
    /// the egg; a player source matches no variant.
    #[test]
    fn a_table_reads_the_source_entity() {
        let mut server = server();
        server.run("loot spawn 0.5 -60 0.5 loot minecraft:gameplay/chicken_lay");
        assert_eq!(args(&server.chats()[0]), ["0"]);
        server.run("summon chicken 3.5 -60 0.5 {variant:\"minecraft:cold\"}");
        server.chats();
        server.run(
            "execute as @e[type=minecraft:chicken,limit=1] run loot spawn 0.5 -60 0.5 loot minecraft:gameplay/chicken_lay",
        );
        assert_eq!(item_names(&mut server), ["minecraft:blue_egg"]);
    }

    /// `dropKillLoot`'s `this` is the target with everything the table asks of it.
    #[test]
    fn kill_reads_the_wool_of_the_target() {
        let mut server = server();
        server.run("summon sheep 3.5 -60 0.5 {Color:14b}");
        server.chats();
        server.run("loot spawn 0.5 -60 0.5 kill @e[type=minecraft:sheep,limit=1]");
        let names = item_names(&mut server);
        assert!(
            names.contains(&"minecraft:red_wool".to_owned()),
            "{names:?}"
        );
    }

    /// An inline table names the built-in predicates by id.
    #[test]
    fn an_inline_table_names_a_predicate() {
        let table = "{pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:stone\",condition:\"minecraft:tool/can_shear\"}]}]}";
        let mut server = server();
        server.run(&format!(
            "loot spawn 0.5 -60 0.5 fish {table} 0 -60 0 minecraft:stick"
        ));
        assert_eq!(args(&server.chats()[0]), ["0"]);
        server.run(&format!(
            "loot spawn 0.5 -60 0.5 fish {table} 0 -60 0 minecraft:shears"
        ));
        assert_eq!(server.only_key(), "commands.drop.success.single");
    }

    /// 26.4 checks the table argument against the param set of its source; 26.3 does not.
    #[test]
    fn the_table_argument_is_checked_against_the_param_set_on_26_4() {
        let mut server = server();
        let ore = "loot give @s loot minecraft:blocks/coal_ore";
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || server.run(ore));
        assert_eq!(server.only_key(), "commands.drop.success.single");
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run(ore);
            assert_eq!(server.only_key(), "argument.resource.validation_failed");
            server.run("loot give @s loot minecraft:entities/zombie");
            assert_eq!(server.only_key(), "argument.resource.validation_failed");
            // The tool conditions of stone are never true here, so what they guard is
            // not checked.
            server.run("loot give @s loot minecraft:blocks/stone");
            assert_eq!(server.only_key(), "commands.drop.success.single");
            server.run("loot give @s fish minecraft:gameplay/fishing 0 -60 0");
            assert_eq!(server.only_key(), "commands.drop.success.single");
        });
    }

    /// The official codec parses an inline table with registry lookups and every entity
    /// sub-predicate it has; what Plank cannot read fails to parse rather than drop nothing.
    #[test]
    fn an_inline_table_is_refused_when_it_cannot_be_read() {
        let mut server = server();
        for entry in [
            "{type:\"minecraft:loot_table\",value:\"minecraft:nope\"}",
            "{type:\"minecraft:item\",name:\"minecraft:stone\",condition:{type:\"minecraft:entity_properties\",entity:\"this\",predicate:{nope:{}}}}",
        ] {
            server.run(&format!(
                "loot give @s loot {{pools:[{{rolls:1,entries:[{entry}]}}]}}"
            ));
            assert_eq!(
                server.only_key(),
                "argument.resource_or_id.failed_to_parse",
                "{entry}"
            );
        }
    }

    /// An inline table takes the component predicates the game can evaluate, as the official
    /// codec does, here the colour of the sheep that runs the command.
    #[test]
    fn an_inline_table_reads_a_component_predicate() {
        let table = |components: &str| {
            format!(
                "{{pools:[{{rolls:1,entries:[{{type:\"minecraft:item\",name:\"minecraft:stone\",condition:{{type:\"minecraft:entity_properties\",entity:\"this\",predicate:{{\"minecraft:components\":{{{components}}}}}}}}}]}}]}}"
            )
        };
        let mut server = server();
        server.run("summon minecraft:sheep 0.5 -60 0.5 {Color:14b}");
        server.chats();
        let as_sheep = "execute as @e[type=minecraft:sheep,limit=1] run loot give @a loot";
        let stones = |server: &super::super::setblock::test_support::Server| {
            let items = &server.state.players[&1].inventory().items;
            (0..36)
                .filter_map(|slot| items.stack(slot))
                .map(|stack| stack.count())
                .sum::<i32>()
        };
        server.run(&format!(
            "{as_sheep} {}",
            table("\"minecraft:sheep/color\":\"blue\"")
        ));
        server.chats();
        assert_eq!(stones(&server), 0, "the sheep is not blue");
        server.run(&format!("{as_sheep} {}", table("\"sheep/color\":\"red\"")));
        server.chats();
        assert_eq!(stones(&server), 1);
        // What the game cannot evaluate still fails the parse.
        for refused in [
            "\"minecraft:custom_name\":\"x\"",
            "\"minecraft:sheep/color\":\"purpleish\"",
            "\"minecraft:frog/variant\":\"minecraft:nope\"",
        ] {
            server.run(&format!("loot give @s loot {}", table(refused)));
            assert_eq!(
                server.only_key(),
                "argument.resource_or_id.failed_to_parse",
                "{refused}"
            );
        }
    }

    /// 26.4: a function that reads a parameter the source lacks fails the check; a composite's
    /// functions are not checked when its condition cannot pass.
    #[test]
    fn the_check_follows_each_function_and_entry_on_26_4() {
        let entry = |entry: &str| format!("{{pools:[{{rolls:1,entries:[{entry}]}}]}}");
        let item = |modifier: &str| {
            entry(&format!(
                "{{type:\"minecraft:item\",name:\"minecraft:book\",modifier:[{modifier}]}}"
            ))
        };
        let refused = [
            item("{type:\"minecraft:set_name\",name:\"x\",entity:\"attacker\"}"),
            item("{type:\"minecraft:enchant_randomly\",include_additional_cost_component:true}"),
            item(
                "{type:\"minecraft:enchant_with_levels\",levels:5,include_additional_cost_component:true}",
            ),
        ];
        let dead = entry(
            "{type:\"minecraft:alternatives\",condition:{type:\"minecraft:killed_by_player\"},modifier:[{type:\"minecraft:set_name\",name:\"x\",entity:\"attacker\"}],children:[{type:\"minecraft:empty\"}]}",
        );
        let mut server = server();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            for table in &refused {
                server.run(&format!("loot give @s loot {table}"));
                assert_eq!(
                    server.only_key(),
                    "argument.resource.validation_failed",
                    "{table}"
                );
            }
            // No stack: the official feedback for any number but one.
            server.run(&format!("loot give @s loot {dead}"));
            assert_eq!(server.only_key(), "commands.drop.success.multiple");
        });
        // 26.3 has no check, and no source offers the cost's parameter.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            server.run(&format!("loot spawn 0.5 -60 0.5 loot {}", refused[2]));
            server.chats();
        });
        server.state.tick(std::time::Instant::now());
        let costs: Vec<bool> = server
            .state
            .block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(item) => Some(
                    item.stack()
                        .get(plank_items::ComponentType::ADDITIONAL_TRADE_COST)
                        .is_some(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(costs, [false]);
    }

    /// The trial spawner reward tables are registered tables like any other.
    #[test]
    fn a_spawner_table_is_offered() {
        let mut server = server();
        server.run("loot give @s loot minecraft:spawners/trial_chamber/key");
        assert_eq!(server.only_key(), "commands.drop.success.single");
        assert!(
            plank_game::loot::table_ids()
                .contains(&"minecraft:spawners/trial_chamber/key".to_owned())
        );
    }

    /// Tab completion parses with the lazy validator, so a table the source cannot use does
    /// not stop the suggestions of the arguments after it.
    #[test]
    fn suggestions_go_on_after_a_table_that_fails_the_check() {
        let server = server();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let source = server.state.player_source(1).unwrap();
            let registry = std::sync::Arc::clone(&server.state.commands);
            let answer = super::super::admin_common::with_suggestion_data(
                &server.state,
                "",
                Vec::new(),
                || {
                    crate::game::commands::suggest::suggest(
                        registry.dispatcher(),
                        source,
                        1,
                        "loot spawn 0 0 0 fish minecraft:blocks/coal_ore 0 0 0 ",
                    )
                },
            );
            let texts: Vec<String> = answer
                .expect("suggestions")
                .suggestions
                .into_iter()
                .map(|entry| entry.text)
                .collect();
            assert!(texts.contains(&"mainhand".to_owned()), "{texts:?}");
        });
    }
}
