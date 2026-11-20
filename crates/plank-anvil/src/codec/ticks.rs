//! Scheduled block and fluid ticks in chunk NBT: `block_ticks` and `fluid_ticks` (M7 design
//! D9).
//!
//! Each list holds vanilla's saved ticks, `{i: <id>, x, y, z, t: <delay>, p: <priority>}`
//! (`SavedTick`). The codec owns both keys: loading reads them the way vanilla's
//! `LevelChunkTicks` loads them (a tick whose id is not a block, or fluid, or whose position
//! lies in another chunk is dropped; a priority outside -3..=3 is clamped like
//! `TickPriority.byValue`), and saving writes the loaded ticks followed by the ticks scheduled
//! since, at most one per position and type (vanilla never schedules a tick that
//! `hasScheduledTick` already finds).
//!
//! Tick types are numeric in memory (M9 design D3): an id names a `minecraft:block` registry
//! entry in `block_ticks` and a `minecraft:fluid` entry in `fluid_ticks`. Names exist only
//! here: [`read`] maps each name to its registry id (unknown names are dropped, as vanilla
//! drops them) and [`write`] maps the ids back.
//!
//! Plank runs no scheduled tick before M9: delays are kept as stored, which is what a chunk
//! that never ticked keeps in vanilla too.

use plank_data::registry::static_registry;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos};

use super::parse_identifier;

/// The root key of the block tick list.
pub const BLOCK_TICKS: &str = "block_ticks";

/// The root key of the fluid tick list.
pub const FLUID_TICKS: &str = "fluid_ticks";

/// The lowest tick priority (`EXTREMELY_HIGH`).
const MIN_PRIORITY: i32 = -3;

/// The highest tick priority (`EXTREMELY_LOW`).
const MAX_PRIORITY: i32 = 3;

/// Which registry a tick list's ids come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TickKind {
    /// `block_ticks`: block ids.
    Block,
    /// `fluid_ticks`: fluid ids.
    Fluid,
}

impl TickKind {
    /// The chunk root key of this kind's list.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Block => BLOCK_TICKS,
            Self::Fluid => FLUID_TICKS,
        }
    }

    /// The registry id of `name` (canonical) in this kind's registry.
    pub fn id_of(self, name: &str) -> Option<u32> {
        match self {
            Self::Block => plank_data::blocks::block(name)
                .and_then(|b| plank_data::blocks::block_index(b.default_state))
                .and_then(|index| u32::try_from(index).ok()),
            Self::Fluid => static_registry("minecraft:fluid").and_then(|r| r.id_of(name)),
        }
    }

    /// The name of registry id `id` in this kind's registry.
    pub fn name_of(self, id: u32) -> Option<&'static str> {
        match self {
            Self::Block => plank_data::blocks::BLOCKS
                .get(usize::try_from(id).ok()?)
                .map(|b| b.name),
            Self::Fluid => static_registry("minecraft:fluid").and_then(|r| r.entry(id)),
        }
    }
}

/// One saved tick.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SavedTick {
    /// The `minecraft:block` or `minecraft:fluid` registry id (saved by name, `i`).
    pub id: u32,
    /// The ticked position.
    pub pos: BlockPos,
    /// Ticks left until it fires (`t`), relative to the save.
    pub delay: i32,
    /// The priority (`p`), -3..=3.
    pub priority: i32,
}

/// Reads a tick list of chunk `pos` like vanilla's `SavedTick.loadTickList`: elements that are
/// not compounds, unknown ids and positions in other chunks are dropped; numbers are read
/// leniently (missing ones are 0).
pub fn read(tag: Option<&Tag>, pos: ChunkPos, kind: TickKind) -> Vec<SavedTick> {
    let Some(Tag::List(items)) = tag else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|tick| {
            let id = kind.id_of(&parse_identifier(tick.string("i")?)?)?;
            let at = BlockPos::new(
                tick.int("x").unwrap_or(0),
                tick.int("y").unwrap_or(0),
                tick.int("z").unwrap_or(0),
            );
            (at.chunk() == pos).then(|| SavedTick {
                id,
                pos: at,
                delay: tick.int("t").unwrap_or(0),
                priority: tick.int("p").unwrap_or(0).clamp(MIN_PRIORITY, MAX_PRIORITY),
            })
        })
        .collect()
}

/// A tick list of `kind` as vanilla's `SavedTick.save` writes it. A tick whose id names no
/// entry of the kind's registry cannot be named and is left out (vanilla could not load it).
pub fn write(ticks: &[SavedTick], kind: TickKind) -> Tag {
    Tag::List(
        ticks
            .iter()
            .filter_map(|tick| {
                let name = kind.name_of(tick.id)?;
                Some(Tag::Compound(
                    Compound::new()
                        .with("i", name)
                        .with("x", tick.pos.x)
                        .with("y", tick.pos.y)
                        .with("z", tick.pos.z)
                        .with("t", tick.delay)
                        .with("p", tick.priority),
                ))
            })
            .collect(),
    )
}

