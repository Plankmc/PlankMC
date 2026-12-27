//! `/clone <begin> <end> <destination> [replace|masked|filtered <filter>] [force|move|normal]
//! [strict]`, with vanilla's `from <dimension>` and `to <dimension>` forms (level 2; vanilla
//! `CloneCommands`).
//!
//! Both corners and the destination must be loaded (`argument.pos.unloaded`) and inside the
//! build height (`argument.pos.outofworld`). The volume is limited by the
//! `max_block_modifications` game rule (`commands.clone.toobig`: the limit, the volume). A
//! normal clone whose destination overlaps its source fails with `commands.clone.overlap`
//! (`force` and `move` may overlap). A destination in a debug world fails with
//! `commands.clone.failed`.
//!
//! Blocks are read x fastest, then y, then z. Only blocks the filter accepts are copied:
//! `replace` (all), `masked` (non-air) or `filtered <predicate>`. Block entities are written
//! after their blocks (their custom data merged into the destination block entity); `move`
//! clears the source region afterwards. Unless `strict`, the destination's neighbours are
//! told each block changed. The source region's scheduled block ticks are copied to the
//! destination with the blocks (`LevelTicks.copyAreaFrom`, sub-tick order shifted above the
//! copied set); fluid ticks are not, as in vanilla. The feedback is `commands.clone.success`
//! (count) broadcast to ops; no block copied is `commands.clone.failed`.
//!
//! Differences from vanilla: a block entity's components are kept as its NBT only.

use std::collections::VecDeque;

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::blocks::shelf;
use plank_game::world::flags::UpdateFlags;
use plank_game::world::{BlockWorld, update_neighbours_on_block_set};
use plank_nbt::Compound;
use plank_ports::LevelId;
use plank_types::BlockPos;
use plank_types::text::{TextComponent, TranslationArg};
use plank_world::ScheduledTick;

use super::setblock::place_flags;
use crate::game::commands::arguments::{
    BlockPosArgument, BlockPredicate, BlockPredicateArgument, Coordinates, DimensionArgument,
    DimensionId,
};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with, world_impl::StateWorld,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// The game rule limiting the region's volume.
const MAX_BLOCK_MODIFICATIONS: &str = "max_block_modifications";

/// Its default.
const DEFAULT_MAX_BLOCK_MODIFICATIONS: i32 = 32_768;

/// What the clone does with the source after copying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Force,
    Move,
}

impl Mode {
    /// `Mode.canOverlap`: `force` and `move` may write over their source.
    const fn can_overlap(self) -> bool {
        matches!(self, Self::Force | Self::Move)
    }
}

/// Which blocks are copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterKind {
    All,
    Air,
    Predicate,
}

