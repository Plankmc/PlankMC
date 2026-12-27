//! `/data get|merge|modify|remove <block|entity|storage> ...` (level 2; vanilla
//! `DataCommands`).
//!
//! A target is a block entity at a loaded position (`commands.data.block.invalid` when the
//! block has none), exactly one entity (`commands.data.entity.invalid` when data is written to a
//! player), or a command storage entry. `get` prints the value (or the whole compound), `merge`
//! merges a compound, `remove` removes what an NBT path selects, and `modify` applies an
//! operation (`insert`, `prepend`, `append`, `set`, `merge`) to the values a path selects, from
//! another target (`from`), from their string form (`string`, with an optional substring) or
//! from an SNBT value (`value`).
//!
//! Differences from vanilla: `compute` (loot number providers) is not registered. A player's
//! data is the stored document with the live position, rotation, dimension, game mode and
//! tags.

use plank_brigadier::{
    ArgumentType, CommandSyntaxError, Requirement, argument, arguments::double_arg,
    arguments::get_double, arguments::get_integer, arguments::integer, literal,
};
use plank_game::blocks::shelf;
use plank_game::entity::nbt as entity_nbt;
use plank_game::world::BlockWorld;
use plank_items::components::predicate::to_snbt;
use plank_nbt::{Compound, Tag};
use plank_types::text::{TextComponent, TranslationArg};
use plank_types::{BlockPos, Identifier, Vec3};

use super::setblock::loaded_block_pos;
use crate::game::commands::arguments::{
    BlockPosArgument, CompoundTagArgument, EntityArgument, EntitySelector, NbtPath,
    NbtPathArgument, NbtTagArgument, Selected, StorageArgument, is_too_deep, to_pretty_component,
};
use crate::game::commands::level_change::target_level;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with, world_impl::StateWorld,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// A target (or source) of `/data`.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "one target per command execution"
)]
pub(crate) enum Target {
    Block(BlockPos),
    Entity(SelectorTarget),
    Storage(Identifier),
}

/// Reads a target argument named `name`.
pub(crate) type Access = fn(&Context, &mut Exec<'_>, &str) -> Result<Target, CommandSyntaxError>;

pub(crate) fn block_access(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Target, CommandSyntaxError> {
    loaded_block_pos(context, exec, name).map(Target::Block)
}

pub(crate) fn entity_access(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Target, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities_for(&selector, &source);
    selector
        .target(&source, &StateWorld::new(state), &entities)
        .map(Target::Entity)
}

pub(crate) fn storage_access(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Target, CommandSyntaxError> {
    let _ = exec;
    Ok(Target::Storage(
        context.argument::<Identifier>(name)?.clone(),
    ))
}

/// `CommandStorage.keys()` as suggestions: the argument is announced as `ask_server`.
pub(crate) fn storage_suggestions()
-> plank_brigadier::SuggestionProvider<crate::game::commands::CommandSource> {
    super::admin_common::suggest_from(|data| data.storages.clone())
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let merge = with_targets(registry, "merge", |registry, target, access| {
        target.then(
            argument("nbt", CompoundTagArgument).runs(registry, move |context, exec| {
                merge_data(context, exec, access)
            }),
        )
    });
    let get = with_targets(registry, "get", |registry, target, access| {
        target
            .runs(registry, move |context, exec| {
                get_data(context, exec, access, None)
            })
            .then(
                argument("path", NbtPathArgument)
                    .runs(registry, move |context, exec| {
                        get_data(context, exec, access, Some(false))
                    })
                    .then(
                        argument("scale", double_arg()).runs(registry, move |context, exec| {
                            get_data(context, exec, access, Some(true))
                        }),
                    ),
            )
    });
    let remove = with_targets(registry, "remove", |registry, target, access| {
        target.then(
            argument("path", NbtPathArgument).runs(registry, move |context, exec| {
                remove_data(context, exec, access)
            }),
        )
    });
    let modify = with_targets(registry, "modify", |registry, target, access| {
        let path = argument("targetPath", NbtPathArgument);
        target.then(modify_children(registry, access, path))
    });
    let node = literal("data")
        .requires(Requirement::Level(LEVEL))
        .then(merge)
        .then(get)
        .then(remove)
        .then(modify);
    registry.register(node);
}

/// The builder of one target's part of an operation.
type TargetPart = fn(&mut CommandRegistry, Builder, Access) -> Builder;

/// `ArgProvider.wrap` for every target kind: `<operation> <block|entity|storage> ...`.
fn with_targets(
    registry: &mut CommandRegistry,
    operation: &'static str,
    part: TargetPart,
) -> Builder {
    let block = part(registry, argument("target", BlockPosArgument), block_access);
    let entity = part(
        registry,
        argument("target", EntityArgument::entity()),
        entity_access,
    );
    let storage = part(
        registry,
        argument("target", StorageArgument).suggests_shared(storage_suggestions()),
        storage_access,
    );
    // `DataCommands.ALL_PROVIDERS`: entity, block, storage.
    literal(operation)
        .then(literal("entity").then(entity))
        .then(literal("block").then(block))
        .then(literal("storage").then(storage))
}

/// The operation of `modify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Insert,
    Prepend,
    Append,
    Set,
    Merge,
}

impl Op {
    const ALL: [Self; 5] = [
        Self::Insert,
        Self::Prepend,
        Self::Append,
        Self::Set,
        Self::Merge,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Prepend => "prepend",
            Self::Append => "append",
            Self::Set => "set",
            Self::Merge => "merge",
        }
    }

    /// `DataManipulator.modify`: the number of changes, 0 when nothing changed.
    fn apply(
        self,
        path: &NbtPath,
        target: &mut Compound,
        source: &[Tag],
        index: Option<i32>,
    ) -> Result<i32, CommandSyntaxError> {
        let mut root = Tag::Compound(std::mem::take(target));
        let result = match self {
            Self::Insert => path.insert(index.unwrap_or(0), &mut root, source),
            Self::Prepend => path.insert(0, &mut root, source),
            Self::Append => path.insert(-1, &mut root, source),
            Self::Set => {
                let last = source.last().ok_or_else(no_change)?;
                path.set(&mut root, last)
            }
            Self::Merge => {
                let mut combined = Compound::new();
                for tag in source {
                    if is_too_deep(tag, 0) {
                        return Err(too_deep());
                    }
                    let Tag::Compound(compound) = tag else {
                        return Err(expected_object(tag));
                    };
                    merge_compound(&mut combined, compound);
                }
                let mut changed = 0;
                {
                    let targets =
                        path.get_or_create(&mut root, &|| Tag::Compound(Compound::new()))?;
                    for tag in targets {
                        let tag = match tag {
                            Selected::Live(tag) => tag,
                            // A boxed array element is no compound.
                            Selected::Copy(tag) => return Err(expected_object(&tag)),
                        };
                        let Tag::Compound(object) = tag else {
                            return Err(expected_object(tag));
                        };
                        let before = object.clone();
                        merge_compound(object, &combined);
                        if *object != before {
                            changed += 1;
                        }
                    }
                }
                Ok(changed)
            }
        };
        if let Tag::Compound(updated) = root {
            *target = updated;
        }
        result
    }
}

/// How the source values are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    Whole,
    Path,
    StringWhole,
    StringPath,
    StringStart,
    StringRange,
    Value,
}

/// The `from` and `string` branches of one `modify` operation for one provider.
fn source_branches<A: ArgumentType<crate::game::commands::CommandSource> + Clone + 'static>(
    registry: &mut CommandRegistry,
    op: Op,
    key: &'static str,
    arg: A,
    (target_access, access): (Access, Access),
    suggestions: Option<plank_brigadier::SuggestionProvider<crate::game::commands::CommandSource>>,
) -> [Builder; 2] {
    let mut source = argument("source", arg.clone());
    if let Some(provider) = suggestions.clone() {
        source = source.suggests_shared(provider);
    }
    let from_whole = literal("from").then(
        literal(key).then(
            source
                .runs(registry, move |context, exec| {
                    manipulate(
                        context,
                        exec,
                        op,
                        SourceMode::Whole,
                        (target_access, access),
                    )
                })
                .then(argument("sourcePath", NbtPathArgument).runs(
                    registry,
                    move |context, exec| {
                        manipulate(context, exec, op, SourceMode::Path, (target_access, access))
                    },
                )),
        ),
    );
    let mut string_source = argument("source", arg);
    if let Some(provider) = suggestions {
        string_source = string_source.suggests_shared(provider);
    }
    let string = literal("string").then(
        literal(key).then(
            string_source
                .runs(registry, move |context, exec| {
                    manipulate(
                        context,
                        exec,
                        op,
                        SourceMode::StringWhole,
                        (target_access, access),
                    )
                })
                .then(
                    argument("sourcePath", NbtPathArgument)
                        .runs(registry, move |context, exec| {
                            manipulate(
                                context,
                                exec,
                                op,
                                SourceMode::StringPath,
                                (target_access, access),
                            )
                        })
                        .then(
                            argument("start", integer())
                                .runs(registry, move |context, exec| {
                                    manipulate(
                                        context,
                                        exec,
                                        op,
                                        SourceMode::StringStart,
                                        (target_access, access),
                                    )
                                })
                                .then(argument("end", integer()).runs(
                                    registry,
                                    move |context, exec| {
                                        manipulate(
                                            context,
                                            exec,
                                            op,
                                            SourceMode::StringRange,
                                            (target_access, access),
                                        )
                                    },
                                )),
                        ),
                ),
        ),
    );
    [from_whole, string]
}

