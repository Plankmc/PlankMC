//! Sponges (M9 design D20, FL §1.16, spike SP2): Paper's two-phase absorption, sponge to wet
//! sponge, and wet sponges drying where water evaporates.
//!
//! A sponge absorbs when it is placed (unless it replaced a sponge) and on every neighbour
//! update. The absorption runs in two phases, as Paper runs it:
//!
//! 1. **The search, on an overlay** (`Overlay`): a breadth-first search from the sponge over
//!    the six neighbours in `Direction` order (down, up, north, south, west, east), at most 6
//!    deep, stopping once 65 nodes were accepted (the sponge counts as one). A node without
//!    water is skipped and not expanded; a water source, a waterlogged block (dried, and
//!    destroyed when it cannot survive dry) and a bubble column are picked up as a bucket
//!    would; flowing water, kelp, kelp plants, seagrass and tall seagrass become air; anything
//!    else holding water is skipped. Every write goes to the overlay, which later reads see;
//!    the world is not touched (a tick scheduled there only takes a sub-tick number).
//! 2. **The writes**, when the overlay recorded anything, in last-write order: where the real
//!    block still holds water, a bucket pickup is done for real (with its real side effects),
//!    and kelp and seagrass drop their loot when they were recorded as air; then the recorded
//!    state is written with its recorded flags (nothing happens where the block already is
//!    that state). The sponge then becomes a wet sponge with flag 2 and plays
//!    `block.sponge.absorb`.
//!
//! The writes go through the neighbour updater, so absorption nests as on Paper (SP2): when it
//! does not run inside an update run (`/setblock`, a player placement), the first write (the
//! cell below the sponge in a lake) runs its neighbour updates at once, the sponge hears it and
//! runs one complete absorption over the world as it is then; that nested call's writes are
//! collected (a run is going), so nesting stops there; it writes the wet sponge and plays the
//! sound, then the outer call finishes (cells already drained only get air again), writes the
//! wet sponge again (nothing changes) and plays the sound a second time. In a 20 × 20 × 5 lake
//! with the sponge in the middle layer that removes 70 cells with two sounds (vanilla: 66).
//!
//! A wet sponge placed where the dimension has `gameplay/water_evaporates` (the nether) dries
//! at once: sponge (flags 3), level event 2009 and `block.wet_sponge.dries`.

use std::collections::{HashSet, VecDeque};

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, ScheduledTicks};

use super::block::{is_bucket_pickup, is_waterloggable, pickup_block};
use super::bubble;
use super::hold::{self, Holder};
use super::state::{fluid_state, is_liquid_block};
use crate::blocks::BlockBehaviour;
use crate::blocks::families::state::{default_of, get_bool, is_air, name, same_block, with_bool};
use crate::blocks::sign::{play_block_sound, sound_id};
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, ContainerViewer, Direction, PlayerFacts, WorldContext, relative};

/// `SpongeBlock.MAX_DEPTH`: how deep the search goes from the sponge.
pub const MAX_DEPTH: i32 = 6;
/// The node budget of the search (`SpongeBlock.MAX_COUNT` + 1: the sponge counts).
pub const MAX_NODES: usize = 65;
/// `LevelEvent` of a wet sponge drying (the smoke).
pub const DRY_EVENT: i32 = 2009;

/// `Direction.values()`: the order the search queues neighbours.
const ALL_DIRECTIONS: [Direction; 6] = [
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

/// `SpongeBlock.onPlace`: absorbs unless the old state was already a sponge.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    if !same_block(old_state, state) {
        try_absorb_water(world, pos);
    }
}

/// `SpongeBlock.neighborChanged`: absorbs.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = state;
    try_absorb_water(world, pos);
}

/// `WetSpongeBlock.onPlace`: where water evaporates, the wet sponge becomes a sponge (flags
/// 3), then level event 2009 and the drying sound, its pitch `(1 + r · 0.2) · 0.7` from one
/// `nextFloat` of the level random.
pub fn wet_on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = state;
    if !world.context_ref().environment.water_evaporates {
        return;
    }
    let sponge = default_of("minecraft:sponge").unwrap_or(0);
    world.set_block_default(pos, sponge, UpdateFlags::ALL);
    world.context().events.push(WorldEvent::LevelEvent {
        event: DRY_EVENT,
        pos,
        data: 0,
        global: false,
        except: None,
    });
    let pitch = (1.0 + world.context().random.next_float() * 0.2) * 0.7;
    if let Some(sound) = sound_id("minecraft:block.wet_sponge.dries") {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch,
            except: None,
        });
    }
}