/// A dimension of the command: the source's, or one named by a `dimension` argument.
#[derive(Debug, Clone, Copy)]
enum Dimension {
    Source,
    Named(&'static str),
}

impl Dimension {
    fn level(self, context: &Context, exec: &mut Exec<'_>) -> Result<LevelId, CommandSyntaxError> {
        match self {
            Self::Source => Ok(exec.source().level),
            Self::Named(name) => {
                let id = context.argument::<DimensionId>(name)?.clone();
                let state = exec.state();
                id.resolve(&StateWorld::new(state))
            }
        }
    }
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let plain = begin_end(registry, Dimension::Source);
    let from = begin_end(registry, Dimension::Named("sourceDimension"));
    let node = literal("clone")
        .requires(Requirement::Level(LEVEL))
        .then(plain)
        .then(literal("from").then(argument("sourceDimension", DimensionArgument).then(from)));
    registry.register(node);
}

/// `<begin> <end> <destination> [modes]`, and the `to <dimension>` alternative.
///
/// One tree: the plain destination is in the command source's level, the `to` branch names
/// its own. Two trees under one argument would merge, the later one's destination winning
/// even when no `to` was typed.
fn begin_end(registry: &mut CommandRegistry, from: Dimension) -> Builder {
    argument("begin", BlockPosArgument).then(
        argument("end", BlockPosArgument)
            .then(destination(registry, from, Dimension::Source))
            .then(
                literal("to").then(argument("targetDimension", DimensionArgument).then(
                    destination(registry, from, Dimension::Named("targetDimension")),
                )),
            ),
    )
}

/// The `destination` argument with every filter and mode (and `strict`).
fn destination(registry: &mut CommandRegistry, from: Dimension, to: Dimension) -> Builder {
    let strict_group = |registry: &mut CommandRegistry| {
        let node = literal("strict").runs(registry, move |context, exec| {
            clone(context, exec, from, to, FilterKind::All, Mode::Normal, true)
        });
        node.then(mode_group(
            registry,
            "replace",
            from,
            to,
            FilterKind::All,
            true,
        ))
        .then(mode_group(
            registry,
            "masked",
            from,
            to,
            FilterKind::Air,
            true,
        ))
        .then(literal("filtered").then(with_modes(
            registry,
            argument("filter", BlockPredicateArgument),
            from,
            to,
            FilterKind::Predicate,
            true,
        )))
    };
    let target = argument("destination", BlockPosArgument).runs(registry, move |context, exec| {
        clone(
            context,
            exec,
            from,
            to,
            FilterKind::All,
            Mode::Normal,
            false,
        )
    });
    target
        .then(mode_group(
            registry,
            "replace",
            from,
            to,
            FilterKind::All,
            false,
        ))
        .then(mode_group(
            registry,
            "masked",
            from,
            to,
            FilterKind::Air,
            false,
        ))
        .then(literal("filtered").then(with_modes(
            registry,
            argument("filter", BlockPredicateArgument),
            from,
            to,
            FilterKind::Predicate,
            false,
        )))
        .then(strict_group(registry))
}

/// A filter literal with its modes.
fn mode_group(
    registry: &mut CommandRegistry,
    name: &'static str,
    from: Dimension,
    to: Dimension,
    filter: FilterKind,
    strict: bool,
) -> Builder {
    with_modes(registry, literal(name), from, to, filter, strict)
}

/// `builder` gets the default executor and the `force`, `move` and `normal` children.
fn with_modes(
    registry: &mut CommandRegistry,
    builder: Builder,
    from: Dimension,
    to: Dimension,
    filter: FilterKind,
    strict: bool,
) -> Builder {
    let runner = move |mode: Mode| {
        move |context: &Context, exec: &mut Exec<'_>| {
            clone(context, exec, from, to, filter, mode, strict)
        }
    };
    builder
        .runs(registry, runner(Mode::Normal))
        .then(literal("force").runs(registry, runner(Mode::Force)))
        .then(literal("move").runs(registry, runner(Mode::Move)))
        .then(literal("normal").runs(registry, runner(Mode::Normal)))
}

/// A box of blocks, both corners inclusive (`BoundingBox.fromCorners`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Region {
    min: BlockPos,
    max: BlockPos,
}

impl Region {
    fn from_corners(a: BlockPos, b: BlockPos) -> Self {
        Self {
            min: BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
            max: BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
        }
    }

    fn volume(&self) -> i64 {
        let span = |min: i32, max: i32| i64::from(max) - i64::from(min) + 1;
        span(self.min.x, self.max.x) * span(self.min.y, self.max.y) * span(self.min.z, self.max.z)
    }

    /// The positions in `BoundingBox` order: x fastest, then y, then z.
    fn positions(&self) -> impl Iterator<Item = BlockPos> + use<> {
        let (min, max) = (self.min, self.max);
        (min.z..=max.z).flat_map(move |z| {
            (min.y..=max.y).flat_map(move |y| (min.x..=max.x).map(move |x| BlockPos::new(x, y, z)))
        })
    }

    /// `BoundingBox.intersects`.
    fn intersects(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }

    fn offset(&self, by: BlockPos) -> Self {
        Self {
            min: BlockPos::new(self.min.x + by.x, self.min.y + by.y, self.min.z + by.z),
            max: BlockPos::new(self.max.x + by.x, self.max.y + by.y, self.max.z + by.z),
        }
    }