/// The ticks to save: `loaded` in order, then each `scheduled` tick whose position and type
/// are not already there (vanilla's `hasScheduledTick` check).
pub fn merge(
    loaded: Vec<SavedTick>,
    scheduled: impl IntoIterator<Item = SavedTick>,
) -> Vec<SavedTick> {
    let mut ticks = loaded;
    for tick in scheduled {
        if !ticks.iter().any(|t| t.pos == tick.pos && t.id == tick.id) {
            ticks.push(tick);
        }
    }
    ticks
}

/// Replaces both tick lists of a stored chunk root with what vanilla would load from them
/// (only the lists that are present).
pub(super) fn normalise(root: &mut Compound, pos: ChunkPos) {
    for kind in [TickKind::Block, TickKind::Fluid] {
        if root.contains_key(kind.key()) {
            let ticks = read(root.get(kind.key()), pos, kind);
            root.insert(kind.key(), write(&ticks, kind));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::many_single_char_names)] // the saved keys
    fn tick(id: &str, x: i32, y: i32, z: i32, t: i32, p: i32) -> Tag {
        Tag::Compound(
            Compound::new()
                .with("i", id)
                .with("x", x)
                .with("y", y)
                .with("z", z)
                .with("t", t)
                .with("p", p),
        )
    }

    fn block(name: &str) -> u32 {
        TickKind::Block.id_of(name).unwrap()
    }

    #[test]
    fn reads_like_vanilla() {
        let list = Tag::List(vec![
            tick("minecraft:sand", 1, 64, 2, 3, 0),
            tick("sand", 15, -64, 15, 0, 9),
            tick("minecraft:not_a_block", 1, 64, 2, 1, 0),
            tick("minecraft:sand", 16, 64, 2, 1, 0),
            Tag::Int(5),
            tick("minecraft:water", 1, 64, 2, 1, 0),
        ]);
        let ticks = read(Some(&list), ChunkPos::new(0, 0), TickKind::Block);
        assert_eq!(
            ticks,
            [
                SavedTick {
                    id: block("minecraft:sand"),
                    pos: BlockPos::new(1, 64, 2),
                    delay: 3,
                    priority: 0,
                },
                SavedTick {
                    id: block("minecraft:sand"),
                    pos: BlockPos::new(15, -64, 15),
                    delay: 0,
                    priority: 3,
                },
                SavedTick {
                    id: block("minecraft:water"),
                    pos: BlockPos::new(1, 64, 2),
                    delay: 1,
                    priority: 0,
                },
            ]
        );
        let fluids = read(Some(&list), ChunkPos::new(0, 0), TickKind::Fluid);
        assert_eq!(fluids.len(), 1, "only minecraft:water is a fluid");
        // `minecraft:water` is fluid 2 (`flowing_water` is 1).
        assert_eq!(fluids[0].id, 2);
        assert_eq!(TickKind::Fluid.name_of(1), Some("minecraft:flowing_water"));
        assert!(read(None, ChunkPos::new(0, 0), TickKind::Block).is_empty());
        assert!(read(Some(&Tag::Int(1)), ChunkPos::new(0, 0), TickKind::Block).is_empty());
    }

    #[test]
    fn writes_vanillas_keys_and_round_trips() {
        let list = Tag::List(vec![tick("minecraft:lava", -1, 10, -16, 20, -1)]);
        let ticks = read(Some(&list), ChunkPos::new(-1, -1), TickKind::Fluid);
        assert_eq!(write(&ticks, TickKind::Fluid), list);
        let unnamed = SavedTick {
            id: u32::MAX,
            ..ticks[0].clone()
        };
        assert_eq!(write(&[unnamed], TickKind::Fluid), Tag::List(Vec::new()));
    }

    #[test]
    fn merge_keeps_one_tick_per_position_and_type() {
        let at = |x, id: &str, delay| SavedTick {
            id: block(id),
            pos: BlockPos::new(x, 0, 0),
            delay,
            priority: 0,
        };
        let merged = merge(
            vec![at(1, "minecraft:sand", 5)],
            [
                at(1, "minecraft:sand", 2),
                at(1, "minecraft:gravel", 2),
                at(2, "minecraft:sand", 2),
            ],
        );
        assert_eq!(
            merged,
            [
                at(1, "minecraft:sand", 5),
                at(1, "minecraft:gravel", 2),
                at(2, "minecraft:sand", 2),
            ]
        );
    }

    #[test]
    fn normalise_touches_only_present_lists() {
        let mut root = Compound::new().with(
            BLOCK_TICKS,
            Tag::List(vec![tick("minecraft:sand", 40, 0, 0, 1, 0)]),
        );
        normalise(&mut root, ChunkPos::new(0, 0));
        assert_eq!(root.get(BLOCK_TICKS), Some(&Tag::List(Vec::new())));
        assert!(root.get(FLUID_TICKS).is_none());
    }
}
