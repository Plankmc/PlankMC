//! `/forceload` (level 2; vanilla `ForceLoadCommand`): keeps chunks of a level loaded and
//! ticking through `forced` chunk tickets, which are saved with the level.
//!
//! * `add <from> [to]` / `remove <from> [to]`: the chunks of the block rectangle (chunk
//!   coordinates of its corners), at most 256. The corners must lie within ±30,000,000
//!   (`argument.pos.outofworld`). Every chunk whose ticket changed is counted: none →
//!   `commands.forceload.added.failure` / `.removed.failure`; one → `added.single` /
//!   `removed.single` (chunk, dimension); more → `added.multiple` / `removed.multiple` (count,
//!   dimension, the rectangle's first and last chunk). The result is the number changed.
//! * `remove all`: removes every forced ticket of the level, `commands.forceload.removed.all`
//!   (dimension), result 0.
//! * `query [pos]`: the level's forced chunks (`list.single` / `list.multiple`, or the red
//!   `added.none` for none; the chunks listed in ascending packed-key order as `[x, z]`,
//!   `", "` separated) or whether the chunk of `pos` is forced (`query.success`, else the
//!   `query.failure` error), source only.
//!
//! The level is the source's level; its forced chunks keep it active, load, and tick.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, ChunkPos, TextComponent};

use crate::game::commands::arguments::{BlockPosArgument, ColumnPosArgument, Coordinates};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, CommandResult, CommandSource, Context, Exec,
    command_error_key, command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;
/// Vanilla's `MAX_CHUNK_LIMIT`.
const MAX_CHUNK_LIMIT: i64 = 256;
/// The block bounds of a level's columns (`isInSpawnableBounds`).
const WORLD_LIMIT: i32 = 30_000_000;

pub(super) fn register(registry: &mut CommandRegistry) {
    let add = literal("add").then(
        argument("from", ColumnPosArgument)
            .runs(registry, |context, exec| change(context, exec, true))
            .then(
                argument("to", ColumnPosArgument)
                    .runs(registry, |context, exec| change(context, exec, true)),
            ),
    );
    let remove = literal("remove")
        .then(
            argument("from", ColumnPosArgument)
                .runs(registry, |context, exec| change(context, exec, false))
                .then(
                    argument("to", ColumnPosArgument)
                        .runs(registry, |context, exec| change(context, exec, false)),
                ),
        )
        .then(literal("all").runs(registry, |_, exec| Ok(remove_all(exec))));
    let query = literal("query")
        .runs(registry, |_, exec| Ok(list(exec)))
        .then(argument("pos", ColumnPosArgument).runs(registry, query_one));
    registry.register(
        literal("forceload")
            .requires(Requirement::Level(LEVEL))
            .then(add)
            .then(remove)
            .then(query),
    );
}

/// The dimension id of the source's level as text.
fn dimension_text(source: &CommandSource) -> TextComponent {
    TextComponent::text(source.level.name().unwrap_or("minecraft:overworld"))
}