    /// Whether `pos` is inside (`BoundingBox.isInside`).
    fn contains(&self, pos: BlockPos) -> bool {
        (self.min.x..=self.max.x).contains(&pos.x)
            && (self.min.y..=self.max.y).contains(&pos.y)
            && (self.min.z..=self.max.z).contains(&pos.z)
    }

    /// The chunks the region touches.
    fn chunks(&self) -> impl Iterator<Item = plank_types::ChunkPos> + use<> {
        let (min, max) = (self.min, self.max);
        ((min.x >> 4)..=(max.x >> 4)).flat_map(move |x| {
            ((min.z >> 4)..=(max.z >> 4)).map(move |z| plank_types::ChunkPos::new(x, z))
        })
    }
}

/// `LevelTicks.copyAreaFrom`'s source side: every runnable block tick of the region's
/// containers (the pending, not yet unpacked saved ticks are not copied; vanilla's
/// `LevelChunkTicks.getAll` returns the queue only).
fn scheduled_block_ticks(exec: &mut Exec<'_>, region: &Region) -> Vec<ScheduledTick> {
    let world = exec.state().level_blocks();
    // `copyAreaFrom` takes this game tick's collected ticks before the chunk containers: a
    // command block runs while some of them are no longer, or not yet, run.
    let mut out: Vec<ScheduledTick> = world
        .context_ref()
        .block_ticks
        .in_flight()
        .filter(|tick| region.contains(tick.pos))
        .cloned()
        .collect();
    for chunk in region.chunks() {
        let origin = BlockPos::new(chunk.min_block_x(), 0, chunk.min_block_z());
        let Some(ticks) = world.ticks(origin) else {
            continue;
        };
        out.extend(
            ticks
                .blocks
                .scheduled()
                .iter()
                .filter(|tick| region.contains(tick.pos))
                .cloned(),
        );
    }
    out
}

/// `LevelTicks.copyAreaFrom`'s destination side: schedules each tick at its offset position,
/// its sub-tick order moved above the copied set (`sub - min + max + 1`).
fn place_scheduled_ticks(exec: &mut Exec<'_>, ticks: &[ScheduledTick], offset: BlockPos) {
    let (Some(min), Some(max)) = (
        ticks.iter().map(|tick| tick.sub_tick_order).min(),
        ticks.iter().map(|tick| tick.sub_tick_order).max(),
    ) else {
        return;
    };
    for tick in ticks {
        let pos = BlockPos::new(
            tick.pos.x.wrapping_add(offset.x),
            tick.pos.y.wrapping_add(offset.y),
            tick.pos.z.wrapping_add(offset.z),
        );
        let mut world = exec.state().level_blocks();
        let added = world.ticks_mut(pos).is_some_and(|ticks| {
            ticks.blocks.schedule(ScheduledTick {
                kind: tick.kind,
                pos,
                trigger_tick: tick.trigger_tick,
                priority: tick.priority,
                sub_tick_order: tick
                    .sub_tick_order
                    .wrapping_sub(min)
                    .wrapping_add(max)
                    .wrapping_add(1),
                flowing: tick.flowing,
            })
        });
        if added
            && let Some(head) = world
                .ticks(pos)
                .and_then(|ticks| ticks.blocks.peek())
                .map(|tick| tick.trigger_tick)
        {
            world
                .context()
                .block_ticks
                .head_scheduled(pos.chunk(), head);
        }
    }
}

/// One copied block.
#[derive(Debug, Clone)]
struct CopyBlock {
    pos: BlockPos,
    state: u16,
    block_entity: Option<Compound>,
}

/// What the source region holds.
#[derive(Debug, Default)]
struct Collected {
    solid: Vec<CopyBlock>,
    block_entities: Vec<CopyBlock>,
    other: Vec<CopyBlock>,
    clear: VecDeque<BlockPos>,
}