/// `data modify <target> <targetPath> <operation> <source>`: `path` gets every operation.
fn modify_children(
    registry: &mut CommandRegistry,
    target_access: Access,
    path: Builder,
) -> Builder {
    let mut node = path;
    for op in Op::ALL {
        let [from_block, string_block] = source_branches(
            registry,
            op,
            "block",
            BlockPosArgument,
            (target_access, block_access),
            None,
        );
        let [from_entity, string_entity] = source_branches(
            registry,
            op,
            "entity",
            EntityArgument::entity(),
            (target_access, entity_access),
            None,
        );
        let [from_storage, string_storage] = source_branches(
            registry,
            op,
            "storage",
            StorageArgument,
            (target_access, storage_access),
            Some(storage_suggestions()),
        );
        let sources = [
            from_entity,
            from_block,
            from_storage,
            string_entity,
            string_block,
            string_storage,
            literal("value").then(argument("value", NbtTagArgument).runs(
                registry,
                move |context, exec| {
                    manipulate(
                        context,
                        exec,
                        op,
                        SourceMode::Value,
                        (target_access, target_access),
                    )
                },
            )),
        ];
        let operation = if op == Op::Insert {
            let mut index = argument("index", integer());
            for source in sources {
                index = index.then(source);
            }
            literal("insert").then(index)
        } else {
            let mut operation = literal(op.name());
            for source in sources {
                operation = operation.then(source);
            }
            operation
        };
        node = node.then(operation);
    }
    node
}

fn manipulate(
    context: &Context,
    exec: &mut Exec<'_>,
    op: Op,
    mode: SourceMode,
    (target_access, source_access): (Access, Access),
) -> CommandOutcome {
    // `manipulateData` gets the source values as an argument: the source and its errors come
    // before the target.
    let source = if mode == SourceMode::Value {
        vec![context.argument::<Tag>("value")?.clone()]
    } else {
        let source = source_access(context, exec, "source")?;
        let data = source.get_data(exec.state())?;
        let path = || context.argument::<NbtPath>("sourcePath");
        match mode {
            SourceMode::Whole => vec![Tag::Compound(data)],
            SourceMode::Path => path()?.get(&Tag::Compound(data))?,
            // `string` without a range still converts: every source tag becomes the text of
            // `getAsText` (a compound, list or array is refused by it).
            SourceMode::StringWhole => {
                stringify(&[Tag::Compound(data)], |text| Ok(text.to_owned()))?
            }
            SourceMode::StringPath => stringify(&path()?.get(&Tag::Compound(data))?, |text| {
                Ok(text.to_owned())
            })?,
            SourceMode::StringStart => {
                let start = get_integer(context, "start")?;
                stringify(&path()?.get(&Tag::Compound(data))?, |text| {
                    substring(text, start, None)
                })?
            }
            SourceMode::StringRange => {
                let start = get_integer(context, "start")?;
                let end = get_integer(context, "end")?;
                stringify(&path()?.get(&Tag::Compound(data))?, |text| {
                    substring(text, start, Some(end))
                })?
            }
            SourceMode::Value => unreachable!("handled above"),
        }
    };
    let target = target_access(context, exec, "target")?;
    let index = match op {
        Op::Insert => Some(get_integer(context, "index")?),
        _ => None,
    };
    let path = context.argument::<NbtPath>("targetPath")?.clone();
    let mut data = target.get_data(exec.state())?;
    let changed = op.apply(&path, &mut data, &source, index)?;
    if changed == 0 {
        return Err(no_change());
    }
    target.set_data(exec.state(), data)?;
    let message = target.modified_success(exec.state());
    exec.success(message, true);
    Ok(changed.into())
}

fn merge_data(context: &Context, exec: &mut Exec<'_>, access: Access) -> CommandOutcome {
    let target = access(context, exec, "target")?;
    let nbt = context.argument::<Compound>("nbt")?.clone();
    let old = target.get_data(exec.state())?;
    if is_too_deep(&Tag::Compound(nbt.clone()), 0) {
        return Err(too_deep());
    }
    let mut result = old.clone();
    merge_compound(&mut result, &nbt);
    if old == result {
        return Err(no_change());
    }
    target.set_data(exec.state(), result)?;
    let message = target.modified_success(exec.state());
    exec.success(message, true);
    Ok(1.into())
}

fn remove_data(context: &Context, exec: &mut Exec<'_>, access: Access) -> CommandOutcome {
    let target = access(context, exec, "target")?;
    let path = context.argument::<NbtPath>("path")?;
    let data = target.get_data(exec.state())?;
    let mut root = Tag::Compound(data);
    let count = path.remove(&mut root);
    let Tag::Compound(data) = root else {
        unreachable!("remove keeps the root a compound");
    };
    if count == 0 {
        return Err(no_change());
    }
    target.set_data(exec.state(), data)?;
    let message = target.modified_success(exec.state());
    exec.success(message, true);
    Ok(count.into())
}

fn get_data(
    context: &Context,
    exec: &mut Exec<'_>,
    access: Access,
    scale: Option<bool>,
) -> CommandOutcome {
    let target = access(context, exec, "target")?;
    let path = context.argument::<NbtPath>("path").ok().cloned();
    let Some(path) = path else {
        let data = target.get_data(exec.state())?;
        let message = target.query_success(&Tag::Compound(data));
        exec.success(message, false);
        return Ok(1.into());
    };
    let data = target.get_data(exec.state())?;
    let mut tags = path.get(&Tag::Compound(data))?;
    if tags.len() > 1 {
        return Err(command_error_key("commands.data.get.multiple", vec![]));
    }
    let tag = tags.remove(0);
    if scale == Some(true) {
        let scale = get_double(context, "scale")?;
        let Some(value) = tag.to_double() else {
            return Err(command_error_key_with(
                "commands.data.get.invalid",
                vec![TranslationArg::Component(TextComponent::text(
                    path.as_str(),
                ))],
            ));
        };
        #[allow(clippy::cast_possible_truncation)]
        let result = (value * scale).floor() as i32;
        let message = target.get_success(path.as_str(), scale, result);
        exec.success(message, false);
        return Ok(result.into());
    }
    let result = match &tag {
        Tag::Byte(_)
        | Tag::Short(_)
        | Tag::Int(_)
        | Tag::Long(_)
        | Tag::Float(_)
        | Tag::Double(_) => tag.to_double().map_or(0, |value| {
            #[allow(clippy::cast_possible_truncation)]
            {
                value.floor() as i32
            }
        }),
        Tag::List(items) => i32::try_from(items.len()).unwrap_or(i32::MAX),
        Tag::ByteArray(items) => i32::try_from(items.len()).unwrap_or(i32::MAX),
        Tag::IntArray(items) => i32::try_from(items.len()).unwrap_or(i32::MAX),
        Tag::LongArray(items) => i32::try_from(items.len()).unwrap_or(i32::MAX),
        Tag::Compound(compound) => i32::try_from(compound.len()).unwrap_or(i32::MAX),
        Tag::String(text) => {
            i32::try_from(plank_brigadier::java::to_utf16(text).len()).unwrap_or(i32::MAX)
        }
    };
    let message = target.query_success(&tag);
    exec.success(message, false);
    Ok(result.into())
}

impl Target {
    /// `DataAccessor.getData`.
    pub(crate) fn get_data(
        &self,
        state: &mut crate::game::ServerState,
    ) -> Result<Compound, CommandSyntaxError> {
        match self {
            Self::Block(pos) => {
                let world = state.level_blocks();
                let entity = world
                    .block_entity(*pos)
                    .ok_or_else(|| command_error_key("commands.data.block.invalid", vec![]))?;
                // `BlockDataAccessor.getData`: `saveWithFullMetadata` of the loaded entity,
                // i.e. only the fields its type knows (Paper's own keys included).
                Ok(block_data(entity.kind, &entity.nbt, *pos))
            }
            Self::Storage(id) => Ok(state.command_storage().get(id)),
            Self::Entity(target) => {
                // The target may live in another level: read it there.
                let level = target_level(target);
                state
                    .in_level(level, false, |state| entity_data(state, target))
                    .unwrap_or_else(|| {
                        Err(command_error_key("commands.data.entity.invalid", vec![]))
                    })
            }
        }
    }

    /// `DataAccessor.setData`.
    pub(crate) fn set_data(
        &self,
        state: &mut crate::game::ServerState,
        data: Compound,
    ) -> Result<(), CommandSyntaxError> {
        match self {
            Self::Block(pos) => {
                let mut world = state.level_blocks();
                let entity = world
                    .block_entity_mut(*pos)
                    .ok_or_else(|| command_error_key("commands.data.block.invalid", vec![]))?;
                let kind = entity.kind;
                // `BlockDataAccessor.setData`: `loadWithComponents(tag)` on the live entity;
                // its save then writes only what the type reads back.
                entity.nbt = block_data(kind, &data, *pos);
                shelf::data_changed(&mut world, *pos);
                world.block_changed(*pos);
                Ok(())
            }
            Self::Storage(id) => {
                state.command_storage_mut().set(id, data);
                Ok(())
            }
            Self::Entity(target) => {
                // The target may live in another level: write it there.
                let level = target_level(target);
                state
                    .in_level(level, false, |state| set_entity_data(state, target, &data))
                    .unwrap_or_else(|| {
                        Err(command_error_key("commands.data.entity.invalid", vec![]))
                    })
            }
        }
    }