/// A column position argument resolved to its block position (the source's coordinates for
/// `~` and `^`).
fn column(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<BlockPos, CommandSyntaxError> {
    let source = context.source().clone();
    let world = StateWorld::new(exec.state());
    Ok(context
        .argument::<Coordinates>(name)?
        .block_pos(&source, &world))
}

/// `changeForceLoad`: adds or removes the forced tickets of a rectangle.
fn change(context: &Context, exec: &mut Exec<'_>, add: bool) -> CommandOutcome {
    let source = exec.source().clone();
    let from = column(context, exec, "from")?;
    let to = column(context, exec, "to").unwrap_or(from);
    let (min_x, max_x) = (from.x.min(to.x), from.x.max(to.x));
    let (min_z, max_z) = (from.z.min(to.z), from.z.max(to.z));
    if min_x < -WORLD_LIMIT || min_z < -WORLD_LIMIT || max_x >= WORLD_LIMIT || max_z >= WORLD_LIMIT
    {
        return Err(BlockPosArgument::out_of_world());
    }
    let (min_chunk_x, min_chunk_z) = (min_x >> 4, min_z >> 4);
    let (max_chunk_x, max_chunk_z) = (max_x >> 4, max_z >> 4);
    let count = i64::from(max_chunk_x - min_chunk_x + 1) * i64::from(max_chunk_z - min_chunk_z + 1);
    if count > MAX_CHUNK_LIMIT {
        return Err(command_error_key_with(
            "commands.forceload.toobig",
            vec![
                TranslationArg::Int(i32::try_from(MAX_CHUNK_LIMIT).unwrap_or(i32::MAX)),
                TranslationArg::Int(i32::try_from(count).unwrap_or(i32::MAX)),
            ],
        ));
    }
    let level = source.level;
    let now = exec.state().tick_count;
    let mut changed = Vec::new();
    let Some(world) = exec.state().level_world_mut(level) else {
        return Ok(0.into());
    };
    for x in min_chunk_x..=max_chunk_x {
        for z in min_chunk_z..=max_chunk_z {
            let pos = ChunkPos::new(x, z);
            if world.chunks.set_chunk_forced(pos, add, now) {
                changed.push(pos);
            }
        }
    }
    let Some(last) = changed.last().copied() else {
        return Err(command_error_key(
            if add {
                "commands.forceload.added.failure"
            } else {
                "commands.forceload.removed.failure"
            },
            Vec::new(),
        ));
    };
    let dimension = dimension_text(&source);
    let message = if changed.len() == 1 {
        TextComponent::translatable_with(
            if add {
                "commands.forceload.added.single"
            } else {
                "commands.forceload.removed.single"
            },
            vec![
                TextComponent::text(last.to_string()).into(),
                dimension.into(),
            ],
        )
    } else {
        TextComponent::translatable_with(
            if add {
                "commands.forceload.added.multiple"
            } else {
                "commands.forceload.removed.multiple"
            },
            vec![
                TranslationArg::Int(i32::try_from(changed.len()).unwrap_or(i32::MAX)),
                dimension.into(),
                TextComponent::text(ChunkPos::new(min_chunk_x, min_chunk_z).to_string()).into(),
                TextComponent::text(ChunkPos::new(max_chunk_x, max_chunk_z).to_string()).into(),
            ],
        )
    };
    exec.success(message, true);
    Ok(i32::try_from(changed.len()).unwrap_or(i32::MAX).into())
}

/// `removeAll`: drops every forced ticket of the level.
fn remove_all(exec: &mut Exec<'_>) -> CommandResult {
    let level = exec.source().level;
    let now = exec.state().tick_count;
    let forced = exec
        .state()
        .level_world(level)
        .map_or_else(Vec::new, |world| world.chunks.stored_forced_chunks());
    if let Some(world) = exec.state().level_world_mut(level) {
        for pos in forced {
            world.chunks.set_chunk_forced(pos, false, now);
        }
    }
    let dimension = dimension_text(exec.source());
    exec.success(
        TextComponent::translatable("commands.forceload.removed.all", vec![dimension]),
        true,
    );
    0.into()
}

/// `listForceLoad`: the level's forced chunks.
fn list(exec: &mut Exec<'_>) -> CommandResult {
    let level = exec.source().level;
    let dimension = dimension_text(exec.source());
    let forced = exec
        .state()
        .level_world(level)
        .map_or_else(Vec::new, |world| world.chunks.stored_forced_chunks());
    if forced.is_empty() {
        exec.failure(TextComponent::translatable(
            "commands.forceload.added.none",
            vec![dimension],
        ));
        return 0.into();
    }
    let count = forced.len();
    let list = forced
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let message = if count == 1 {
        TextComponent::translatable(
            "commands.forceload.list.single",
            vec![dimension, TextComponent::text(list)],
        )
    } else {
        TextComponent::translatable_with(
            "commands.forceload.list.multiple",
            vec![
                TranslationArg::Int(i32::try_from(count).unwrap_or(i32::MAX)),
                dimension.into(),
                TextComponent::text(list).into(),
            ],
        )
    };
    exec.success(message, false);
    i32::try_from(count).unwrap_or(i32::MAX).into()
}

/// `queryForceLoad`: whether the chunk of a column is forced.
fn query_one(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let source = exec.source().clone();
    let pos = column(context, exec, "pos")?;
    let chunk = ChunkPos::new(pos.x >> 4, pos.z >> 4);
    let dimension = dimension_text(&source);
    let forced = exec
        .state()
        .level_world(source.level)
        .is_some_and(|world| world.chunks.is_forced_chunk(chunk));
    if forced {
        exec.success(
            TextComponent::translatable(
                "commands.forceload.query.success",
                vec![TextComponent::text(chunk.to_string()), dimension],
            ),
            false,
        );
        Ok(1.into())
    } else {
        Err(command_error_key(
            "commands.forceload.query.failure",
            vec![TextComponent::text(chunk.to_string()), dimension],
        ))
    }
}