#[allow(clippy::too_many_arguments)]
fn clone(
    context: &Context,
    exec: &mut Exec<'_>,
    from_dimension: Dimension,
    to_dimension: Dimension,
    filter: FilterKind,
    mode: Mode,
    strict: bool,
) -> CommandOutcome {
    let from_level = from_dimension.level(context, exec)?;
    let to_level = to_dimension.level(context, exec)?;
    let begin = unloaded_pos(context, exec, "begin")?;
    let end = unloaded_pos(context, exec, "end")?;
    let destination = unloaded_pos(context, exec, "destination")?;
    let from = Region::from_corners(begin, end);
    let destination_region = from.offset(BlockPos::new(
        destination.x - from.min.x,
        destination.y - from.min.y,
        destination.z - from.min.z,
    ));
    if !mode.can_overlap() && from_level == to_level && destination_region.intersects(&from) {
        return Err(command_error_key("commands.clone.overlap", vec![]));
    }
    let volume = from.volume();
    let limit = exec
        .state()
        .game_rule_int(MAX_BLOCK_MODIFICATIONS)
        .unwrap_or(DEFAULT_MAX_BLOCK_MODIFICATIONS);
    if volume > i64::from(limit) {
        return Err(command_error_key_with(
            "commands.clone.toobig",
            vec![TranslationArg::Int(limit), TranslationArg::Long(volume)],
        ));
    }
    with_level(exec, from_level, |exec| ensure_loaded(exec, &from))?;
    with_level(exec, to_level, |exec| {
        ensure_loaded(exec, &destination_region)
    })?;
    if exec.state().world.is_debug() {
        return Err(command_error_key("commands.clone.failed", vec![]));
    }
    let predicate = match filter {
        FilterKind::Predicate => Some(context.argument::<BlockPredicate>("filter")?.clone()),
        FilterKind::All | FilterKind::Air => None,
    };
    let collected = with_level(exec, from_level, |exec| {
        collect(exec, &from, filter, predicate.as_ref())
    });
    if mode == Mode::Move {
        with_level(exec, from_level, |exec| {
            clear_source(exec, &collected.clear, strict);
        });
    }
    let count = with_level(exec, to_level, |exec| {
        place(exec, destination, from.min, collected, strict)
    });
    // `toDimension.getBlockTicks().copyAreaFrom(fromDimension.getBlockTicks(), from, offset)`,
    // after the blocks, before the count check.
    let offset = BlockPos::new(
        destination.x - from.min.x,
        destination.y - from.min.y,
        destination.z - from.min.z,
    );
    let ticks = with_level(exec, from_level, |exec| scheduled_block_ticks(exec, &from));
    with_level(exec, to_level, |exec| {
        place_scheduled_ticks(exec, &ticks, offset);
    });
    if count == 0 {
        return Err(command_error_key("commands.clone.failed", vec![]));
    }
    exec.success(
        TextComponent::translatable_with(
            "commands.clone.success",
            vec![TranslationArg::Int(count)],
        ),
        true,
    );
    Ok(count.into())
}

/// Runs `f` with `level` as the level the game works on (see `level_change::with_level`).
fn with_level<R>(exec: &mut Exec<'_>, level: LevelId, f: impl FnOnce(&mut Exec<'_>) -> R) -> R {
    crate::game::commands::level_change::with_level(exec, level, f)
}