/// `tryAbsorbWater`: when the absorption removed anything, the wet sponge (flag 2) and the
/// sound.
fn try_absorb_water(world: &mut dyn BlockWorld, pos: BlockPos) {
    if remove_water(world, pos) {
        let wet = default_of("minecraft:wet_sponge").unwrap_or(0);
        world.set_block_default(pos, wet, UpdateFlags::CLIENTS);
        play_block_sound(world, pos, "minecraft:block.sponge.absorb");
    }
}

/// Paper's `removeWaterBreadthFirstSearch`: the search on the overlay, then the recorded
/// writes (see the module documentation). Returns whether anything was recorded.
fn remove_water(world: &mut dyn BlockWorld, start: BlockPos) -> bool {
    let mut overlay = Overlay::new(world);
    search(&mut overlay, start);
    let recorded = overlay.recorded;
    if recorded.is_empty() {
        return false;
    }
    for Recorded { pos, state, flags } in recorded {
        let real = world.state(pos);
        if fluid_state(real).is_water() {
            let picked = is_bucket_pickup(real) && pickup_block(world, pos, real).is_some();
            if !picked && !is_liquid_block(real) && is_submerged_plant(real) && is_air(state) {
                drop_resources(world, pos, real);
            }
        }
        world.set_block_default(pos, state, flags);
    }
    true
}

/// `BlockPos.breadthFirstTraversal(start, 6, 65, ...)` with the sponge's node rule.
fn search(overlay: &mut Overlay<'_>, start: BlockPos) {
    let mut queue = VecDeque::from([(start, 0)]);
    let mut visited = HashSet::new();
    let mut accepted = 0;
    while let Some((pos, depth)) = queue.pop_front() {
        if !visited.insert(pos) {
            continue;
        }
        if pos != start && !absorb(overlay, pos) {
            continue;
        }
        accepted += 1;
        if accepted >= MAX_NODES {
            return;
        }
        if depth < MAX_DEPTH {
            for direction in ALL_DIRECTIONS {
                queue.push_back((relative(pos, direction), depth + 1));
            }
        }
    }
}

/// The node rule: whether the node at `pos` is accepted (its water removed on the overlay).
fn absorb(overlay: &mut Overlay<'_>, pos: BlockPos) -> bool {
    let state = overlay.state(pos);
    if !fluid_state(state).is_water() {
        return false;
    }
    if overlay.pickup(pos, state) {
        return true;
    }
    if is_liquid_block(state) || is_submerged_plant(state) {
        overlay.record(pos, 0, UpdateFlags::ALL);
        return true;
    }
    false
}

/// Kelp, kelp plants, seagrass and tall seagrass: the plants a sponge pulls out with drops.
fn is_submerged_plant(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:kelp"
            | "minecraft:kelp_plant"
            | "minecraft:seagrass"
            | "minecraft:tall_seagrass"
    )
}

/// `Block.dropResources(state, level, pos, blockEntity)`: the loot, without the 2001 event.
fn drop_resources(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let block_entity = if crate::blocks::has_block_entity(state) {
        world.block_entity(pos).cloned()
    } else {
        None
    };
    world.context().events.push(WorldEvent::DropResources {
        pos,
        state,
        block_entity,
        breaker: None,
    });
}

/// One write the overlay recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Recorded {
    pos: BlockPos,
    state: u16,
    flags: UpdateFlags,
}

/// Paper's `BlockStateListPopulator` as the sponge uses it: a view of the world whose reads
/// see its own earlier writes, which it records (one per position, in last-write order)
/// instead of making them. Storage writes through it change nothing; ticks scheduled through
/// it are dropped (after taking their sub-tick number, as Paper's do).
struct Overlay<'w> {
    world: &'w mut dyn BlockWorld,
    recorded: Vec<Recorded>,
}