    /// `DataAccessor.getModifiedSuccess`, built after the write: an entity is named as it is
    /// then.
    fn modified_success(&self, state: &crate::game::ServerState) -> TextComponent {
        match self {
            Self::Block(pos) => TextComponent::translatable_with(
                "commands.data.block.modified",
                vec![
                    TranslationArg::Int(pos.x),
                    TranslationArg::Int(pos.y),
                    TranslationArg::Int(pos.z),
                ],
            ),
            Self::Entity(target) => TextComponent::translatable(
                "commands.data.entity.modified",
                vec![
                    target
                        .entity_id()
                        .and_then(|id| state.entity_display_name(id))
                        .unwrap_or_else(|| target.display_name().clone()),
                ],
            ),
            Self::Storage(id) => TextComponent::translatable_with(
                "commands.data.storage.modified",
                vec![TranslationArg::Component(TextComponent::text(
                    id.to_string(),
                ))],
            ),
        }
    }

    /// `DataAccessor.getPrintSuccess(data)`.
    fn query_success(&self, data: &Tag) -> TextComponent {
        let pretty = to_pretty_component(data);
        match self {
            Self::Block(pos) => TextComponent::translatable_with(
                "commands.data.block.query",
                vec![
                    TranslationArg::Int(pos.x),
                    TranslationArg::Int(pos.y),
                    TranslationArg::Int(pos.z),
                    TranslationArg::Component(pretty),
                ],
            ),
            Self::Entity(target) => TextComponent::translatable_with(
                "commands.data.entity.query",
                vec![
                    TranslationArg::Component(target.display_name().clone()),
                    TranslationArg::Component(pretty),
                ],
            ),
            Self::Storage(id) => TextComponent::translatable_with(
                "commands.data.storage.query",
                vec![
                    TranslationArg::Component(TextComponent::text(id.to_string())),
                    TranslationArg::Component(pretty),
                ],
            ),
        }
    }

    /// `DataAccessor.getPrintSuccess(path, scale, value)`.
    fn get_success(&self, path: &str, scale: f64, value: i32) -> TextComponent {
        let path = TextComponent::text(path.to_owned());
        let scale = TextComponent::text(format_scale(scale));
        match self {
            Self::Block(pos) => TextComponent::translatable_with(
                "commands.data.block.get",
                vec![
                    TranslationArg::Component(path),
                    TranslationArg::Int(pos.x),
                    TranslationArg::Int(pos.y),
                    TranslationArg::Int(pos.z),
                    TranslationArg::Component(scale),
                    TranslationArg::Int(value),
                ],
            ),
            Self::Entity(target) => TextComponent::translatable_with(
                "commands.data.entity.get",
                vec![
                    TranslationArg::Component(path),
                    TranslationArg::Component(target.display_name().clone()),
                    TranslationArg::Component(scale),
                    TranslationArg::Int(value),
                ],
            ),
            Self::Storage(id) => TextComponent::translatable_with(
                "commands.data.storage.get",
                vec![
                    TranslationArg::Component(path),
                    TranslationArg::Component(TextComponent::text(id.to_string())),
                    TranslationArg::Component(scale),
                    TranslationArg::Int(value),
                ],
            ),
        }
    }
}

/// `String.format(Locale.ROOT, "%.2f", scale)`.
fn format_scale(scale: f64) -> String {
    format!("{scale:.2}")
}

/// The compound `/data` sees for the block entity of type `kind` at `pos`: the official
/// server's load-and-save round trip (`loadWithComponents` then `saveWithFullMetadata`) plus
/// the keys Paper's patched block entities read and write, since `/data` runs on Paper.
fn block_data(kind: u32, saved: &Compound, pos: BlockPos) -> Compound {
    let mut data = plank_game::block_entity::template::saved_template_entity(kind, saved, pos);
    for (key, value) in paper_fields(kind, saved).iter() {
        data.insert(key, value.clone());
    }
    data
}

/// The keys Paper's block entity save writes on top of vanilla's: the persistent data
/// container every type keeps, and the per-type keys of Paper's patches, loaded with their
/// defaults and saved every time (the sculk sensor's range only when it is set and differs
/// from the default 8).
fn paper_fields(kind: u32, saved: &Compound) -> Compound {
    let name = plank_game::blocks::families::block_entity::kind_name(kind);
    let mut out = Compound::new();
    // `BlockEntity.loadAdditional`/`saveAdditional`: the container is replaced on load and
    // written when it is not empty.
    if let Some(values) = saved.compound("PublicBukkitValues")
        && !values.is_empty()
    {
        out.insert("PublicBukkitValues", Tag::Compound(values.clone()));
    }
    match name {
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            out.insert(
                "Paper.CookSpeedMultiplier",
                Tag::Double(saved.double("Paper.CookSpeedMultiplier").unwrap_or(1.0)),
            );
        }
        "minecraft:campfire" => {
            let mut stop = [0_i8; 4];
            if let Some(Tag::ByteArray(bytes)) = saved.get("Paper.StopCooking") {
                for (slot, byte) in stop.iter_mut().zip(bytes.iter()) {
                    *slot = i8::from(*byte == 1);
                }
            }
            out.insert("Paper.StopCooking", Tag::ByteArray(stop.to_vec()));
        }
        "minecraft:beehive" => {
            out.insert(
                "Bukkit.MaxEntities",
                Tag::Int(saved.int("Bukkit.MaxEntities").unwrap_or(3)),
            );
        }
        "minecraft:beacon" => {
            out.insert(
                "Paper.Range",
                Tag::Double(saved.double("Paper.Range").unwrap_or(-1.0)),
            );
        }
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            if let Some(range) = saved.int("Paper.ListenerRange")
                && range != 8
            {
                out.insert("Paper.ListenerRange", Tag::Int(range));
            }
        }
        _ => {}
    }
    out
}

/// The saved data of one entity (a player's document or the record's `saveWithoutId`).
fn entity_data(
    state: &mut crate::game::ServerState,
    target: &SelectorTarget,
) -> Result<Compound, CommandSyntaxError> {
    match target {
        SelectorTarget::Player(player) => {
            // `/data` reads `NbtPredicate.getEntityTagToCompare`: the saved document with a
            // player's held stack. The client's tag query has the document alone.
            Ok(state
                .player_tag_to_compare(player.connection)
                .unwrap_or_default())
        }
        SelectorTarget::Entity(view) => {
            let world = state.level_blocks();
            let entity = world
                .context_ref()
                .entities
                .get(view.id)
                .ok_or_else(|| command_error_key("commands.data.entity.invalid", vec![]))?;
            let mut data = entity_nbt::encode(entity)
                .ok_or_else(|| command_error_key("commands.data.entity.invalid", vec![]))?;
            // `saveWithoutId` never writes the type id.
            data.remove("id");
            if let Some(vehicle) = entity.base.vehicle {
                insert_rider_pos(&mut data, state_pos(&world, vehicle), entity.base.pos);
            }
            Ok(data)
        }
    }
}

/// The position of the stored entity `vehicle`.
fn state_pos(world: &dyn BlockWorld, vehicle: i32) -> Option<Vec3> {
    world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|entity| entity.base.pos)
}

/// `Entity.saveWithoutId` of a passenger: `Pos` is the vehicle's x and z with the rider's own
/// y.
fn insert_rider_pos(data: &mut Compound, vehicle: Option<Vec3>, own: Vec3) {
    let at = vehicle.unwrap_or(own);
    data.insert(
        "Pos",
        Tag::List(vec![
            Tag::Double(at.x),
            Tag::Double(own.y),
            Tag::Double(at.z),
        ]),
    );
}

pub(crate) fn player_data(
    state: &mut crate::game::ServerState,
    connection: plank_ports::ConnectionId,
) -> Compound {
    state.player_document(connection).unwrap_or_default()
}

fn set_entity_data(
    state: &mut crate::game::ServerState,
    target: &SelectorTarget,
    data: &Compound,
) -> Result<(), CommandSyntaxError> {
    let SelectorTarget::Entity(view) = target else {
        return Err(command_error_key("commands.data.entity.invalid", vec![]));
    };
    let id = view.id;
    let mut world = state.level_blocks();
    match entity_nbt::load_into(&mut world, id, data) {
        entity_nbt::AppliedLoad::Invalid => {
            Err(command_error_key("commands.data.entity.invalid", vec![]))
        }
        entity_nbt::AppliedLoad::Kept => {
            state.resolve_display_text(id);
            // `readAdditionalSaveData` ran again: a raider adds itself to its raid again.
            state.rejoin_saved_raid(id);
            Ok(())
        }
        entity_nbt::AppliedLoad::Discarded => {
            state.resolve_display_text(id);
            Ok(())
        }
    }
}

