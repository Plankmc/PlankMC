//! `/fill <from> <to> <block> [destroy|hollow|keep|outline|replace [<filter>]|strict]` (level
//! 2; vanilla `FillCommand`).
//!
//! Both corners must be loaded and inside the build height (`argument.pos.*`). A region of
//! more blocks than the `max_block_modifications` game rule (32768 by default) fails with
//! `commands.fill.toobig` (the limit, the volume). The blocks are visited x fastest, then y,
//! then z; a block is skipped when it fails the filter (`replace <filter>`) or, for `keep`, is
//! not air. `destroy` breaks each block first (particles, sound, drops), `outline` leaves the
//! interior untouched and `hollow` fills it with air; the block is placed like `/setblock`
//! does (`2 | 256`, shape fitted to the neighbours; `strict`: `2 | 816`, as given). A block
//! counts when it was placed or destroyed. After the loop, unless `strict`, every placed
//! block's neighbours are told it changed, in placement order. No block counted fails with
//! `commands.fill.failed`; otherwise `commands.fill.success` (count) is broadcast to ops and the
//! result is the count.

use plank_brigadier::{Requirement, argument, literal};
use plank_game::loot::drops::discard_locked_stacks;
use plank_game::world::flags::UPDATE_LIMIT;
use plank_game::world::{BlockWorld, destroy_block, update_neighbours_on_block_set};
use plank_types::BlockPos;
use plank_types::text::{TextComponent, TranslationArg};

use super::setblock::{loaded_block_pos, place_flags};
use crate::game::commands::arguments::{
    BlockInput, BlockPosArgument, BlockPredicate, BlockPredicateArgument, BlockStateArgument,
};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// The game rule limiting the region's volume.
const MAX_BLOCK_MODIFICATIONS: &str = "max_block_modifications";

/// Its default.
const DEFAULT_MAX_BLOCK_MODIFICATIONS: i32 = 32_768;

/// What happens to each block of the region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Place everywhere.
    Replace,
    /// Place on the faces of the region only.
    Outline,
    /// Place on the faces, air inside.
    Hollow,
    /// Break, then place.
    Destroy,
}

/// Which blocks of the region are touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    /// Every block.
    All,
    /// Air only (`keep`).
    Air,
    /// Blocks matching the `filter` argument.
    Predicate,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let filter = with_modes(
        registry,
        argument("filter", BlockPredicateArgument),
        Filter::Predicate,
    );
    let replace = literal("replace")
        .runs(registry, |context, exec| {
            fill(context, exec, Mode::Replace, Filter::All, false)
        })
        .then(filter);
    let keep = literal("keep").runs(registry, |context, exec| {
        fill(context, exec, Mode::Replace, Filter::Air, false)
    });
    let block = with_modes(registry, argument("block", BlockStateArgument), Filter::All)
        .then(replace)
        .then(keep);
    let node = literal("fill").requires(Requirement::Level(LEVEL)).then(
        argument("from", BlockPosArgument).then(argument("to", BlockPosArgument).then(block)),
    );
    registry.register(node);
}

/// `wrapWithMode`: `builder` runs a plain replace, and gets the `outline`, `hollow`,
/// `destroy` and `strict` children.
fn with_modes(registry: &mut CommandRegistry, builder: Builder, filter: Filter) -> Builder {
    let mode = |registry: &mut CommandRegistry, name: &str, mode: Mode, strict: bool| {
        literal(name).runs(registry, move |context, exec| {
            fill(context, exec, mode, filter, strict)
        })
    };
    let outline = mode(registry, "outline", Mode::Outline, false);
    let hollow = mode(registry, "hollow", Mode::Hollow, false);
    let destroy = mode(registry, "destroy", Mode::Destroy, false);
    let strict = mode(registry, "strict", Mode::Replace, true);
    builder
        .runs(registry, move |context, exec| {
            fill(context, exec, Mode::Replace, filter, false)
        })
        .then(outline)
        .then(hollow)
        .then(destroy)
        .then(strict)
}

fn fill(
    context: &Context,
    exec: &mut Exec<'_>,
    mode: Mode,
    filter: Filter,
    strict: bool,
) -> CommandOutcome {
    let from = loaded_block_pos(context, exec, "from")?;
    let to = loaded_block_pos(context, exec, "to")?;
    let input = context.argument::<BlockInput>("block")?.clone();
    let predicate = match filter {
        Filter::Predicate => Some(context.argument::<BlockPredicate>("filter")?.clone()),
        Filter::All | Filter::Air => None,
    };
    let limit = exec
        .state()
        .game_rule_int(MAX_BLOCK_MODIFICATIONS)
        .unwrap_or(DEFAULT_MAX_BLOCK_MODIFICATIONS);
    let region = Region::from_corners(from, to);
    let volume = region.volume();
    if volume > i64::from(limit) {
        return Err(command_error_key_with(
            "commands.fill.toobig",
            vec![TranslationArg::Int(limit), TranslationArg::Long(volume)],
        ));
    }
    if exec.state().world.is_debug() {
        return Err(command_error_key("commands.fill.failed", Vec::new()));
    }
    let count = fill_region(
        exec,
        &region,
        &input,
        mode,
        filter,
        predicate.as_ref(),
        strict,
    );
    if count == 0 {
        return Err(command_error_key("commands.fill.failed", Vec::new()));
    }
    exec.success(
        TextComponent::translatable_with("commands.fill.success", vec![TranslationArg::Int(count)]),
        true,
    );
    Ok(count.into())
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

    /// Whether `pos` is on none of the six faces.
    fn is_interior(&self, pos: BlockPos) -> bool {
        pos.x != self.min.x
            && pos.x != self.max.x
            && pos.y != self.min.y
            && pos.y != self.max.y
            && pos.z != self.min.z
            && pos.z != self.max.z
    }

    /// The positions in `BlockPos.betweenClosed` order: x fastest, then y, then z.
    fn positions(&self) -> impl Iterator<Item = BlockPos> + use<> {
        let (min, max) = (self.min, self.max);
        (min.z..=max.z).flat_map(move |z| {
            (min.y..=max.y).flat_map(move |y| (min.x..=max.x).map(move |x| BlockPos::new(x, y, z)))
        })
    }
}