/// The position of an argument relative to the source, without its loaded check (the check
/// runs in the dimension the position belongs to).
fn unloaded_pos(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<BlockPos, CommandSyntaxError> {
    let coordinates = *context.argument::<Coordinates>(name)?;
    let source = exec.source().clone();
    Ok(coordinates.block_pos(&source, &StateWorld::new(exec.state())))
}

/// `BlockPosArgument.getLoadedBlockPos` for every position of `region` in the current level.
fn ensure_loaded(exec: &mut Exec<'_>, region: &Region) -> Result<(), CommandSyntaxError> {
    let min_chunk = plank_types::ChunkPos::new(region.min.x >> 4, region.min.z >> 4);
    let max_chunk = plank_types::ChunkPos::new(region.max.x >> 4, region.max.z >> 4);
    for z in min_chunk.z..=max_chunk.z {
        for x in min_chunk.x..=max_chunk.x {
            if !exec
                .state()
                .world
                .chunks
                .is_held(plank_types::ChunkPos::new(x, z))
            {
                return Err(BlockPosArgument::not_loaded());
            }
        }
    }
    let world = exec.state().level_blocks();
    if !world.in_world_bounds(region.min) || !world.in_world_bounds(region.max) {
        return Err(BlockPosArgument::out_of_world());
    }
    Ok(())
}

/// Reads the accepted blocks of `region` in the current level.
fn collect(
    exec: &mut Exec<'_>,
    region: &Region,
    filter: FilterKind,
    predicate: Option<&BlockPredicate>,
) -> Collected {
    let world = exec.state().level_blocks();
    let mut collected = Collected::default();
    for pos in region.positions() {
        let state = world.state(pos);
        let accepted = match filter {
            FilterKind::All => true,
            FilterKind::Air => !plank_data::blocks::is_air(state),
            FilterKind::Predicate => predicate.is_none_or(|predicate| predicate.test(&world, pos)),
        };
        if !accepted {
            continue;
        }
        let block_entity = world
            .block_entity(pos)
            .map(|entity| entity.saved_nbt().into_owned());
        let block = CopyBlock {
            pos,
            state,
            block_entity,
        };
        if block.block_entity.is_some() {
            collected.block_entities.push(block);
            collected.clear.push_back(pos);
        } else if !is_solid_render(state)
            && !plank_game::blocks::support::is_collision_shape_full_block(state)
        {
            collected.other.push(block);
            collected.clear.push_front(pos);
        } else {
            collected.solid.push(block);
            collected.clear.push_back(pos);
        }
    }
    collected
}

/// `BlockState.isSolidRender` from the light tables' `SOLID_RENDER` flag.
fn is_solid_render(state: u16) -> bool {
    plank_data::light::flags(state) & plank_data::light::SOLID_RENDER != 0
}

/// `move`: barrier at every cleared position, then air.
fn clear_source(exec: &mut Exec<'_>, clear: &VecDeque<BlockPos>, strict: bool) {
    let barrier = plank_data::blocks::default_state("minecraft:barrier").unwrap_or(0);
    let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
    let flags = place_flags(strict);
    let mut world = exec.state().level_blocks();
    for pos in clear {
        world.set_block_default(*pos, barrier, flags | UpdateFlags::SKIP_ALL_SIDE_EFFECTS);
    }
    let flags = if strict {
        flags
    } else {
        UpdateFlags::CLIENTS | UpdateFlags::NEIGHBORS
    };
    for pos in clear {
        world.set_block_default(*pos, air, flags);
    }
}

/// Writes the collected blocks at `destination` and returns how many blocks were set.
fn place(
    exec: &mut Exec<'_>,
    destination: BlockPos,
    from_min: BlockPos,
    mut collected: Collected,
    strict: bool,
) -> i32 {
    let offset = BlockPos::new(
        destination.x - from_min.x,
        destination.y - from_min.y,
        destination.z - from_min.z,
    );
    let mut blocks: Vec<CopyBlock> = Vec::new();
    blocks.append(&mut collected.solid);
    blocks.append(&mut collected.block_entities);
    blocks.append(&mut collected.other);
    for block in &mut blocks {
        block.pos = BlockPos::new(
            block.pos.x + offset.x,
            block.pos.y + offset.y,
            block.pos.z + offset.z,
        );
    }
    let barrier = plank_data::blocks::default_state("minecraft:barrier").unwrap_or(0);
    let flags = place_flags(strict);
    let mut world = exec.state().level_blocks();
    let previous: Vec<(BlockPos, u16)> = blocks
        .iter()
        .map(|block| (block.pos, world.state(block.pos)))
        .collect();
    for block in blocks.iter().rev() {
        world.set_block_default(
            block.pos,
            barrier,
            flags | UpdateFlags::SKIP_ALL_SIDE_EFFECTS,
        );
    }
    let mut count = 0;
    for block in &blocks {
        if world.set_block_default(block.pos, block.state, flags) {
            count += 1;
        }
    }
    // Block entities after their blocks: their data is merged into the destination entity.
    for block in &blocks {
        let Some(source) = &block.block_entity else {
            continue;
        };
        if let Some(entity) = world.block_entity_mut(block.pos) {
            merge_block_entity(&mut entity.nbt, source, block.pos);
            shelf::data_changed(&mut world, block.pos);
        }
        world.set_block_default(block.pos, block.state, flags);
    }
    if !strict {
        for (pos, old) in previous.into_iter().rev() {
            update_neighbours_on_block_set(&mut world, pos, old);
        }
    }
    count
}

/// `BlockEntity.loadCustomOnly`: every key of `source` except `id`, `x`, `y` and `z` replaces
/// the destination's.
fn merge_block_entity(destination: &mut Compound, source: &Compound, pos: BlockPos) {
    for (key, value) in source.iter() {
        if matches!(key, "id" | "x" | "y" | "z") {
            continue;
        }
        destination.insert(key, value.clone());
    }
    destination.insert("x", pos.x);
    destination.insert("y", pos.y);
    destination.insert("z", pos.z);
}

#[cfg(test)]
mod tests {
    use plank_game::world::BlockWorld;
    use plank_types::BlockPos;

    use super::super::setblock::test_support::{args, key, server, state_of};

    /// The system chat components a recorder received, then clears the recording.
    fn chats(recorder: &crate::game::tests::Recorder) -> Vec<plank_types::TextComponent> {
        use plank_ports::Outbound;
        use plank_protocol::Decode;
        use plank_protocol::packets::play::SystemChat;
        use plank_protocol::types::VarInt;

        let mut recorded = recorder.0.lock().unwrap();
        let chats = recorded
            .iter()
            .filter_map(|message| match message {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == plank_protocol::ids::play::clientbound::SYSTEM_CHAT)
                        .then(|| SystemChat::decode(&mut body).ok())
                        .flatten()
                        .map(|chat| chat.content)
                }
                _ => None,
            })
            .collect();
        recorded.clear();
        chats
    }

    #[test]
    fn clones_a_region_and_reports_the_count() {
        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.run("setblock 1 -60 0 dirt");
        server.chats();
        server.run("clone 0 -60 0 1 -60 0 5 -60 5");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.success");
        assert_eq!(args(&chats[0]), ["2"]);
        assert_eq!(
            server.block(BlockPos::new(5, -60, 5)),
            state_of("minecraft:stone")
        );
        assert_eq!(
            server.block(BlockPos::new(6, -60, 5)),
            state_of("minecraft:dirt")
        );
    }

    #[test]
    fn masked_copies_only_non_air() {
        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.chats();
        server.run("clone 0 -60 0 1 -60 0 5 -60 5 masked");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["1"]);
        assert_eq!(
            server.block(BlockPos::new(5, -60, 5)),
            state_of("minecraft:stone")
        );
        assert_eq!(server.block(BlockPos::new(6, -60, 5)), 0);
    }

    #[test]
    fn filtered_uses_the_predicate() {
        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.run("setblock 1 -60 0 dirt");
        server.chats();
        server.run("clone 0 -60 0 1 -60 0 5 -60 5 filtered dirt");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["1"]);
        assert_eq!(server.block(BlockPos::new(5, -60, 5)), 0);
        assert_eq!(
            server.block(BlockPos::new(6, -60, 5)),
            state_of("minecraft:dirt")
        );
    }

    #[test]
    fn overlapping_needs_a_mode_that_allows_it() {
        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.chats();
        server.run("clone 0 -60 0 1 -60 0 0 -60 0");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.overlap");
        server.run("clone 0 -60 0 1 -60 0 0 -60 0 replace force");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.success");
    }

    #[test]
    fn move_clears_the_source() {
        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.chats();
        server.run("clone 0 -60 0 0 -60 0 5 -60 5 replace move");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.success");
        assert_eq!(
            server.block(BlockPos::new(5, -60, 5)),
            state_of("minecraft:stone")
        );
        assert_eq!(server.block(BlockPos::new(0, -60, 0)), 0);
    }

    #[test]
    fn block_entities_travel() {
        let mut server = server();
        server.run("setblock 0 -60 0 chest{CustomName:\"Box\"}");
        server.chats();
        server.run("clone 0 -60 0 0 -60 0 5 -60 5");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.success");
        let world = server.state.level_blocks();
        let entity = world.block_entity(BlockPos::new(5, -60, 5)).unwrap();
        assert_eq!(entity.nbt.string("CustomName"), Some("Box"));
        assert_eq!(entity.nbt.int("x"), Some(5));
    }

    /// A brushable block's `hit_direction` is no saved data: `execute if blocks` compares
    /// without it, and a clone does not copy it.
    #[test]
    fn a_hit_direction_is_neither_compared_nor_copied() {
        let mut server = server();
        let source = BlockPos::new(0, -60, 0);
        let copy = BlockPos::new(5, -60, 5);
        server.run("setblock 0 -60 0 suspicious_sand");
        server.run("setblock 5 -60 5 suspicious_sand");
        server
            .state
            .level_blocks()
            .block_entity_mut(source)
            .unwrap()
            .nbt
            .insert("hit_direction", plank_nbt::Tag::Byte(3));
        server.chats();
        server.run("execute if blocks 0 -60 0 0 -60 0 5 -60 5 all");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.execute.conditional.pass_count");
        server.run("setblock 5 -60 5 air");
        server.run("clone 0 -60 0 0 -60 0 5 -60 5");
        let world = server.state.level_blocks();
        let entity = world.block_entity(copy).unwrap();
        assert_eq!(entity.nbt.byte("hit_direction"), None);
    }

    #[test]
    fn scheduled_block_ticks_travel() {
        let mut server = server();
        let source = BlockPos::new(0, -60, 0);
        server.run("setblock 0 -60 0 stone");
        server.chats();
        {
            let mut world = server.state.level_blocks();
            plank_game::world::ticks::schedule_block_tick(
                &mut world,
                source,
                state_of("minecraft:stone"),
                5,
            );
        }
        let source_tick = {
            let world = server.state.level_blocks();
            world
                .ticks(source)
                .unwrap()
                .blocks
                .scheduled()
                .iter()
                .find(|tick| tick.pos == source)
                .cloned()
                .expect("the stone's tick")
        };
        server.run("clone 0 -60 0 0 -60 0 5 -60 5");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.success");
        let destination = BlockPos::new(5, -60, 5);
        let copied = {
            let world = server.state.level_blocks();
            world
                .ticks(destination)
                .unwrap()
                .blocks
                .scheduled()
                .iter()
                .find(|tick| tick.pos == destination)
                .cloned()
        };
        let copied = copied.expect("the clone copied the scheduled tick");
        assert_eq!(copied.trigger_tick, source_tick.trigger_tick);
        // The copied set is moved above every sub-tick it had: one tick becomes `sub + 1`.
        assert_eq!(copied.sub_tick_order, source_tick.sub_tick_order + 1);
    }

    /// A clone that runs in the middle of the block tick run (a command block's) also copies
    /// the ticks already collected for this game tick, run or not (`copyAreaFrom`).
    #[test]
    fn ticks_collected_for_this_game_tick_travel() {
        use plank_game::world::level;

        let mut server = server();
        server.run("setblock 0 -60 0 stone");
        server.run("setblock 1 -60 0 stone");
        server.chats();
        {
            let mut world = server.state.level_blocks();
            for x in 0..2 {
                plank_game::world::ticks::schedule_block_tick(
                    &mut world,
                    BlockPos::new(x, -60, 0),
                    state_of("minecraft:stone"),
                    0,
                );
            }
            level::prepare_block_ticks(&mut world);
            // One has run, the other still waits.
            assert!(level::block_tick_step(&mut world));
        }
        server.run("clone 0 -60 0 1 -60 0 5 -60 5");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.success");
        let world = server.state.level_blocks();
        for x in [5, 6] {
            let pos = BlockPos::new(x, -60, 5);
            let copied = world.ticks(pos).unwrap().blocks.scheduled();
            assert!(copied.iter().any(|tick| tick.pos == pos), "no tick at {x}");
        }
    }

    /// `clone from <dimension>` without `to` writes into the command source's level, not the
    /// source dimension; `to` names its own, and a mode works on both. The tree is one chain
    /// (two merged trees made the second destination win even without `to`).
    #[test]
    fn from_dimension_defaults_to_the_command_source_level() {
        use plank_ports::{LevelId, NameAndId};
        use plank_types::GameProfile;

        use crate::game::commands::builtin::setblock::test_support::join;
        use crate::game::tests::levels::{run, saved_in, state_with_levels, three_levels};

        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(GameProfile::offline("Alex").id, saved_in(1));
        let alex = join(&mut state, &storage, &channel, 1, "Alex");
        state.admin.op(NameAndId::of(&GameProfile::offline("Alex")));
        run(&mut state, &storage, &channel, 8);
        state.player_command(1, "execute in minecraft:the_nether run forceload add 0 0");
        // The forced chunk loads during the level tick.
        run(&mut state, &storage, &channel, 4);
        state.player_command(
            1,
            "execute in minecraft:the_nether run setblock 0 64 0 stone",
        );
        state.player_command(1, "setblock 0 64 0 stone");
        run(&mut state, &storage, &channel, 1);
        let stone = state_of("minecraft:stone");
        let block = |state: &mut crate::game::ServerState, level, pos| {
            state
                .in_level(level, false, |state| state.level_blocks().state(pos))
                .unwrap()
        };
        assert_eq!(
            block(&mut state, LevelId::NETHER, BlockPos::new(0, 64, 0)),
            stone,
            "the source block was placed"
        );
        // No `to`: the destination is in the overworld, the command source's level.
        state.player_command(1, "clone from minecraft:the_nether 0 64 0 0 64 0 5 64 5");
        run(&mut state, &storage, &channel, 1);
        assert_eq!(
            chats(&alex).iter().map(key).next_back().as_deref(),
            Some("commands.clone.success")
        );
        assert_eq!(
            block(&mut state, LevelId::OVERWORLD, BlockPos::new(5, 64, 5)),
            stone
        );
        assert_eq!(
            block(&mut state, LevelId::NETHER, BlockPos::new(5, 64, 5)),
            0
        );
        // `to` picks the destination level instead.
        state.player_command(
            1,
            "clone from minecraft:overworld 0 64 0 0 64 0 to minecraft:the_nether 8 64 8",
        );
        run(&mut state, &storage, &channel, 1);
        assert_eq!(
            chats(&alex).iter().map(key).next_back().as_deref(),
            Some("commands.clone.success")
        );
        assert_eq!(
            block(&mut state, LevelId::NETHER, BlockPos::new(8, 64, 8)),
            stone
        );
        assert_ne!(
            block(&mut state, LevelId::OVERWORLD, BlockPos::new(8, 64, 8)),
            stone
        );
        // A mode on the plain destination: `move` clears the source in the nether.
        state.player_command(
            1,
            "clone from minecraft:the_nether 0 64 0 0 64 0 10 64 10 replace move",
        );
        run(&mut state, &storage, &channel, 1);
        assert_eq!(
            block(&mut state, LevelId::OVERWORLD, BlockPos::new(10, 64, 10)),
            stone
        );
        assert_eq!(
            block(&mut state, LevelId::NETHER, BlockPos::new(0, 64, 0)),
            0
        );
    }

    #[test]
    fn too_big_reports_the_limit_and_volume() {
        let mut server = server();
        server.run("clone 0 -64 0 31 0 31 100 -64 100");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.clone.toobig");
        assert_eq!(args(&chats[0]), ["32768", "66560"]);
    }
}