/// `CompoundTag.merge`: compounds merge key by key, everything else is replaced.
fn merge_compound(target: &mut Compound, source: &Compound) {
    for (key, value) in source.iter() {
        match (target.get_mut(key), value) {
            (Some(Tag::Compound(existing)), Tag::Compound(incoming)) => {
                merge_compound(existing, incoming);
            }
            _ => {
                target.insert(key, value.clone());
            }
        }
    }
}

/// `getAsText`: a string as is, a primitive's text, anything else `expected_value`.
fn get_as_text(tag: &Tag) -> Result<String, CommandSyntaxError> {
    match tag {
        Tag::String(text) => Ok(text.clone()),
        Tag::Byte(_)
        | Tag::Short(_)
        | Tag::Int(_)
        | Tag::Long(_)
        | Tag::Float(_)
        | Tag::Double(_) => Ok(to_snbt(tag)),
        _ => Err(expected_value(tag)),
    }
}

/// `stringifyTagList`.
fn stringify(
    tags: &[Tag],
    process: impl Fn(&str) -> Result<String, CommandSyntaxError>,
) -> Result<Vec<Tag>, CommandSyntaxError> {
    tags.iter()
        .map(|tag| {
            get_as_text(tag)
                .and_then(|text| process(&text))
                .map(Tag::String)
        })
        .collect()
}

/// `DataCommands.substring`: Java's `String.substring` with negative offsets from the end.
fn substring(text: &str, start: i32, end: Option<i32>) -> Result<String, CommandSyntaxError> {
    let units = plank_brigadier::java::to_utf16(text);
    let length = i32::try_from(units.len()).unwrap_or(i32::MAX);
    let offset = |index: i32| if index >= 0 { index } else { length + index };
    let start = offset(start);
    let end = end.map_or(length, offset);
    if start < 0 || end > length || start > end {
        return Err(command_error_key_with(
            "commands.data.modify.invalid_substring",
            vec![TranslationArg::Int(start), TranslationArg::Int(end)],
        ));
    }
    #[allow(clippy::cast_sign_loss)]
    let range = (start as usize, end as usize);
    Ok(plank_brigadier::java::utf16_substring(
        &units, range.0, range.1,
    ))
}

fn no_change() -> CommandSyntaxError {
    command_error_key("commands.data.merge.failed", vec![])
}

fn too_deep() -> CommandSyntaxError {
    command_error_key("arguments.nbtpath.too_deep", vec![])
}

fn expected_object(tag: &Tag) -> CommandSyntaxError {
    command_error_key_with(
        "commands.data.modify.expected_object",
        vec![TranslationArg::Component(TextComponent::text(to_snbt(tag)))],
    )
}

fn expected_value(tag: &Tag) -> CommandSyntaxError {
    command_error_key_with(
        "commands.data.modify.expected_value",
        vec![TranslationArg::Component(TextComponent::text(to_snbt(tag)))],
    )
}

#[cfg(test)]
mod shape {
    use plank_protocol::packets::play::command::{CommandNodeKind, Commands};

    use crate::game::commands::CommandRegistry;
    use crate::game::commands::tree::commands_packet;

    fn walk(packet: &Commands, id: i32, path: &str, out: &mut Vec<String>) {
        let node = &packet.nodes[usize::try_from(id).unwrap()];
        let name = match &node.kind {
            CommandNodeKind::Root => unreachable!(),
            CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => {
                name.clone()
            }
        };
        let path = if path.is_empty() {
            name
        } else {
            format!("{path} {name}")
        };
        out.push(path.clone());
        for child in &node.children {
            walk(packet, *child, &path, out);
        }
    }