impl<'w> Overlay<'w> {
    fn new(world: &'w mut dyn BlockWorld) -> Self {
        Self {
            world,
            recorded: Vec::new(),
        }
    }

    /// `setBlock` on the overlay: records `state` at `pos`, moving the position to the end.
    fn record(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) {
        self.recorded.retain(|r| r.pos != pos);
        self.recorded.push(Recorded { pos, state, flags });
    }

    /// `BucketPickup.pickupBlock(null, overlay, pos, state)`: whether it gave a bucket.
    fn pickup(&mut self, pos: BlockPos, state: u16) -> bool {
        if is_liquid_block(state) {
            if !fluid_state(state).is_source() {
                return false;
            }
            self.record(pos, 0, UpdateFlags::ALL_IMMEDIATE);
            return true;
        }
        if bubble::is_column(state) {
            self.record(pos, 0, UpdateFlags::ALL_IMMEDIATE);
            return true;
        }
        if !is_waterloggable(state)
            || !get_bool(state, "waterlogged")
            || hold::holder(state) == Holder::Barrier
        {
            return false;
        }
        self.record(
            pos,
            with_bool(state, "waterlogged", false),
            UpdateFlags::ALL,
        );
        if !crate::blocks::families::can_survive(self.as_dyn(), state, pos) {
            // `destroyBlock` on the overlay: the current state's fluid block, flags 3.
            let current = self.state(pos);
            if !is_air(current) {
                self.record(pos, fluid_state(current).legacy_block(), UpdateFlags::ALL);
            }
        }
        true
    }
}

