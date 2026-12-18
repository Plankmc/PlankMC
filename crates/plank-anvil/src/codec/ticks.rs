//! Scheduled block and fluid ticks in chunk NBT: `block_ticks` and `fluid_ticks` (M7 design
//! D9, M9 design D3).
//!
//! Each list holds vanilla's saved ticks, `{i: <id>, x, y, z, t: <delay>, p: <priority>}`
//! (`SavedTick`). Loading reads them the way vanilla's `SavedTick.loadTickList` does (a tick
//! whose id is not a block, or fluid, or whose position lies in another chunk is dropped; a
//! priority outside -3..=3 is clamped like `TickPriority.byValue`) into the chunk's tick
//! containers as their pending lists ([`load`]). Saving writes each container's
//! [`TickList::pack`] at the save's game time ([`store`]): the pending ticks exactly as loaded,
//! then the queued ticks by sub-tick with `t = trigger − now`.
//!
//! Tick types are numeric in memory: an id names a `minecraft:block` registry entry in
//! `block_ticks` and a `minecraft:fluid` entry in `fluid_ticks`. Both names follow the running
//! version's registry. The canonical 26.4 fluid table has one water and one lava entry; the
//! 26.3 saved names `flowing_water`/`flowing_lava` read as their canonical water/lava ids only
//! in a 26.3 session (the fluid state decides source vs flowing), and 26.4 treats them as
//! unknown. Names exist only here: [`read`] maps each name to its registry id (unknown names
//! are dropped, as vanilla drops them) and [`write()`] maps the ids back (an id with no name
//! is left out).
//!
//! The stored lists also stay in the chunk's carried root, normalised to what vanilla would
//! load; they are never written back: [`store`] replaces both keys with the containers' packs.

use plank_data::registry::static_registry;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{ScheduledTicks, TickList};

use super::parse_identifier;

pub use plank_world::SavedTick;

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

    /// The registry id of `name` (canonical) in this kind's registry, when the running
    /// version knows it.
    pub fn id_of(self, name: &str) -> Option<u32> {
        match self {
            Self::Block => plank_data::blocks::block_in_version(name)
                .and_then(|b| plank_data::blocks::block_index(b.default_state))
                .and_then(|index| u32::try_from(index).ok()),
            Self::Fluid => {
                let registry = static_registry("minecraft:fluid")?;
                if let Some(id) = registry.id_of(name) {
                    return Some(id);
                }
                if plank_data::game_data::current() != plank_data::GameVersion::V26_3 {
                    return None;
                }
                // 26.3 stored `flowing_water`/`flowing_lava`; 26.4 folded them into the
                // source fluid entry and carries the level in the state.
                let canonical = plank_data::translation::LEGACY
                    .iter()
                    .find(|entry| entry.registry == "minecraft:fluid" && entry.entry == name)?
                    .canonical
                    .first()?;
                registry.id_of(canonical)
            }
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

    /// This kind's container of a chunk.
    fn list(self, ticks: &ScheduledTicks) -> &TickList {
        match self {
            Self::Block => &ticks.blocks,
            Self::Fluid => &ticks.fluids,
        }
    }
}

/// Reads a tick list of chunk `pos` like vanilla's `SavedTick.loadTickList`: elements that are
/// not compounds, unknown ids and positions in other chunks are dropped; numbers are read
/// leniently (missing ones are 0). Duplicates are kept, in order.
pub fn read(tag: Option<&Tag>, pos: ChunkPos, kind: TickKind) -> Vec<SavedTick> {
    let Some(Tag::List(items)) = tag else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|tick| {
            let name = parse_identifier(tick.string("i")?)?;
            let id = kind.id_of(&name)?;
            let flowing = kind == TickKind::Fluid && is_legacy_flowing(&name);
            let at = BlockPos::new(
                tick.int("x").unwrap_or(0),
                tick.int("y").unwrap_or(0),
                tick.int("z").unwrap_or(0),
            );
            (at.chunk() == pos).then(|| SavedTick {
                kind: id,
                pos: at,
                delay: tick.int("t").unwrap_or(0),
                priority: tick.int("p").unwrap_or(0).clamp(MIN_PRIORITY, MAX_PRIORITY),
                flowing,
            })
        })
        .collect()
}