    #[test]
    fn modify_string_substring_shape() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let mut paths = Vec::new();
        for root in &packet.nodes[0].children {
            walk(&packet, *root, "", &mut paths);
        }
        let modify: Vec<&String> = paths
            .iter()
            .filter(|p| p.starts_with("data modify"))
            .collect();
        assert!(
            modify.iter().any(|p| p.as_str()
                == "data modify storage target targetPath append string storage source sourcePath start end"),
            "{modify:#?}"
        );
    }

    /// The providers of `/data` come in vanilla's order (entity, block, storage), which the
    /// command tree and the help lines show.
    #[test]
    fn providers_are_in_the_official_order() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let mut paths = Vec::new();
        for root in &packet.nodes[0].children {
            walk(&packet, *root, "", &mut paths);
        }
        for parent in [
            "data merge",
            "data get",
            "data remove",
            "data modify",
            "data modify storage target targetPath set from",
            "data modify storage target targetPath set string",
        ] {
            let children: Vec<&str> = paths
                .iter()
                .filter_map(|path| path.strip_prefix(parent)?.strip_prefix(' '))
                .filter(|rest| !rest.contains(' '))
                .collect();
            assert_eq!(children, ["entity", "block", "storage"], "{parent}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::setblock::test_support::{args, key, server};

    /// The plain text of an RCON answer stops after 33 pieces of a translation; the cut
    /// answer is the one Paper gives, in both versions.
    #[test]
    fn a_long_rcon_answer_is_cut_as_paper_cuts_it() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let mut server = server();
        let mut rcon = |command: &str| {
            let (reply, answer) = flume::unbounded();
            server.state.rcon_command(1, command, reply);
            answer.try_recv().unwrap_or_default()
        };
        rcon("summon minecraft:block_display 0 -60 0");
        let data = "data get entity @e[type=block_display,limit=1] transformation";
        assert_eq!(
            rcon(data),
            "Block Display has the following entity data: {translation: [0.0f, 0.0f, 0.0f], \
             right_rotation: [0.0f, 0.0f, 0.0..."
        );
        assert_eq!(
            rcon(&format!("{data}.scale")),
            "Block Display has the following entity data: [1.0f, 1.0f, 1.0f]"
        );
    }
    use super::player_data;
    use plank_types::Identifier;

    /// A target in another level is read and written there, not in the command's level: a
    /// merge from the overworld changes the nether's pig (a merge reads the target first).
    #[test]
    fn an_entity_target_in_another_level_is_read_and_written_there() {
        use plank_ports::{LevelId, NameAndId};
        use plank_types::{GameProfile, Vec3};

        use crate::game::commands::builtin::setblock::test_support::join;
        use crate::game::tests::levels::{run, saved_in, state_with_levels, three_levels};
        use plank_game::world::BlockWorld;

        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(GameProfile::offline("Alex").id, saved_in(1));
        let _alex = join(&mut state, &storage, &channel, 1, "Alex");
        state.admin.op(NameAndId::of(&GameProfile::offline("Alex")));
        run(&mut state, &storage, &channel, 8);
        // A pig in the nether; every command below runs in the overworld.
        let pig = state
            .in_level(LevelId::NETHER, false, |state| {
                state.summon_entity("minecraft:pig", Vec3::new(0.5, 64.0, 0.5), None)
            })
            .unwrap()
            .unwrap();
        let health = |state: &mut crate::game::ServerState| {
            state
                .in_level(LevelId::NETHER, false, |state| {
                    let world = state.level_blocks();
                    let entity = world.context_ref().entities.get(pig)?;
                    plank_game::entity::nbt::encode(entity).and_then(|data| data.float("Health"))
                })
                .flatten()
        };
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                state.player_command(
                    1,
                    "data merge entity @e[type=minecraft:pig,limit=1] {Health:3.0f}",
                );
                assert_eq!(health(&mut state), Some(3.0), "{version}");
                state.player_command(
                    1,
                    "data merge entity @e[type=minecraft:pig,limit=1] {Health:10.0f}",
                );
            });
        }
    }

    /// A field that cannot be read is dropped like vanilla's reporter load (26.3 logs it
    /// and keeps the defaults): the merge succeeds and the entity survives, it does not
    /// fail with `commands.data.entity.invalid`.
    #[test]
    fn merge_unreadable_fields_are_dropped() {
        let mut server = server();
        server.run("summon minecraft:pig 0 -60 0 {Tags:[\"probe\"]}");
        server.chats();
        for merge in [
            "{Health:\"bad\"}",
            "{Brain:\"bad\"}",
            "{Attributes:[{id:\"minecraft:nope\",base:1.0}]}",
            "{UUID:\"bad\"}",
            "{equipment:{mainhand:{id:\"minecraft:nope\",count:1}}}",
        ] {
            server.run(&format!("data merge entity @e[tag=probe,limit=1] {merge}"));
            assert_eq!(
                server.only_key(),
                "commands.data.entity.modified",
                "{merge}"
            );
            server.run("data get entity @e[tag=probe,limit=1] Health");
            assert_eq!(server.only_key(), "commands.data.entity.query", "{merge}");
        }
    }

    /// `EntityDataAccessor.getData` adds the held stack (`SelectedItem`), only when there is
    /// one.
    #[test]
    fn data_get_of_a_player_shows_the_held_stack() {
        let mut server = server();
        server.run("data get entity @s SelectedItem");
        assert_ne!(server.only_key(), "commands.data.entity.query");
        server.run("give @s minecraft:shears");
        server.chats();
        server.run("data get entity @s SelectedItem.id");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.data.entity.query");
    }

    #[test]
    fn storage_get_merge_and_modify() {
        let mut server = server();
        server.run("data merge storage test:one {a:1,b:{c:2}}");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data get storage test:one");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.data.storage.query");
        server.run("data get storage test:one a");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.data.storage.query");
        assert_eq!(args(&chats[0]).last().unwrap(), "1");
        server.run("data get storage test:one b.c");
        let chats = server.chats();
        assert_eq!(args(&chats[0]).last().unwrap(), "2");
        server.run("data get storage test:one missing");
        assert_eq!(server.only_key(), "arguments.nbtpath.nothing_found");
        // Merge changes nothing when everything is already there.
        server.run("data merge storage test:one {a:1}");
        assert_eq!(server.only_key(), "commands.data.merge.failed");
        // Remove and modify.
        server.run("data modify storage test:one b.c set value 5");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data get storage test:one b.c");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "5");
        server.run("data remove storage test:one b");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data get storage test:one b");
        assert_eq!(server.only_key(), "arguments.nbtpath.nothing_found");
    }

    #[test]
    fn modify_operations() {
        let mut server = server();
        server.run("data merge storage test:list {l:[1,2]}");
        server.chats();
        server.run("data modify storage test:list l append value 3");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data modify storage test:list l prepend value 0");
        server.chats();
        server.run("data modify storage test:list l insert 2 value 9");
        server.chats();
        server.run("data get storage test:list l");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "[0, 1, 9, 2, 3]");
        // A string source with a substring.
        server.run("data merge storage test:text {s:\"abcdef\"}");
        server.chats();
        server.run("data modify storage test:list l append string storage test:text s 1 4");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data get storage test:list l");
        assert_eq!(
            args(&server.chats()[0]).last().unwrap(),
            "[0, 1, 9, 2, 3, \"bcd\"]"
        );
        // Merge into a compound.
        server.run("data modify storage test:list m merge value {x:1}");
        server.chats();
        server.run("data get storage test:list m");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "{x: 1}");
    }

    /// `string` without a range still converts the source tags: an int becomes the text "7",
    /// a path selecting several values converts each, and a whole compound source is refused
    /// (`getAsText` accepts only strings and primitives).
    #[test]
    fn modify_string_converts_without_a_range() {
        let mut server = server();
        server.run("data merge storage test:text {n:7,s:\"ab\",l:[1,2],c:{x:1}}");
        server.chats();
        server.run("data modify storage test:text out set string storage test:text n");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data get storage test:text out");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "\"7\"");
        // A string source is its own text, not its SNBT form.
        server.run("data modify storage test:text out set string storage test:text s");
        server.chats();
        server.run("data get storage test:text out");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "\"ab\"");
        // Every value a path selects is converted.
        server.run("data modify storage test:text list append string storage test:text l[]");
        server.chats();
        server.run("data get storage test:text list");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "[\"1\", \"2\"]");
        // A compound has no text form.
        server.run("data modify storage test:text out set string storage test:text");
        assert_eq!(server.only_key(), "commands.data.modify.expected_value");
        server.run("data modify storage test:text out set string storage test:text c");
        assert_eq!(server.only_key(), "commands.data.modify.expected_value");
    }

    /// The typed arrays are NBT collections for paths: an element reads, and an insert into
    /// the array converts the value to the element type.
    #[test]
    fn typed_arrays_are_path_collections() {
        let mut server = server();
        server.run("data merge storage test:arr {a:[I;3,9],b:[B;1b,2b],c:[L;5L,7L]}");
        server.chats();
        server.run("data get storage test:arr a[-1]");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "9");
        server.run("data get storage test:arr b[0]");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "1b");
        server.run("data get storage test:arr c[]");
        assert_eq!(server.only_key(), "commands.data.get.multiple");
        server.run("data modify storage test:arr a insert 1 value 4");
        assert_eq!(server.only_key(), "commands.data.storage.modified");
        server.run("data get storage test:arr a");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "[I; 3, 4, 9]");
    }

    #[test]
    fn block_data_reads_and_writes() {
        let mut server = server();
        server.run("setblock 0 -60 0 chest");
        server.chats();
        server.run("data get block 0 -60 0 Items");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.data.block.query");
        server.run("data merge block 0 -60 0 {CustomName:\"Box\"}");
        assert_eq!(server.only_key(), "commands.data.block.modified");
        server.run("data get block 0 -60 0 CustomName");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "\"Box\"");
        // No block entity.
        server.run("data get block 1 -60 1 Items");
        assert_eq!(server.only_key(), "commands.data.block.invalid");
        // Unloaded position.
        server.run("data get block 10000 -60 0 Items");
        assert_eq!(server.only_key(), "argument.pos.unloaded");
    }

    /// A block entity is reloaded and saved around `/data` (vanilla's `loadWithComponents`
    /// then `saveWithFullMetadata`): a field its type does not read is gone at once, a field
    /// it knows stays.
    #[test]
    fn block_data_round_trips_only_known_fields() {
        let mut server = server();
        server.run("setblock 0 -60 0 chest");
        server.chats();
        server.run("data merge block 0 -60 0 {AuditFlag:1}");
        assert_eq!(server.only_key(), "commands.data.block.modified");
        server.run("data get block 0 -60 0 AuditFlag");
        assert_eq!(server.only_key(), "arguments.nbtpath.nothing_found");
        // A known field survives the round trip.
        server.run("data merge block 0 -60 0 {CustomName:\"Box\"}");
        server.chats();
        server.run("data get block 0 -60 0 CustomName");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "\"Box\"");
    }

    /// Paper's own block entity keys survive `/data`: the persistent data container every
    /// type keeps, and the keys Paper's patched loaders read and write again.
    #[test]
    fn paper_block_entity_keys_survive_data_round_trips() {
        let mut server = server();
        for (pos, block) in [
            ("0 -60 0", "chest"),
            ("1 -60 0", "furnace"),
            ("2 -60 0", "campfire"),
            ("3 -60 0", "beehive"),
            ("4 -60 0", "beacon"),
        ] {
            server.run(&format!("setblock {pos} {block}"));
        }
        server.chats();
        for command in [
            "data merge block 0 -60 0 {PublicBukkitValues:{\"plugin:key\":1}}",
            "data merge block 1 -60 0 {Paper.CookSpeedMultiplier:2.0d}",
            "data merge block 2 -60 0 {Paper.StopCooking:[B;1b,0b,1b,0b]}",
            "data merge block 3 -60 0 {Bukkit.MaxEntities:5}",
            "data merge block 4 -60 0 {Paper.Range:12.0d}",
        ] {
            server.run(command);
            assert_eq!(
                server.only_key(),
                "commands.data.block.modified",
                "{command}"
            );
        }
        for (pos, path, expected) in [
            ("0 -60 0", "PublicBukkitValues.\"plugin:key\"", "1"),
            ("1 -60 0", "\"Paper.CookSpeedMultiplier\"", "2.0d"),
            ("2 -60 0", "\"Paper.StopCooking\"", "[B; 1b, 0b, 1b, 0b]"),
            ("3 -60 0", "\"Bukkit.MaxEntities\"", "5"),
            ("4 -60 0", "\"Paper.Range\"", "12.0d"),
        ] {
            server.run(&format!("data get block {pos} {path}"));
            assert_eq!(args(&server.chats()[0]).last().unwrap(), expected, "{path}");
        }
        // modify, execute store and remove go through the same accessor.
        server.run("data modify block 1 -60 0 \"Paper.CookSpeedMultiplier\" set value 3.0d");
        server.chats();
        server.run("data get block 1 -60 0 \"Paper.CookSpeedMultiplier\"");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "3.0d");
        server.run(
            "execute store result block 1 -60 0 \"Paper.CookSpeedMultiplier\" double 1 run \
             data get block 3 -60 0 \"Bukkit.MaxEntities\"",
        );
        server.chats();
        server.run("data get block 1 -60 0 \"Paper.CookSpeedMultiplier\"");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "5.0d");
        server.run("data remove block 3 -60 0 \"Bukkit.MaxEntities\"");
        server.chats();
        server.run("data get block 3 -60 0 \"Bukkit.MaxEntities\"");
        // The save writes the default back.
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "3");
    }

    /// A failed `set` on a typed array reports no change and is not written back: the block
    /// entity keeps its array, and so does the command storage. The storage is Plank's
    /// choice: the official server mutates its live compound before the failure is reported.
    #[test]
    fn setting_a_typed_array_to_a_non_number_changes_nothing() {
        let mut server = server();
        server.run("data merge storage test:bad {a:[I;3,9]}");
        server.run("setblock 0 -60 0 end_gateway");
        server.run("data merge block 0 -60 0 {exit_portal:[I;1,2,3]}");
        server.chats();
        server.run("data modify storage test:bad a[] set value \"x\"");
        assert_eq!(server.only_key(), "commands.data.merge.failed");
        server.run("data get storage test:bad a");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "[I; 3, 9]");
        server.run("data modify block 0 -60 0 exit_portal[] set value \"x\"");
        assert_eq!(server.only_key(), "commands.data.merge.failed");
        server.run("data get block 0 -60 0 exit_portal");
        assert_eq!(args(&server.chats()[0]).last().unwrap(), "[I; 1, 2, 3]");
    }

    #[test]
    fn entity_data_reads_and_rejects_players() {
        let mut server = server();
        server.run("summon minecraft:pig 0 -60 0");
        assert_eq!(server.only_key(), "commands.summon.success");
        server.run("data get entity @e[type=pig,limit=1] Health");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.data.entity.query");
        // Writing a player's data is refused.
        server.run("data merge entity Alex {foo:1}");
        assert_eq!(server.only_key(), "commands.data.entity.invalid");
    }

    /// A merged `DragonPhase` ends the old phase as `readAdditionalSaveData`'s `setPhase`
    /// does: the sitting flaming phase's breath cloud is discarded.
    #[test]
    fn dragon_phase_merge_discards_the_breath_cloud() {
        use plank_game::entity::mob::kinds::ender_dragon::{phases::DragonPhase, record};
        use plank_game::world::BlockWorld;

        let mut server = server();
        server.run("summon minecraft:ender_dragon 0 -60 0");
        assert_eq!(server.only_key(), "commands.summon.success");
        server.run("summon minecraft:area_effect_cloud 0 -60 0");
        server.chats();
        let (dragon, cloud) = {
            let mut world = server.state.level_blocks();
            let mut dragon = None;
            let mut cloud = None;
            for entity in world.context_ref().entities.iter() {
                match &entity.kind {
                    plank_game::entity::EntityKind::Mob(mob)
                        if matches!(
                            mob.species,
                            plank_game::entity::mob::species::Species::EnderDragon(_)
                        ) =>
                    {
                        dragon = Some(entity.base.id);
                    }
                    plank_game::entity::EntityKind::AreaEffectCloud(_) => {
                        cloud = Some(entity.base.id);
                    }
                    _ => {}
                }
            }
            let (dragon, cloud) = (dragon.expect("a dragon"), cloud.expect("a cloud"));
            record::set_phase(&mut world, dragon, DragonPhase::SittingFlaming);
            record::of_mut(&mut world, dragon)
                .unwrap()
                .phases
                .flaming
                .flame = Some(cloud);
            (dragon, cloud)
        };
        server.run("data merge entity @e[type=minecraft:ender_dragon,limit=1] {DragonPhase:9}");
        assert_eq!(server.only_key(), "commands.data.entity.modified");
        let world = server.state.level_blocks();
        assert!(
            world.context_ref().entities.get(cloud).is_none(),
            "the old phase's breath cloud is discarded"
        );
        assert_eq!(
            record::of(&world, dragon).unwrap().phase(),
            DragonPhase::Dying
        );
    }

    /// `/data merge` reads the merged document through `Entity.load` on the SAME entity, so
    /// runtime-only state that load never reads stays: the dragon's nearest crystal and an
    /// ordinary mob's aggressive flag survive a merge.
    #[test]
    fn entity_merge_keeps_runtime_only_state() {
        use plank_game::entity::EntityKind;
        use plank_game::entity::mob::kinds::ender_dragon::record;
        use plank_game::entity::mob::species::Species;
        use plank_game::world::BlockWorld;

        let mut server = server();
        server.run("summon minecraft:ender_dragon 0 -60 0");
        assert_eq!(server.only_key(), "commands.summon.success");
        server.run("summon minecraft:pig 0 -60 0");
        assert_eq!(server.only_key(), "commands.summon.success");
        let (dragon, pig) = {
            let mut world = server.state.level_blocks();
            let mut dragon = None;
            let mut pig = None;
            for entity in world.context_ref().entities.iter() {
                let EntityKind::Mob(mob) = &entity.kind else {
                    continue;
                };
                match &mob.species {
                    Species::EnderDragon(_) => dragon = Some(entity.base.id),
                    Species::Pig(_) => pig = Some(entity.base.id),
                    _ => {}
                }
            }
            let (dragon, pig) = (dragon.expect("a dragon"), pig.expect("a pig"));
            // The dragon's crystal link and the pig's aggressive flag are runtime state:
            // neither is written to an entity file.
            record::of_mut(&mut world, dragon)
                .expect("the dragon")
                .nearest_crystal = Some(7);
            let pig_record = world.context().entities.get_mut(pig).expect("the pig");
            let EntityKind::Mob(mob) = &mut pig_record.kind else {
                panic!("the pig is a mob");
            };
            mob.mob.aggressive = true;
            (dragon, pig)
        };
        server.run("data merge entity @e[type=minecraft:ender_dragon,limit=1] {Health:100.0f}");
        assert_eq!(server.only_key(), "commands.data.entity.modified");
        server.run("data merge entity @e[type=minecraft:pig,limit=1] {Health:5.0f}");
        assert_eq!(server.only_key(), "commands.data.entity.modified");
        let health = |world: &dyn BlockWorld, id: i32| {
            world
                .context_ref()
                .entities
                .get(id)
                .and_then(plank_game::entity::nbt::encode)
                .and_then(|data| data.float("Health"))
        };
        let world = server.state.level_blocks();
        assert_eq!(
            record::of(&world, dragon)
                .expect("the dragon")
                .nearest_crystal,
            Some(7),
            "the dragon keeps its nearest crystal"
        );
        assert_eq!(
            health(&world, dragon),
            Some(100.0),
            "the merged Health was read"
        );
        let pig_record = world.context_ref().entities.get(pig).expect("the pig");
        let EntityKind::Mob(pig_mob) = &pig_record.kind else {
            panic!("the pig is a mob");
        };
        assert!(pig_mob.mob.aggressive, "the pig keeps its aggressive flag");
        assert_eq!(pig_mob.living.health, 5.0, "the merged Health was read");
    }

    /// A synched value merged back to its default is sent to the clients that saw the other
    /// one.
    #[test]
    fn a_value_merged_back_to_its_default_is_sent() {
        use plank_protocol::packets::play::entity::entity_data_serializer as serializer;
        use plank_protocol::packets::play::{EntityDataValue, SetEntityData};

        use super::super::kill::tests::{clear, decoded, tick};

        let sent = |server: &super::super::setblock::test_support::Server| {
            let values: Vec<EntityDataValue> = decoded::<SetEntityData>(&server.alex)
                .into_iter()
                .flat_map(|packet| packet.items)
                .map(|item| item.value)
                .collect();
            clear(&server.alex);
            values
        };
        let mut server = server();
        // The shulker's two faces need a block under and above it.
        server.run("setblock 6 -61 2 minecraft:stone");
        server.run("setblock 6 -59 2 minecraft:stone");
        server.chats();
        let mut failures = Vec::new();
        for (kind, x, nbt, merge, expected) in [
            (
                "enderman",
                2,
                "carriedBlockState:\"minecraft:stone\"",
                "{carriedBlockState:\"minecraft:air\"}",
                EntityDataValue::OptionalBlockState(None),
            ),
            (
                "armadillo",
                2,
                "state:\"scared\"",
                "{state:\"idle\"}",
                EntityDataValue::Enum {
                    serializer: serializer::ARMADILLO_STATE,
                    id: 0,
                },
            ),
            (
                "shulker",
                6,
                "AttachFace:1b",
                "{AttachFace:0b}",
                EntityDataValue::Direction(0),
            ),
            (
                "copper_golem",
                2,
                "weather_state:\"exposed\"",
                "{weather_state:\"unaffected\"}",
                EntityDataValue::Enum {
                    serializer: serializer::WEATHERING_COPPER_STATE,
                    id: 0,
                },
            ),
        ] {
            clear(&server.alex);
            server.run(&format!(
                "summon minecraft:{kind} {x} -60 2 {{NoAI:1b,{nbt}}}"
            ));
            assert_eq!(server.only_key(), "commands.summon.success", "{kind}");
            for _ in 0..4 {
                tick(&mut server);
            }
            let paired = sent(&server);
            server.run(&format!(
                "data merge entity @e[type=minecraft:{kind},limit=1] {merge}"
            ));
            let chats = server.chats();
            for _ in 0..4 {
                tick(&mut server);
            }
            let after = sent(&server);
            if paired.contains(&expected) || !after.contains(&expected) {
                failures.push(format!("{kind}: {paired:?}\n  {after:?}\n  {chats:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// An armor stand's pose is ordinary entity data: `/data merge` changes it and `/data get`
    /// reads it back.
    #[test]
    fn armor_stand_pose_merges_and_reads_back() {
        let mut server = server();
        server.run("summon minecraft:armor_stand 0 -60 0");
        assert_eq!(server.only_key(), "commands.summon.success");
        server.run("data merge entity @e[type=armor_stand,limit=1] {Pose:{Head:[10f,20f,30f]}}");
        assert_eq!(server.only_key(), "commands.data.entity.modified");
        server.run("data get entity @e[type=armor_stand,limit=1] Pose.Head");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.data.entity.query");
        assert_eq!(args(&chats[0]).last().unwrap(), "[10.0f, 20.0f, 30.0f]");
    }

    /// `/data` reads a new document through `Entity.load` in both versions: a missing or
    /// unreadable field gets its load default, never the value it had before. An item whose
    /// `Item` cannot be read (a name only 26.4 has, in 26.3) is read as the empty stack, and
    /// the item entity discards itself as vanilla's `ItemEntity.readAdditionalSaveData` does.
    #[test]
    fn entity_data_reads_the_new_document_like_entity_load() {
        use plank_game::entity::EntityKind;
        use plank_game::world::BlockWorld;
        use plank_types::Vec3;

        let items = |state: &mut crate::game::ServerState| -> Vec<(String, Vec3)> {
            let world = state.level_blocks();
            world
                .context_ref()
                .entities
                .iter()
                .filter_map(|entity| {
                    let EntityKind::Item(item) = &entity.kind else {
                        return None;
                    };
                    Some((item.stack().item().name().to_owned(), entity.base.pos))
                })
                .collect()
        };
        let mut server = server();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            server.run(
                "summon minecraft:item 5 -60 5 {Item:{id:\"minecraft:stone\",count:1},Age:0s}",
            );
            assert_eq!(server.only_key(), "commands.summon.success");
            let summoned = items(&mut server.state);
            assert_eq!(summoned.len(), 1);
            assert_eq!(summoned[0].0, "minecraft:stone");
            server.run(
                "data merge entity @e[type=minecraft:item,limit=1] {Item:{id:\"minecraft:ice_ball\",count:1},Age:7s}",
            );
            assert_eq!(server.only_key(), "commands.data.entity.modified");
            assert!(
                items(&mut server.state).is_empty(),
                "an unreadable Item is the empty stack and the item entity is discarded"
            );
            // A missing Item is the same empty stack: /data remove discards it too.
            server.run(
                "summon minecraft:item 5 -60 5 {Item:{id:\"minecraft:stone\",count:1},Age:0s}",
            );
            assert_eq!(server.only_key(), "commands.summon.success");
            server.run("data remove entity @e[type=minecraft:item,limit=1] Item");
            assert_eq!(server.only_key(), "commands.data.entity.modified");
            assert!(items(&mut server.state).is_empty());
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run(
                "summon minecraft:item 5 -60 5 {Item:{id:\"minecraft:stone\",count:1},Age:0s}",
            );
            assert_eq!(server.only_key(), "commands.summon.success");
            server.run(
                "data merge entity @e[type=minecraft:item,limit=1] {Item:{id:\"minecraft:ice_ball\",count:1},Age:7s}",
            );
            assert_eq!(server.only_key(), "commands.data.entity.modified");
            let after = items(&mut server.state);
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].0, "minecraft:ice_ball");
            server.run("data remove entity @e[type=minecraft:item,limit=1] Item");
            assert_eq!(server.only_key(), "commands.data.entity.modified");
            assert!(items(&mut server.state).is_empty());
        });
    }

    /// A missing or unreadable `Pos` is `Entity.load`'s `Vec3.ZERO`, not the old position, in
    /// both versions.
    #[test]
    fn entity_data_missing_or_unreadable_pos_is_zero() {
        use plank_game::entity::EntityKind;
        use plank_game::world::BlockWorld;
        use plank_types::Vec3;

        let orb_pos = |state: &mut crate::game::ServerState| -> Option<Vec3> {
            let world = state.level_blocks();
            world.context_ref().entities.iter().find_map(|entity| {
                let EntityKind::ExperienceOrb(_) = &entity.kind else {
                    return None;
                };
                Some(entity.base.pos)
            })
        };
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("summon minecraft:experience_orb 5 -55 7 {Value:3,Age:0s,Health:5s}");
                assert_eq!(server.only_key(), "commands.summon.success");
                server.run("data remove entity @e[type=minecraft:experience_orb,limit=1] Pos");
                assert_eq!(server.only_key(), "commands.data.entity.modified");
                assert_eq!(
                    orb_pos(&mut server.state),
                    Some(Vec3::new(0.0, 0.0, 0.0)),
                    "{version}: a missing Pos is zero"
                );
                server.run("summon minecraft:experience_orb 5 -55 7 {Value:3,Age:0s,Health:5s}");
                assert_eq!(server.only_key(), "commands.summon.success");
                server.run(
                    "data merge entity @e[type=minecraft:experience_orb,limit=1] {Pos:\"bad\"}",
                );
                assert_eq!(server.only_key(), "commands.data.entity.modified");
                assert_eq!(
                    orb_pos(&mut server.state),
                    Some(Vec3::new(0.0, 0.0, 0.0)),
                    "{version}: an unreadable Pos is zero"
                );
            });
        }
    }

    /// A field that is removed or unreadable takes its plain load default (a falling block's
    /// `Time` is 0), not the value from before, in both versions.
    #[test]
    fn entity_data_missing_field_gets_its_default() {
        use plank_game::entity::EntityKind;
        use plank_game::world::BlockWorld;

        let falling_time = |state: &mut crate::game::ServerState| -> Option<i32> {
            let world = state.level_blocks();
            world.context_ref().entities.iter().find_map(|entity| {
                let EntityKind::FallingBlock(falling) = &entity.kind else {
                    return None;
                };
                Some(falling.time)
            })
        };
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run(
                    "summon minecraft:falling_block 0 -60 0 {BlockState:\"minecraft:sand\",Time:17,DropItem:1b}",
                );
                assert_eq!(server.only_key(), "commands.summon.success");
                assert_eq!(falling_time(&mut server.state), Some(17), "{version}");
                server.run("data merge entity @e[type=minecraft:falling_block,limit=1] {Time:42}");
                assert_eq!(server.only_key(), "commands.data.entity.modified");
                assert_eq!(falling_time(&mut server.state), Some(42), "{version}");
                server.run("data remove entity @e[type=minecraft:falling_block,limit=1] Time");
                assert_eq!(server.only_key(), "commands.data.entity.modified");
                assert_eq!(
                    falling_time(&mut server.state),
                    Some(0),
                    "{version}: a missing Time is the load default 0"
                );
                server.run(
                    "data merge entity @e[type=minecraft:falling_block,limit=1] {Time:\"oops\"}",
                );
                assert_eq!(server.only_key(), "commands.data.entity.modified");
                assert_eq!(
                    falling_time(&mut server.state),
                    Some(0),
                    "{version}: an unreadable Time behaves like a missing one"
                );
            });
        }
    }

    /// `/data merge` and `/data modify` on a block entity keep the running version's gate:
    /// a 26.3 container locks the 26.4-only stack (its client view is empty) and 26.4 reads
    /// it; a storage value is plain NBT and keeps its name in both versions.
    #[test]
    fn block_and_storage_data_names_follow_the_running_version() {
        use plank_game::container::block_entity::ContainerContents;
        use plank_game::world::BlockWorld;

        let mut server = server();
        server.run("setblock 0 -60 0 chest");
        server.chats();
        server
            .run("data merge block 0 -60 0 {Items:[{Slot:0b,id:\"minecraft:ice_ball\",count:1}]}");
        assert_eq!(server.only_key(), "commands.data.block.modified");
        let merged = {
            let world = server.state.level_blocks();
            world
                .block_entity(plank_types::BlockPos::new(0, -60, 0))
                .unwrap()
                .nbt
                .clone()
        };
        server.run("setblock 1 -60 0 chest");
        server.chats();
        server.run(
            "data modify block 1 -60 0 Items set value [{Slot:0b,id:\"minecraft:ice_ball\",count:1}]",
        );
        assert_eq!(server.only_key(), "commands.data.block.modified");
        let modified = {
            let world = server.state.level_blocks();
            world
                .block_entity(plank_types::BlockPos::new(1, -60, 0))
                .unwrap()
                .nbt
                .clone()
        };
        for nbt in [&merged, &modified] {
            plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
                let (contents, locked) = ContainerContents::decode(nbt, 27);
                assert_eq!(locked, 1);
                assert!(contents.slots()[0].is_locked());
                assert!(
                    contents.slots()[0].client_view().is_empty(),
                    "a 26.3 client is not shown a 26.4-only item"
                );
            });
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                let (contents, locked) = ContainerContents::decode(nbt, 27);
                assert_eq!(locked, 0);
                assert_eq!(
                    contents.slots()[0].stack().map(|s| s.item().name()),
                    Some("minecraft:ice_ball")
                );
            });
        }
        for (version, storage) in [
            (plank_data::GameVersion::V26_3, "test:names3"),
            (plank_data::GameVersion::V26_4, "test:names4"),
        ] {
            plank_data::game_data::with_version(version, || {
                server.run(&format!(
                    "data merge storage {storage} {{id:\"minecraft:ice_ball\"}}"
                ));
                assert_eq!(server.only_key(), "commands.data.storage.modified");
                server.run(&format!(
                    "data modify storage {storage} id set value \"minecraft:icicle\""
                ));
                assert_eq!(server.only_key(), "commands.data.storage.modified");
                server.run(&format!("data get storage {storage} id"));
                assert_eq!(
                    args(&server.chats()[0]).last().unwrap(),
                    "\"minecraft:icicle\""
                );
            });
        }
    }

    /// The three kinds of a `/data` accessor, as a target and as a source: the accessor's
    /// words and the path of the compound the cases work on.
    const TARGETS: [(&str, &str, &str); 3] = [
        ("block", "block 0 -60 0", BLOCK_ROOT),
        ("entity", "entity @e[tag=t,limit=1]", "data.d"),
        ("storage", "storage t:t", "d"),
    ];
    const SOURCES: [(&str, &str, &str); 3] = [
        ("block", "block 2 -60 0", BLOCK_ROOT),
        ("entity", "entity @e[tag=s,limit=1]", "data.d"),
        ("storage", "storage s:s", "d"),
    ];
    /// Where a chest keeps any compound through its typed round trip.
    const BLOCK_ROOT: &str = "Items[0].components.\"minecraft:custom_data\".d";
    const TARGET_DATA: &str = "{list:[1],num:1,strs:[\"a\"],obj:{a:1}}";
    const SOURCE_DATA: &str = "{num:7,str:\"hello world\",obj:{b:2}}";

    /// Two chests (target and source), two markers and a stone block without a block entity.
    fn data_places() -> super::super::setblock::test_support::Server {
        let mut server = server();
        for pos in ["0 -60 0", "2 -60 0"] {
            server.run(&format!(
                "setblock {pos} chest{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:1,\
                 components:{{\"minecraft:custom_data\":{{k:1}}}}}}]}}"
            ));
        }
        server.run("setblock 4 -60 0 stone");
        for tag in ["t", "s"] {
            server.run(&format!(
                "summon minecraft:marker 0 -60 0 {{Tags:[\"{tag}\"],data:{{k:1}}}}"
            ));
        }
        for (_, spec, root) in SOURCES {
            server.run(&format!(
                "data modify {spec} {root} set value {SOURCE_DATA}"
            ));
        }
        server.chats();
        server
    }

    /// The answer of one command: its translation key and last argument.
    fn answer(
        server: &mut super::super::setblock::test_support::Server,
        command: &str,
    ) -> (String, String) {
        server.run(command);
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{command}: {chats:?}");
        (key(&chats[0]), args(&chats[0]).pop().unwrap_or_default())
    }

    /// Every pair of target and source kind, with every operation, from a path, a string and
    /// the whole source, in both versions.
    #[test]
    fn modify_copies_between_every_pair_of_kinds() {
        // (operation, source form, source path, target path, value read)
        let cases: [(&str, &str, &str, &str, &str); 14] = [
            ("set", "from", ".num", ".num", "7"),
            ("append", "from", ".num", ".list", "[1, 7]"),
            ("prepend", "from", ".num", ".list", "[7, 1]"),
            ("insert 1", "from", ".num", ".list", "[1, 7]"),
            // The keys print in the order of Paper's compound map.
            ("merge", "from", ".obj", ".obj", "{b: 2, a: 1}"),
            ("set", "string", ".str", ".num", "\"hello world\""),
            ("set", "string", ".str 6", ".num", "\"world\""),
            ("set", "string", ".str -5 -3", ".num", "\"wo\""),
            ("set", "string", ".str 0 5", ".num", "\"hello\""),
            ("set", "string", ".num", ".num", "\"7\""),
            ("append", "string", ".num", ".strs", "[\"a\", \"7\"]"),
            ("prepend", "string", ".num", ".strs", "[\"7\", \"a\"]"),
            ("insert 1", "string", ".num", ".strs", "[\"a\", \"7\"]"),
            ("set", "from", "", ".w", "7"),
        ];
        let mut failures = Vec::new();
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = data_places();
                for (target_kind, target, target_root) in TARGETS {
                    let modified = format!("commands.data.{target_kind}.modified");
                    for (_, source, source_root) in SOURCES {
                        for (op, form, from, to, expected) in cases {
                            server.run(&format!(
                                "data modify {target} {target_root} set value {TARGET_DATA}"
                            ));
                            server.chats();
                            // The whole source has no path; `.w` then holds the document.
                            let (from, read) = if from.is_empty() {
                                (String::new(), format!("{to}.{source_root}.num"))
                            } else {
                                (format!(" {source_root}{from}"), to.to_owned())
                            };
                            let command = format!(
                                "data modify {target} {target_root}{to} {op} {form} \
                                 {source}{from}"
                            );
                            let (got, _) = answer(&mut server, &command);
                            if got != modified {
                                failures.push(format!("{version} {command}: {got}"));
                                continue;
                            }
                            let get = format!("data get {target} {target_root}{read}");
                            let (_, value) = answer(&mut server, &get);
                            if value != expected {
                                failures.push(format!("{version} {command}: {value}"));
                            }
                        }
                        // The whole source is a compound, which `string` refuses.
                        for (command, expected) in [
                            (
                                format!(
                                    "data modify {target} {target_root}.num set string {source}"
                                ),
                                "commands.data.modify.expected_value",
                            ),
                            (
                                format!(
                                    "data modify {target} {target_root}.obj merge string \
                                     {source} {source_root}.str"
                                ),
                                "commands.data.modify.expected_object",
                            ),
                        ] {
                            let (got, _) = answer(&mut server, &command);
                            if got != expected {
                                failures.push(format!("{version} {command}: {got}"));
                            }
                        }
                    }
                }
            });
        }
        assert!(
            failures.is_empty(),
            "{} failures:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// The source is read before the target (it is an argument of the official
    /// `manipulateData`), each with the errors of its own kind.
    #[test]
    fn modify_errors_come_source_first() {
        let mut server = data_places();
        for (command, expected) in [
            (
                "data modify block 4 -60 0 x set from block 10000 -60 0",
                "argument.pos.unloaded",
            ),
            (
                "data modify block 10000 -60 0 x set from block 4 -60 0",
                "commands.data.block.invalid",
            ),
            (
                "data modify block 4 -60 0 x set from storage s:s d.nope",
                "arguments.nbtpath.nothing_found",
            ),
            (
                "data modify block 4 -60 0 x set from storage s:s d.num",
                "commands.data.block.invalid",
            ),
            (
                "data modify entity @e[tag=none,limit=1] x set from storage s:s d.nope",
                "arguments.nbtpath.nothing_found",
            ),
            (
                "data modify entity @e[tag=none,limit=1] x set from storage s:s d.num",
                "argument.entity.notfound.entity",
            ),
            (
                "data modify storage t:t x set from entity @e[tag=none,limit=1]",
                "argument.entity.notfound.entity",
            ),
            (
                "data modify storage t:t x set string block 2 -60 0 Items[0].count 5",
                "commands.data.modify.invalid_substring",
            ),
            (
                "data modify storage t:t x set string entity @e[tag=s,limit=1] data.d.obj",
                "commands.data.modify.expected_value",
            ),
            (
                "data modify entity Alex x set from storage s:s d.num",
                "commands.data.entity.invalid",
            ),
            (
                "data modify storage s:s d.num append from block 2 -60 0 Items[0].count",
                "commands.data.modify.expected_list",
            ),
            (
                "data modify storage s:s d.list insert 9 from entity @e[tag=s,limit=1] data.d.num",
                "commands.data.modify.invalid_index",
            ),
            (
                "data modify storage s:s d.num set from entity @e[tag=s,limit=1] data.d.num",
                "commands.data.merge.failed",
            ),
            (
                "data modify storage t:t x set from entity Alex Health",
                "commands.data.storage.modified",
            ),
        ] {
            assert_eq!(answer(&mut server, command).0, expected, "{command}");
        }
    }

    /// `getModifiedSuccess` is built after the data is written: it names the entity as it is
    /// then.
    #[test]
    fn modified_answer_names_the_entity_after_the_write() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let mut server = data_places();
        for command in [
            "data merge entity @e[tag=t,limit=1] {CustomName:\"Bob\"}",
            "data modify entity @e[tag=t,limit=1] CustomName set value \"Carl\"",
            "data remove entity @e[tag=t,limit=1] CustomName",
        ] {
            let (got, name) = answer(&mut server, command);
            assert_eq!(got, "commands.data.entity.modified", "{command}");
            let expected = match command.split(' ').nth(1) {
                Some("merge") => "Bob",
                Some("modify") => "Carl",
                _ => "Marker",
            };
            assert_eq!(name, expected, "{command}");
        }
    }

    #[test]
    fn storage_ids_are_identifiers() {
        let mut server = server();
        server.run("data get storage a:b:c");
        assert_eq!(server.only_key(), "argument.id.invalid");
        let id = Identifier::parse("minecraft:test").unwrap();
        assert_eq!(id.to_string(), "minecraft:test");
    }

    /// `/data get entity <player>` builds the document from the stored file plus the live
    /// state; `Tags` comes from the live set (`Entity.saveWithoutId`), never from the file.
    #[test]
    fn a_player_document_builds_tags_from_the_live_set() {
        use std::sync::Arc;

        use plank_ports::{LevelId, PlayerData, PlayerLoadResult, StoredPlayer};

        use crate::game::commands::builtin::setblock::test_support::join;
        use crate::game::tests::levels::{run, state_with_levels, three_levels};

        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        let mut raw = plank_nbt::Compound::new();
        raw.insert(
            "Tags",
            plank_nbt::Tag::List(vec![plank_nbt::Tag::String("stale".to_owned())]),
        );
        storage.script_player(
            plank_types::GameProfile::offline("Alex").id,
            PlayerLoadResult::Loaded(Box::new(PlayerData {
                stored: StoredPlayer::default(),
                raw: Arc::new(raw),
            })),
        );
        let _alex = join(&mut state, &storage, &channel, 1, "Alex");
        run(&mut state, &storage, &channel, 8);
        assert_eq!(state.players[&1].tags(), ["stale"]);

        // The live set changes after the join: the file's old list must not come back.
        state.players.get_mut(&1).unwrap().tags_mut().clear();
        let data = player_data(&mut state, 1);
        assert_eq!(data.list("Tags"), None, "an empty set writes no key");
        state
            .players
            .get_mut(&1)
            .unwrap()
            .tags_mut()
            .extend(["fresh".to_owned()]);
        let data = player_data(&mut state, 1);
        assert_eq!(
            data.list("Tags"),
            Some(&[plank_nbt::Tag::String("fresh".to_owned())][..])
        );
    }
}