/// The loop of `fillBlocks`; returns the count.
fn fill_region(
    exec: &mut Exec<'_>,
    region: &Region,
    input: &BlockInput,
    mode: Mode,
    filter: Filter,
    predicate: Option<&BlockPredicate>,
    strict: bool,
) -> i32 {
    let hollow_core =
        BlockInput::of(plank_data::blocks::default_state("minecraft:air").unwrap_or(0));
    let flags = place_flags(strict);
    let mut world = exec.state().level_blocks();
    let mut placed = Vec::new();
    let mut count = 0i32;
    for pos in region.positions() {
        let selected = match filter {
            Filter::All => true,
            Filter::Air => plank_data::blocks::is_air(world.state(pos)),
            Filter::Predicate => predicate.is_none_or(|p| p.test(&world, pos)),
        };
        if !selected {
            continue;
        }
        let old = world.state(pos);
        if mode == Mode::Destroy {
            discard_locked_stacks(&mut world, pos);
        }
        let affected =
            mode == Mode::Destroy && destroy_block(&mut world, pos, true, None, UPDATE_LIMIT);
        let block = match mode {
            Mode::Outline if region.is_interior(pos) => None,
            Mode::Hollow if region.is_interior(pos) => Some(&hollow_core),
            _ => Some(input),
        };
        match block {
            Some(block) if block.place(&mut world, pos, flags) => {
                if !strict {
                    placed.push((pos, old));
                }
                count = count.saturating_add(1);
            }
            _ => {
                if affected {
                    count = count.saturating_add(1);
                }
            }
        }
    }
    for (pos, old) in placed {
        update_neighbours_on_block_set(&mut world, pos, old);
    }
    count
}

#[cfg(test)]
mod tests {
    use plank_types::BlockPos;

    use super::super::setblock::test_support::{args, key, server, state_of};
    use super::Region;

    #[test]
    fn region_order_and_volume() {
        let region = Region::from_corners(BlockPos::new(1, 0, 1), BlockPos::new(0, 1, 0));
        assert_eq!(region.volume(), 8);
        let order: Vec<_> = region.positions().map(|p| (p.x, p.y, p.z)).collect();
        assert_eq!(&order[..3], &[(0, 0, 0), (1, 0, 0), (0, 1, 0)]);
        assert_eq!(order[4], (0, 0, 1));
        let big = Region::from_corners(BlockPos::new(0, 0, 0), BlockPos::new(9, 9, 9));
        assert!(big.is_interior(BlockPos::new(5, 5, 5)));
        assert!(!big.is_interior(BlockPos::new(0, 5, 5)));
    }

    #[test]
    fn fills_and_counts() {
        let mut server = server();
        server.run("fill 0 -60 0 2 -59 1 stone");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.fill.success");
        assert_eq!(args(&chats[0]), ["12"]);
        assert_eq!(
            server.block(BlockPos::new(2, -59, 1)),
            state_of("minecraft:stone")
        );
        // Everything is already stone.
        server.run("fill 0 -60 0 2 -59 1 stone");
        assert_eq!(server.only_key(), "commands.fill.failed");
    }

    #[test]
    fn hollow_outline_keep_and_filters() {
        let mut server = server();
        let air = state_of("minecraft:air");
        server.run("fill 0 -60 0 2 -58 2 stone");
        server.chats();
        server.run("fill 0 -60 0 2 -58 2 glass hollow");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["27"]);
        assert_eq!(server.block(BlockPos::new(1, -59, 1)), air);
        assert_eq!(
            server.block(BlockPos::new(0, -59, 1)),
            state_of("minecraft:glass")
        );
        // Outline leaves the interior alone.
        server.run("setblock 1 -59 1 dirt");
        server.chats();
        server.run("fill 0 -60 0 2 -58 2 stone outline");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["26"]);
        assert_eq!(
            server.block(BlockPos::new(1, -59, 1)),
            state_of("minecraft:dirt")
        );
        // Replace with a filter changes only matching blocks.
        server.run("fill 0 -60 0 2 -58 2 gold_block replace dirt");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["1"]);
        assert_eq!(
            server.block(BlockPos::new(1, -59, 1)),
            state_of("minecraft:gold_block")
        );
        // Keep only fills air.
        server.run("fill 0 -60 0 3 -60 0 sand keep");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["1"]);
        assert_eq!(
            server.block(BlockPos::new(3, -60, 0)),
            state_of("minecraft:sand")
        );
        // A tag filter.
        server.run("fill 0 -60 0 3 -60 0 air replace #sand");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["1"]);
    }

    #[test]
    fn too_big_reports_the_limit_and_volume() {
        let mut server = server();
        server.run("fill 0 -64 0 31 0 31 stone");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.fill.toobig");
        assert_eq!(args(&chats[0]), ["32768", "66560"]);
        server.run("gamerule max_block_modifications 100000");
        server.chats();
        server.run("fill 0 -64 0 31 0 31 stone strict");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.fill.success");
    }

    #[test]
    fn destroy_counts_broken_blocks() {
        let mut server = server();
        server.run("fill 0 -60 0 1 -60 0 dirt");
        server.chats();
        server.run("fill 0 -60 0 1 -60 0 air destroy");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.fill.success");
        assert_eq!(args(&chats[0]), ["2"]);
    }
}