/// A tick list of `kind` as vanilla's `SavedTick.save` writes it. A tick whose id names no
/// entry of the kind's registry cannot be named and is left out (vanilla could not load it).
pub fn write(ticks: &[SavedTick], kind: TickKind) -> Tag {
    let legacy = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    Tag::List(
        ticks
            .iter()
            .filter_map(|tick| {
                let name = match kind {
                    TickKind::Fluid if legacy => legacy_fluid_name(tick.kind, tick.flowing)
                        .or_else(|| kind.name_of(tick.kind))?,
                    TickKind::Fluid | TickKind::Block => kind.name_of(tick.kind)?,
                };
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

/// The 26.3 fluid tick name (which has separate source and flowing entries); `None` when the
/// canonical id is not water or lava.
fn legacy_fluid_name(id: u32, flowing: bool) -> Option<&'static str> {
    if !flowing {
        return TickKind::Fluid.name_of(id);
    }
    match TickKind::Fluid.name_of(id)? {
        "minecraft:water" => Some("minecraft:flowing_water"),
        "minecraft:lava" => Some("minecraft:flowing_lava"),
        _ => None,
    }
}

/// Whether `name` (a stored fluid tick id) is one of 26.3's flowing entries.
fn is_legacy_flowing(name: &str) -> bool {
    matches!(name, "minecraft:flowing_water" | "minecraft:flowing_lava")
}

/// The tick containers of a stored chunk root found in the slot of `pos`: both lists read
/// like vanilla ([`read`]) become the pending lists ([`TickList::from_saved`]). The lists the
/// root holds are replaced by their normalised form (only the lists that are present).
pub fn load(root: &mut Compound, pos: ChunkPos) -> ScheduledTicks {
    let mut lists = [TickKind::Block, TickKind::Fluid].map(|kind| {
        let ticks = read(root.get(kind.key()), pos, kind);
        if root.contains_key(kind.key()) {
            root.insert(kind.key(), write(&ticks, kind));
        }
        ticks
    });
    ScheduledTicks {
        blocks: TickList::from_saved(std::mem::take(&mut lists[0])),
        fluids: TickList::from_saved(std::mem::take(&mut lists[1])),
    }
}

/// Writes both tick lists of a chunk into `root`, each the container's
/// [`TickList::pack`] at `game_time` (vanilla packs with the level's game time on autosave,
/// `save-all` and unload). Both keys are always written, empty lists included; a key already
/// in `root` keeps its position.
pub fn store(root: &mut Compound, ticks: &ScheduledTicks, game_time: i64) {
    for kind in [TickKind::Block, TickKind::Fluid] {
        root.insert(kind.key(), write(&kind.list(ticks).pack(game_time), kind));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_world::ScheduledTick;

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
                    kind: block("minecraft:sand"),
                    pos: BlockPos::new(1, 64, 2),
                    delay: 3,
                    priority: 0,
                    flowing: false,
                },
                SavedTick {
                    kind: block("minecraft:sand"),
                    pos: BlockPos::new(15, -64, 15),
                    delay: 0,
                    priority: 3,
                    flowing: false,
                },
                SavedTick {
                    kind: block("minecraft:water"),
                    pos: BlockPos::new(1, 64, 2),
                    delay: 1,
                    priority: 0,
                    flowing: false,
                },
            ]
        );
        let fluids = read(Some(&list), ChunkPos::new(0, 0), TickKind::Fluid);
        assert_eq!(fluids.len(), 1, "only minecraft:water is a fluid");
        let water = TickKind::Fluid.id_of("minecraft:water").unwrap();
        let lava = TickKind::Fluid.id_of("minecraft:lava").unwrap();
        assert_eq!(fluids[0].kind, water);
        assert_eq!(TickKind::Fluid.name_of(water), Some("minecraft:water"));
        assert_eq!(TickKind::Fluid.name_of(lava), Some("minecraft:lava"));
        // The 26.3 flowing names read as the canonical source entries.
        assert_eq!(
            TickKind::Fluid.id_of("minecraft:flowing_water"),
            Some(water)
        );
        assert_eq!(TickKind::Fluid.id_of("minecraft:flowing_lava"), Some(lava));
        assert!(read(None, ChunkPos::new(0, 0), TickKind::Block).is_empty());
        assert!(read(Some(&Tag::Int(1)), ChunkPos::new(0, 0), TickKind::Block).is_empty());
    }

    /// A block only 26.4 has is an unknown tick in a 26.3 session; the flowing fluid names
    /// are 26.3-only and unknown in 26.4, as in the official registries.
    #[test]
    fn tick_names_follow_the_running_version() {
        use plank_data::GameVersion;
        use plank_data::game_data::with_version;

        with_version(GameVersion::V26_3, || {
            assert_eq!(TickKind::Block.id_of("minecraft:brittle_ice"), None);
            assert!(TickKind::Block.id_of("minecraft:sand").is_some());
            let water = TickKind::Fluid.id_of("minecraft:water").unwrap();
            let lava = TickKind::Fluid.id_of("minecraft:lava").unwrap();
            assert_eq!(
                TickKind::Fluid.id_of("minecraft:flowing_water"),
                Some(water)
            );
            assert_eq!(TickKind::Fluid.id_of("minecraft:flowing_lava"), Some(lava));
        });
        with_version(GameVersion::V26_4, || {
            assert!(TickKind::Block.id_of("minecraft:brittle_ice").is_some());
            assert_eq!(TickKind::Fluid.id_of("minecraft:flowing_water"), None);
            assert_eq!(TickKind::Fluid.id_of("minecraft:flowing_lava"), None);
            let legacy = Tag::List(vec![tick("minecraft:flowing_water", 1, 64, 2, 1, 0)]);
            assert!(
                read(Some(&legacy), ChunkPos::new(0, 0), TickKind::Fluid).is_empty(),
                "26.4 does not know the flowing fluid names"
            );
        });
    }

    #[test]
    fn writes_vanillas_keys_and_round_trips() {
        let list = Tag::List(vec![tick("minecraft:lava", -1, 10, -16, 20, -1)]);
        let ticks = read(Some(&list), ChunkPos::new(-1, -1), TickKind::Fluid);
        assert_eq!(write(&ticks, TickKind::Fluid), list);
        let unnamed = SavedTick {
            kind: u32::MAX,
            ..ticks[0].clone()
        };
        assert_eq!(write(&[unnamed], TickKind::Fluid), Tag::List(Vec::new()));
    }

    #[test]
    fn load_fills_pending_lists_and_normalises_present_keys() {
        let mut root = Compound::new().with(
            BLOCK_TICKS,
            Tag::List(vec![
                tick("minecraft:sand", 40, 0, 0, 1, 0),
                tick("gravel", 3, 0, 4, 2, -9),
                tick("gravel", 3, 0, 4, 5, 0),
            ]),
        );
        let ticks = load(&mut root, ChunkPos::new(0, 0));
        // Duplicates are kept; the tick in another chunk is gone.
        let pending: Vec<(u32, i32, i32)> = ticks
            .blocks
            .loaded()
            .iter()
            .map(|t| (t.kind, t.delay, t.priority))
            .collect();
        let gravel = block("minecraft:gravel");
        assert_eq!(pending, [(gravel, 2, -3), (gravel, 5, 0)]);
        assert!(ticks.blocks.has(BlockPos::new(3, 0, 4), gravel));
        assert!(ticks.fluids.is_empty());
        assert_eq!(
            root.get(BLOCK_TICKS),
            Some(&Tag::List(vec![
                tick("minecraft:gravel", 3, 0, 4, 2, -3),
                tick("minecraft:gravel", 3, 0, 4, 5, 0),
            ]))
        );
        assert!(root.get(FLUID_TICKS).is_none());
    }

    #[test]
    fn store_writes_packs_at_the_game_time() {
        let mut ticks = ScheduledTicks::new();
        let water = TickKind::Fluid.id_of("minecraft:water").unwrap();
        let lava = TickKind::Fluid.id_of("minecraft:lava").unwrap();
        ticks.fluids = TickList::from_saved(vec![SavedTick {
            kind: water,
            pos: BlockPos::new(1, 2, 3),
            delay: 4,
            priority: 0,
            flowing: false,
        }]);
        ticks.fluids.schedule(ScheduledTick {
            kind: lava,
            pos: BlockPos::new(1, 2, 4),
            trigger_tick: 100,
            priority: 0,
            sub_tick_order: 7,
            flowing: false,
        });
        let mut root = Compound::new().with(FLUID_TICKS, 5i32).with("other", 1i32);
        store(&mut root, &ticks, 90);
        let keys: Vec<&str> = root.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, [FLUID_TICKS, "other", BLOCK_TICKS]);
        assert_eq!(root.get(BLOCK_TICKS), Some(&Tag::List(Vec::new())));
        assert_eq!(
            root.get(FLUID_TICKS),
            Some(&Tag::List(vec![
                tick("minecraft:water", 1, 2, 3, 4, 0),
                tick("minecraft:lava", 1, 2, 4, 10, 0),
            ]))
        );
    }
}