impl BlockWorld for Overlay<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        self.world.min_y()
    }

    fn height(&self) -> i32 {
        self.world.height()
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.is_loaded(pos)
    }

    fn state(&self, pos: BlockPos) -> u16 {
        self.recorded
            .iter()
            .find(|r| r.pos == pos)
            .map_or_else(|| self.world.state(pos), |r| r.state)
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        let _ = (pos, state);
        None
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.world.block_entity(pos)
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        let _ = pos;
        None
    }

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        let _ = pos;
        None
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        let _ = (pos, entity);
        None
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        let _ = pos;
        None
    }

    fn block_changed(&mut self, pos: BlockPos) {
        let _ = pos;
    }

    fn obstructing(&self, aabb: &Aabb) -> bool {
        self.world.obstructing(aabb)
    }

    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
        self.world.ticks(pos)
    }

    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks> {
        let _ = pos;
        None
    }

    fn game_time(&self) -> i64 {
        self.world.game_time()
    }

    fn context(&mut self) -> &mut WorldContext {
        self.world.context()
    }

    fn context_ref(&self) -> &WorldContext {
        self.world.context_ref()
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        self.world.behaviour()
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.world.chunk_at(pos)
    }

    fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        self.world.is_block_ticking(pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        self.world.container_viewers()
    }

    fn players(&self) -> &[PlayerFacts] {
        self.world.players()
    }

    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.world.meeting_point_near(center, radius)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;
    use crate::world::update_neighbours_on_block_set;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn sounds(world: &MemoryWorld, name: &str) -> usize {
        let id = sound_id(name).unwrap();
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter(|e| matches!(e, WorldEvent::Sound { sound, .. } if *sound == id))
            .count()
    }

    fn drops(world: &MemoryWorld) -> Vec<(BlockPos, u16)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|e| match e {
                WorldEvent::DropResources { pos, state, .. } => Some((*pos, *state)),
                _ => None,
            })
            .collect()
    }

    /// A 5 × 5 pool at y 64 in a stone basin: water sources, a flowing cell, kelp, seagrass and
    /// a waterlogged slab in the corners.
    fn pool() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -3..=3 {
            for z in -3..=3 {
                world.put(BlockPos::new(x, 63, z), s("stone"));
                let rim = x.abs() == 3 || z.abs() == 3;
                world.put(
                    BlockPos::new(x, 64, z),
                    if rim { s("stone") } else { s("water") },
                );
            }
        }
        world.put(BlockPos::new(2, 64, 2), sw("water", &[("level", "3")]));
        world.put(BlockPos::new(-2, 64, -2), s("kelp"));
        world.put(BlockPos::new(2, 64, -2), s("seagrass"));
        world.put(
            BlockPos::new(-2, 64, 2),
            sw("oak_slab", &[("waterlogged", "true")]),
        );
        world
    }

    #[test]
    fn sponge_small_pool() {
        let centre = BlockPos::new(0, 64, 0);
        let mut world = pool();
        world.set_block_default(centre, s("sponge"), UpdateFlags::ALL_IMMEDIATE);
        assert_eq!(world.state(centre), s("wet_sponge"));
        for x in -2..=2 {
            for z in -2..=2 {
                let pos = BlockPos::new(x, 64, z);
                let expected = if pos == centre {
                    s("wet_sponge")
                } else if (x, z) == (-2, 2) {
                    sw("oak_slab", &[("waterlogged", "false")])
                } else {
                    0
                };
                assert_eq!(world.state(pos), expected, "({x}, {z})");
            }
        }
        // The plants drop once (in the nested absorption); placed by a player outside an
        // update run, the absorption nests once: two sounds.
        let mut dropped = drops(&world);
        dropped.sort_by_key(|(pos, _)| (pos.x, pos.z));
        assert_eq!(
            dropped,
            [
                (BlockPos::new(-2, 64, -2), s("kelp")),
                (BlockPos::new(2, 64, -2), s("seagrass"))
            ]
        );
        assert_eq!(sounds(&world, "minecraft:block.sponge.absorb"), 2);

        // Inside an update run (water poured next to a dry sponge): the writes are collected,
        // the sponge is wet before they run, no nesting, one sound.
        let mut world = MemoryWorld::new();
        let sponge = BlockPos::new(0, 64, 0);
        world.put(sponge, s("sponge"));
        world.set_block_default(BlockPos::new(1, 64, 0), s("water"), UpdateFlags::ALL);
        assert_eq!(world.state(sponge), s("wet_sponge"));
        assert_eq!(world.state(BlockPos::new(1, 64, 0)), 0);
        assert_eq!(sounds(&world, "minecraft:block.sponge.absorb"), 1);

        // Nothing to absorb: the sponge stays dry and silent; a sponge replacing a sponge
        // state does not search.
        let mut world = MemoryWorld::new();
        world.set_block_default(sponge, s("sponge"), UpdateFlags::ALL);
        assert_eq!(world.state(sponge), s("sponge"));
        assert_eq!(sounds(&world, "minecraft:block.sponge.absorb"), 0);
        world.put(BlockPos::new(0, 65, 0), s("water"));
        on_place(&mut world, s("sponge"), sponge, s("sponge"));
        assert_eq!(world.state(sponge), s("sponge"));
        on_place(&mut world, s("sponge"), sponge, 0);
        assert_eq!(world.state(sponge), s("wet_sponge"));
    }

    /// SP2's capture of the cells Paper removes (layers dy = +2 .. -2, rows north to south,
    /// columns west to east, `.` removed, `S` the sponge).
    const PAPER: [[&str; 9]; 5] = [
        [
            "~~~~~~~~~",
            "~~~~~~~~~",
            "~~~~.~~~~",
            "~~~...~~~",
            "~~~...~~~",
            "~~~...~~~",
            "~~~~.~~~~",
            "~~~~~~~~~",
            "~~~~~~~~~",
        ],
        [
            "~~~~~~~~~",
            "~~~~~~~~~",
            "~~~~.~~~~",
            "~~~...~~~",
            "~~.....~~",
            "~~~...~~~",
            "~~~~.~~~~",
            "~~~~~~~~~",
            "~~~~~~~~~",
        ],
        [
            "~~~~~~~~~",
            "~~~~.~~~~",
            "~~~...~~~",
            "~~.....~~",
            "~...S...~",
            "~~.....~~",
            "~~~...~~~",
            "~~~~.~~~~",
            "~~~~~~~~~",
        ],
        [
            "~~~~~~~~~",
            "~~~~~~~~~",
            "~~~~.~~~~",
            "~~~...~~~",
            "~~.....~~",
            "~~~...~~~",
            "~~~~.~~~~",
            "~~~~~~~~~",
            "~~~~~~~~~",
        ],
        [
            "~~~~~~~~~",
            "~~~~~~~~~",
            "~~~~.~~~~",
            "~~~...~~~",
            "~~~...~~~",
            "~~~~.~~~~",
            "~~~~.~~~~",
            "~~~~~~~~~",
            "~~~~~~~~~",
        ],
    ];

    /// The positions [`PAPER`] marks removed around `sponge`.
    fn paper_set(sponge: BlockPos) -> BTreeSet<(i32, i32, i32)> {
        let mut expected = BTreeSet::new();
        for (layer, rows) in PAPER.iter().enumerate() {
            let dy = 2 - i32::try_from(layer).unwrap();
            for (row, line) in rows.iter().enumerate() {
                let dz = i32::try_from(row).unwrap() - 4;
                for (column, cell) in line.chars().enumerate() {
                    let dx = i32::try_from(column).unwrap() - 4;
                    if cell == '.' {
                        expected.insert((sponge.x + dx, sponge.y + dy, sponge.z + dz));
                    }
                }
            }
        }
        expected
    }

    #[test]
    fn sponge_big_lake_paper_set() {
        // SP2: water x -40..-21, y -60..-56, z 20..39 in a stone box, the sponge at
        // (-31, -58, 29). Paper removes 70 cells with two sounds, by `/setblock` and by a
        // player alike.
        let sponge = BlockPos::new(-31, -58, 29);
        let expected = paper_set(sponge);
        assert_eq!(expected.len(), 70);

        let lake = || {
            let mut world = MemoryWorld::new();
            for x in -41..=-20 {
                for z in 19..=40 {
                    world.put(BlockPos::new(x, -61, z), s("stone"));
                    for y in -60..=-56 {
                        let inside = (-40..=-21).contains(&x) && (20..=39).contains(&z);
                        let state = if inside { s("water") } else { s("stone") };
                        world.put(BlockPos::new(x, y, z), state);
                    }
                }
            }
            world
        };
        let removed = |world: &MemoryWorld| {
            let mut removed = BTreeSet::new();
            for x in -40..=-21 {
                for y in -60..=-56 {
                    for z in 20..=39 {
                        if world.state(BlockPos::new(x, y, z)) == 0 {
                            removed.insert((x, y, z));
                        }
                    }
                }
            }
            removed
        };

        // `/setblock`: flag 2, then the neighbours hear the new block.
        let mut world = lake();
        let old = world.state(sponge);
        world.set_block_default(sponge, s("sponge"), UpdateFlags::CLIENTS);
        update_neighbours_on_block_set(&mut world, sponge, old);
        assert_eq!(removed(&world), expected);
        assert_eq!(world.state(sponge), s("wet_sponge"));
        assert_eq!(sounds(&world, "minecraft:block.sponge.absorb"), 2);

        // A player: flags 11, the same.
        let mut world = lake();
        world.set_block_default(sponge, s("sponge"), UpdateFlags::ALL_IMMEDIATE);
        assert_eq!(removed(&world), expected);
        assert_eq!(world.state(sponge), s("wet_sponge"));
        assert_eq!(sounds(&world, "minecraft:block.sponge.absorb"), 2);
    }

    #[test]
    fn overlay_reads_its_writes_and_dries_waterlogged_blocks() {
        // One pass on the overlay leaves the world as it is; the second write of a position
        // moves it to the end.
        let mut world = pool();
        let before: Vec<u16> = (-3..=3)
            .flat_map(|x| (-3..=3).map(move |z| (x, z)))
            .map(|(x, z)| world.state(BlockPos::new(x, 64, z)))
            .collect();
        let mut overlay = Overlay::new(&mut world);
        search(&mut overlay, BlockPos::new(0, 64, 0));
        let recorded = overlay.recorded.clone();
        overlay.record(recorded[0].pos, 0, UpdateFlags::ALL);
        assert_eq!(overlay.recorded.last().unwrap().pos, recorded[0].pos);
        assert_eq!(overlay.recorded.len(), recorded.len());
        assert_eq!(
            recorded.len(),
            24,
            "every cell of the pool but the sponge's"
        );
        // Sources picked up with flags 11, flowing water and plants with flags 3.
        let flags_at = |x, z| {
            recorded
                .iter()
                .find(|r| r.pos == BlockPos::new(x, 64, z))
                .map(|r| (r.state, r.flags))
        };
        assert_eq!(flags_at(0, -1), Some((0, UpdateFlags::ALL_IMMEDIATE)));
        assert_eq!(flags_at(2, 2), Some((0, UpdateFlags::ALL)));
        assert_eq!(flags_at(-2, -2), Some((0, UpdateFlags::ALL)));
        assert_eq!(
            flags_at(-2, 2),
            Some((
                sw("oak_slab", &[("waterlogged", "false")]),
                UpdateFlags::ALL
            ))
        );
        let after: Vec<u16> = (-3..=3)
            .flat_map(|x| (-3..=3).map(move |z| (x, z)))
            .map(|(x, z)| world.state(BlockPos::new(x, 64, z)))
            .collect();
        assert_eq!(before, after);
        // The first recorded node is the first the search accepted: north of the sponge (the
        // cell below is stone).
        assert_eq!(recorded[0].pos, BlockPos::new(0, 64, -1));

        // A waterlogged block that cannot survive dry would be destroyed: its fluid block, air.
        // A waterlogged barrier is skipped (no user).
        let mut world = MemoryWorld::new();
        let pickle = sw("sea_pickle", &[("waterlogged", "true"), ("pickles", "1")]);
        world.put(BlockPos::new(1, 64, 0), pickle);
        world.put(
            BlockPos::new(-1, 64, 0),
            sw("barrier", &[("waterlogged", "true")]),
        );
        let mut overlay = Overlay::new(&mut world);
        search(&mut overlay, BlockPos::new(0, 64, 0));
        assert_eq!(
            overlay.recorded,
            [Recorded {
                pos: BlockPos::new(1, 64, 0),
                state: 0,
                flags: UpdateFlags::ALL
            }]
        );
    }

    #[test]
    fn wet_sponge_dries_where_evaporating() {
        let pos = BlockPos::new(0, 64, 0);
        // The overworld: a wet sponge stays wet.
        let mut world = MemoryWorld::new();
        world.set_block_default(pos, s("wet_sponge"), UpdateFlags::ALL);
        assert_eq!(world.state(pos), s("wet_sponge"));
        assert_eq!(sounds(&world, "minecraft:block.wet_sponge.dries"), 0);

        // Where water evaporates: sponge, 2009, the sound with a level-random pitch.
        let mut world = MemoryWorld::new();
        world.context().environment.water_evaporates = true;
        world.context().random = LegacyRandom::new(42);
        let mut random = LegacyRandom::new(42);
        let pitch = (1.0 + random.next_float() * 0.2) * 0.7;
        world.set_block_default(pos, s("wet_sponge"), UpdateFlags::ALL);
        assert_eq!(world.state(pos), s("sponge"));
        let events: Vec<WorldEvent> = world.context().events.drain().collect();
        let dried = events
            .iter()
            .position(|e| matches!(e, WorldEvent::LevelEvent { event: 2009, pos: p, data: 0, .. } if *p == pos))
            .unwrap();
        let sound = sound_id("minecraft:block.wet_sponge.dries").unwrap();
        let heard = events
            .iter()
            .position(|e| {
                matches!(e, WorldEvent::Sound { sound: id, volume, pitch: p, .. }
                    if *id == sound && (*volume - 1.0).abs() < f32::EPSILON && p.to_bits() == pitch.to_bits())
            })
            .unwrap();
        assert!(dried < heard, "the event, then the sound");
        assert_eq!(world.context_ref().random, random);

        // A sponge that absorbs there turns wet (flag 2 still runs `onPlace`) and dries back.
        let mut world = MemoryWorld::new();
        world.context().environment.water_evaporates = true;
        world.put(BlockPos::new(1, 64, 0), s("water"));
        world.set_block_default(pos, s("sponge"), UpdateFlags::ALL_IMMEDIATE);
        assert_eq!(world.state(pos), s("sponge"));
        assert_eq!(world.state(BlockPos::new(1, 64, 0)), 0);
        assert_eq!(sounds(&world, "minecraft:block.wet_sponge.dries"), 1);
    }
}
