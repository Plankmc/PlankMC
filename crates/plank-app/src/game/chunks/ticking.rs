//! Ticking levels (M9 design D5, amended after spike S5): which chunks are entity ticking (an
//! ordered list) and block ticking (a set).
//!
//! Each player has a tick distance `T = min(simulation-distance, view-distance)` around their
//! chunk `c` (the centre of their load tickets):
//!
//! * a chunk is **entity ticking** when its Chebyshev distance to `c` is at most `T` and every
//!   chunk within Chebyshev 2 of it (its 5×5 neighbourhood) is `Ready` and lit, Plank's form of
//!   the FULL status Paper's tick ticket waits for;
//! * a chunk is **block ticking** when it is entity ticking or next to (Chebyshev 1) an
//!   entity-ticking chunk: Paper's ticket levels spread one ring out.
//!
//! Plank's load area (R70: the square Chebyshev ≤ view distance + 2 around each player) holds
//! the 5×5 neighbourhood of every chunk within `T` of the player, so once the area is loaded and
//! lit the levels are Paper's squares (S5): entity ticking is Chebyshev ≤ `T`, block ticking
//! Chebyshev ≤ `T + 1` (pinned by the `geometry_tables` test). Paper keeps the same square loaded
//! (its FULL area is Chebyshev ≤ view distance + 2).
//!
//! The entity-ticking chunks form a list in Paper's order: a reference list that appends and
//! removes by moving its last entry into the hole. One update first removes the chunks that
//! left, in ascending packed-key order ([`ChunkPos::pack`]), then appends the new ones nearest
//! first: Paper's player chunk loader hands out its tick tickets in the order of the squared
//! Euclidean distance between a chunk and the player's chunk, so the chunks around a player
//! join its list from the centre outwards (ties in packed-key order). Natural spawning walks
//! the list in that order under per-player caps, so the order decides where mobs appear.
//! Random ticks and the precipitation trigger walk the whole list (step 5c): the official
//! `tickChunks` runs `tickChunk` (precipitation, then block and fluid random ticks) over every
//! entity-ticking chunk of the simulation tracker, whatever ticket holds it there — player's,
//! `forced`, `portal`, `ender_pearl` or `dragon` — and Paper walks its entity-ticking
//! reference list the same way. Natural spawning is the exception: the official pass collects
//! only chunks a player is close enough to spawn at, and Plank's scheduler keeps that
//! player gate over the same list.
//! Item entities tick in entity-ticking chunks (this replaces M7's "3×3 Ready" rule). Block
//! ticking gates scheduled ticks, block events and block-entity tickers.
//!
//! The levels are recomputed at step 5b ([`ChunkManager::update_ticking`]) when a player
//! joined, left or changed chunk, the tick distance changed, or a holder became `Ready`, was
//! lit or unloaded ([`ChunkTransition`](super::ChunkTransition)). A chunk whose holder is not
//! `Ready` ticks nowhere, also between its unload (step 5) and the next update. Paper's
//! one-tick delayed release of tick tickets is not modelled: a chunk stops ticking at the update
//! after the player leaves (known difference).
//!
//! M10b (design B22), corrected to the official simulation tracker: an `ender_pearl` or
//! `forced` ticket (ticket level 31) simulates its centre like a player's with distance 0 —
//! the centre chunk is entity ticking once its 5×5 neighbourhood (the ticket's own load
//! square) is `Ready` and lit, and block ticking spreads one ring out from it — and a
//! `portal` ticket (level 30) simulates its centre and ring. Those chunks are in the one
//! entity-ticking list above, so random ticks and the precipitation trigger walk them too.
//! The ticket centres are part of the update's inputs, so a ticket that appears or expires
//! recomputes the levels.

use plank_ports::ConnectionId;
use plank_types::ChunkPos;
use rustc_hash::{FxHashMap, FxHashSet};

use super::ChunkManager;
use super::holder::ChunkHolder;

/// How far around an entity-ticking chunk the holders must be `Ready` and lit (Paper: the
/// entity-ticking ticket level 31 is two levels below FULL, 33).
const NEIGHBOURHOOD: i32 = 2;

/// The inputs of a ticking update: the tick distance, the player centres, the level-31 ticket
/// centres (`ender_pearl` and `forced`), the level-30 `portal` centres and the `dragon`
/// centre.
type TickingInputs = (
    i32,
    Vec<ChunkPos>,
    Vec<ChunkPos>,
    Vec<ChunkPos>,
    Vec<ChunkPos>,
);

/// The ticking levels of one level's chunks; see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct TickingAreas {
    /// Every entity-ticking chunk (player and ticket centres alike), in Paper's list order.
    entity_ticking: Vec<ChunkPos>,
    /// The index of each entity-ticking chunk in [`TickingAreas::entity_ticking`].
    entity_index: FxHashMap<ChunkPos, usize>,
    /// The block-ticking chunks (entity ticking included).
    block_ticking: FxHashSet<ChunkPos>,
    /// The chunks that were block ticking at least once since their holder became `Ready`:
    /// their saved ticks were unpacked.
    started: FxHashSet<ChunkPos>,
    /// The inputs of the last update (tick distance, player centres in connection order, the
    /// `ender_pearl` ticket centres in packed-key order, the `portal` ones too).
    inputs: Option<TickingInputs>,
}

impl TickingAreas {
    /// Every entity-ticking chunk, in list order (random ticks walk them in this order).
    pub fn entity_ticking(&self) -> &[ChunkPos] {
        &self.entity_ticking
    }

    /// Whether the chunk at `pos` is block ticking: scheduled ticks, block events and
    /// block-entity tickers run there.
    pub fn is_block_ticking(
        &self,
        holders: &FxHashMap<ChunkPos, ChunkHolder>,
        pos: ChunkPos,
    ) -> bool {
        self.block_ticking.contains(&pos) && is_ready(holders, pos)
    }

    /// Whether the chunk at `pos` is entity ticking: random ticks, the precipitation trigger
    /// and item entities run there.
    pub fn is_entity_ticking(
        &self,
        holders: &FxHashMap<ChunkPos, ChunkHolder>,
        pos: ChunkPos,
    ) -> bool {
        self.entity_index.contains_key(&pos) && is_ready(holders, pos)
    }

    /// The holder at `pos` unloaded: when the chunk is loaded again, its saved ticks unpack the
    /// first time it is block ticking again.
    pub fn forget(&mut self, pos: ChunkPos) {
        self.started.remove(&pos);
    }

    /// Recomputes the levels for players at `centers` with tick distance `distance` when the
    /// inputs changed since the last update or `changed` says a holder changed; `lit` tells
    /// whether a holder is `Ready` and lit. Returns the chunks that are block ticking for the
    /// first time since their holder became `Ready` (their saved ticks unpack now), in
    /// ascending packed-key order.
    #[cfg(test)]
    pub fn update(
        &mut self,
        centers: Vec<ChunkPos>,
        distance: i32,
        changed: bool,
        lit: impl Fn(ChunkPos) -> bool,
    ) -> Vec<ChunkPos> {
        self.update_with_tickets(
            centers,
            (Vec::new(), Vec::new(), Vec::new()),
            distance,
            changed,
            lit,
        )
    }

    /// [`TickingAreas::update`] with the centres of the level-31 tickets (`tickets.0`:
    /// `ender_pearl` and `forced`, packed-key order), each simulated with distance 0 (B22),
    /// of the `portal` tickets (`tickets.1`), each simulated with distance 1 (ticket level
    /// 30, M12 Q2), and of the `dragon` ticket (`tickets.2`), simulated with distance 7
    /// (ticket level 24, radius 9).
    pub fn update_with_tickets(
        &mut self,
        centers: Vec<ChunkPos>,
        tickets: (Vec<ChunkPos>, Vec<ChunkPos>, Vec<ChunkPos>),
        distance: i32,
        changed: bool,
        lit: impl Fn(ChunkPos) -> bool,
    ) -> Vec<ChunkPos> {
        let inputs = (distance, centers, tickets.0, tickets.1, tickets.2);
        if !changed && self.inputs.as_ref() == Some(&inputs) {
            return Vec::new();
        }
        // One simulation set, whatever ticket holds a chunk there: the players' squares and
        // the ticket squares (level 31 centres, level 30 portal centre and ring) join the one
        // list random ticks walk.
        let mut entity = entity_ticking_set(&inputs.1, distance, &lit);
        entity.extend(entity_ticking_set(&inputs.2, 0, &lit));
        entity.extend(entity_ticking_set(&inputs.3, 1, &lit));
        entity.extend(entity_ticking_set(
            &inputs.4,
            super::tickets::DRAGON_TICKET_ENTITY_DISTANCE,
            &lit,
        ));
        self.block_ticking = block_ticking_set(&entity);
        let mut centres = inputs.1.clone();
        centres.extend(inputs.2.iter().copied());
        centres.extend(inputs.3.iter().copied());
        centres.extend(inputs.4.iter().copied());
        self.update_entity_list(&entity, &centres);
        self.inputs = Some(inputs);
        let mut started: Vec<ChunkPos> = self
            .block_ticking
            .iter()
            .filter(|pos| !self.started.contains(pos))
            .copied()
            .collect();
        started.sort_unstable_by_key(|pos| pos.pack());
        self.started.extend(started.iter().copied());
        started
    }

    /// Brings the entity-ticking list to `entity`: the chunks that left are swap-removed in
    /// ascending packed-key order, then the new ones appended in the order of their squared
    /// Euclidean distance to the nearest simulation centre in `centers` (a player centre or
    /// a ticket centre; Paper's loader queue order for player chunks), ties in ascending
    /// packed-key order.
    fn update_entity_list(&mut self, entity: &FxHashSet<ChunkPos>, centers: &[ChunkPos]) {
        let mut left: Vec<ChunkPos> = self
            .entity_ticking
            .iter()
            .filter(|pos| !entity.contains(pos))
            .copied()
            .collect();
        left.sort_unstable_by_key(|pos| pos.pack());
        for pos in left {
            let Some(index) = self.entity_index.remove(&pos) else {
                continue;
            };
            self.entity_ticking.swap_remove(index);
            if let Some(moved) = self.entity_ticking.get(index) {
                self.entity_index.insert(*moved, index);
            }
        }
        let mut joined: Vec<ChunkPos> = entity
            .iter()
            .filter(|pos| !self.entity_index.contains_key(pos))
            .copied()
            .collect();
        joined.sort_unstable_by_key(|pos| (loader_distance(*pos, centers), pos.pack()));
        for pos in joined {
            self.entity_index.insert(pos, self.entity_ticking.len());
            self.entity_ticking.push(pos);
        }
    }
}

/// The squared Euclidean distance in chunks from `pos` to the nearest of `centers` (the key of
/// Paper's player chunk loader queues); `i64::MAX` without centres.
fn loader_distance(pos: ChunkPos, centers: &[ChunkPos]) -> i64 {
    centers
        .iter()
        .map(|center| {
            let dx = i64::from(pos.x) - i64::from(center.x);
            let dz = i64::from(pos.z) - i64::from(center.z);
            dx * dx + dz * dz
        })
        .min()
        .unwrap_or(i64::MAX)
}

/// Whether the holder at `pos` is `Ready`.
fn is_ready(holders: &FxHashMap<ChunkPos, ChunkHolder>, pos: ChunkPos) -> bool {
    holders.get(&pos).is_some_and(ChunkHolder::is_ready)
}

/// The entity-ticking chunks of players at `centers` with tick distance `distance`: within
/// Chebyshev `distance` of a centre, with the whole 5×5 neighbourhood `lit`.
pub(crate) fn entity_ticking_set(
    centers: &[ChunkPos],
    distance: i32,
    lit: impl Fn(ChunkPos) -> bool,
) -> FxHashSet<ChunkPos> {
    let mut entity = FxHashSet::default();
    if distance < 0 {
        return entity;
    }
    for &center in centers {
        let grid = LitGrid::around(center, distance + NEIGHBOURHOOD, &lit);
        for dx in -distance..=distance {
            for dz in -distance..=distance {
                if grid.all_lit(dx, dz, NEIGHBOURHOOD) {
                    entity.insert(ChunkPos::new(center.x + dx, center.z + dz));
                }
            }
        }
    }
    entity
}

/// The block-ticking chunks for the entity-ticking set `entity`: those chunks and the ring of
/// chunks next to them.
pub(crate) fn block_ticking_set(entity: &FxHashSet<ChunkPos>) -> FxHashSet<ChunkPos> {
    let mut block = FxHashSet::default();
    for pos in entity {
        for dx in -1..=1 {
            for dz in -1..=1 {
                block.insert(ChunkPos::new(pos.x + dx, pos.z + dz));
            }
        }
    }
    block
}

/// Which chunks of the square of radius `reach` around a centre are lit, as a summed-area
/// table, so the test of a whole neighbourhood is four lookups.
struct LitGrid {
    reach: i32,
    side: usize,
    /// `sums[(i + 1) * (side + 1) + (j + 1)]`: the lit chunks at grid cells `[0, i] × [0, j]`.
    sums: Vec<u32>,
}

impl LitGrid {
    fn around(center: ChunkPos, reach: i32, lit: impl Fn(ChunkPos) -> bool) -> Self {
        let side = usize::try_from(2 * reach + 1).unwrap_or(0);
        let stride = side + 1;
        let mut sums = vec![0u32; stride * stride];
        for (i, dx) in (-reach..=reach).enumerate() {
            for (j, dz) in (-reach..=reach).enumerate() {
                let cell = u32::from(lit(ChunkPos::new(center.x + dx, center.z + dz)));
                sums[(i + 1) * stride + j + 1] =
                    cell + sums[i * stride + j + 1] + sums[(i + 1) * stride + j]
                        - sums[i * stride + j];
            }
        }
        Self { reach, side, sums }
    }

    /// Whether every chunk within Chebyshev `radius` of the offset `(dx, dz)` from the centre is
    /// lit; the whole neighbourhood must lie in the grid.
    fn all_lit(&self, dx: i32, dz: i32, radius: i32) -> bool {
        let index = |offset: i32| usize::try_from(offset + self.reach).ok();
        let (Some(low_x), Some(low_z), Some(high_x), Some(high_z)) = (
            index(dx - radius),
            index(dz - radius),
            index(dx + radius),
            index(dz + radius),
        ) else {
            return false;
        };
        if high_x >= self.side || high_z >= self.side {
            return false;
        }
        let stride = self.side + 1;
        let at = |i: usize, j: usize| self.sums[i * stride + j];
        let count = at(high_x + 1, high_z + 1) + at(low_x, low_z)
            - at(low_x, high_z + 1)
            - at(high_x + 1, low_z);
        let width = u32::try_from(2 * radius + 1).unwrap_or(u32::MAX);
        count == width.saturating_mul(width)
    }
}

impl ChunkManager {
    /// Step 5b: recomputes the ticking levels for the players' ticket centres with tick
    /// distance `distance` and the `ender_pearl` tickets' centres (B22) when anything they depend on changed (`changed`: lifecycle
    /// transitions were taken). Returns the chunks that are block ticking for the first time
    /// since they became `Ready`, in ascending packed-key order.
    #[cfg(test)]
    pub(in crate::game) fn update_ticking(
        &mut self,
        distance: i32,
        changed: bool,
    ) -> Vec<ChunkPos> {
        self.update_ticking_for(distance, changed, &|_| true)
    }

    /// [`Self::update_ticking`] counting only the players for which `simulates` holds: a dead
    /// player whose body was removed is out of the level in vanilla (`remove(KILLED)` 20 ticks
    /// after the death, `ChunkMap.removeEntity`), so its tickets stop simulating the chunks
    /// around it until the respawn. Its load tickets stay (Plank keeps the dead client's
    /// chunks loaded and sent; Paper drops them, a known difference).
    pub(in crate::game) fn update_ticking_for(
        &mut self,
        distance: i32,
        changed: bool,
        simulates: &dyn Fn(ConnectionId) -> bool,
    ) -> Vec<ChunkPos> {
        let centers = self
            .players
            .iter()
            .filter(|(connection, _)| simulates(**connection))
            .map(|(_, p)| p.center)
            .collect();
        // Pearls (vanilla tickets and Paper's keep-alive tickets) and forced chunks simulate
        // their centre (ticket level 31); portal tickets their centre and ring (level 30).
        let mut zero_distance = self.pearl_ticket_centres();
        zero_distance.extend(self.pearl_ticker_centres());
        zero_distance.extend(self.forced_chunk_centres());
        zero_distance.sort_unstable_by_key(|pos| pos.pack());
        zero_distance.dedup();
        let tickets = (
            zero_distance,
            self.portal_ticket_centres(),
            self.dragon_ticket_centres(),
        );
        let holders = &self.holders;
        self.ticking
            .update_with_tickets(centers, tickets, distance, changed, |pos| {
                holders
                    .get(&pos)
                    .is_some_and(|h| h.light.lit && h.is_ready())
            })
    }

    /// Whether the chunk at `pos` is entity ticking (D5).
    pub(in crate::game) fn is_entity_ticking(&self, pos: ChunkPos) -> bool {
        self.ticking.is_entity_ticking(&self.holders, pos)
    }
}

#[cfg(test)]
mod tests {
    use plank_data::dimension::{DimensionType, dimension_type};
    use plank_ports::testing::{CollectingSink, MemoryStorage};
    use plank_ports::{ChunkGenerator, ChunkLoadResult, LevelId};
    use plank_world::Chunk;

    use super::super::ChunkCtx;
    use super::*;
    use crate::StorageTuning;

    fn chebyshev(a: ChunkPos, b: ChunkPos) -> i32 {
        (a.x - b.x).abs().max((a.z - b.z).abs())
    }

    fn square(center: ChunkPos, radius: i32) -> Vec<ChunkPos> {
        (center.x - radius..=center.x + radius)
            .flat_map(|x| (center.z - radius..=center.z + radius).map(move |z| ChunkPos::new(x, z)))
            .collect()
    }

    fn by_key(mut chunks: Vec<ChunkPos>) -> Vec<ChunkPos> {
        chunks.sort_unstable_by_key(|pos| pos.pack());
        chunks
    }

    /// S5's tables (`spikes.md`, Paper 26.3): with everything loaded and lit, entity ticking
    /// is the square Chebyshev ≤ T and block ticking Chebyshev ≤ T + 1, T = min(SD, VD),
    /// corners included, around any centre.
    #[test]
    fn geometry_tables() {
        // (view distance, simulation distance, entity ticking, block ticking)
        let tables = [
            (10, 10, 441, 529),
            (10, 4, 81, 121),
            (6, 6, 169, 225),
            (2, 2, 25, 49),
        ];
        for (view, simulation, entity_count, block_count) in tables {
            for center in [ChunkPos::new(64, 64), ChunkPos::new(-3, 7)] {
                let distance: i32 = std::cmp::min(simulation, view);
                // Plank loads Chebyshev ≤ VD + 2 (R70); everything in it is Ready and lit.
                let loaded = |pos: ChunkPos| chebyshev(pos, center) <= view + 2;
                let mut areas = TickingAreas::default();
                areas.update(vec![center], distance, true, loaded);
                let entity: FxHashSet<ChunkPos> = areas.entity_ticking().iter().copied().collect();
                assert_eq!(entity.len(), entity_count, "({view}, {simulation})");
                assert_eq!(
                    areas.block_ticking.len(),
                    block_count,
                    "({view}, {simulation})"
                );
                for pos in square(center, view + 4) {
                    let d = chebyshev(pos, center);
                    assert_eq!(
                        entity.contains(&pos),
                        d <= distance,
                        "{pos} ({view}, {simulation})"
                    );
                    assert_eq!(
                        areas.block_ticking.contains(&pos),
                        d <= distance + 1,
                        "{pos} ({view}, {simulation})"
                    );
                }
                // Cells S5 names for (10, 10): entity ticking, corners included.
                if (view, simulation) == (10, 10) {
                    for (dx, dz) in [(10, 10), (9, 9), (8, 8), (-7, -10)] {
                        let pos = ChunkPos::new(center.x + dx, center.z + dz);
                        assert!(entity.contains(&pos), "{pos}");
                    }
                }
            }
        }
    }

    #[test]
    fn overlapping_players_share_chunks() {
        let mut areas = TickingAreas::default();
        let centers = vec![ChunkPos::new(0, 0), ChunkPos::new(3, 0)];
        areas.update(centers, 1, true, |_| true);
        // Entity ticking: x −1..=1 and 2..=4, z −1..=1. Block ticking: x −2..=5, z −2..=2.
        assert_eq!(areas.entity_ticking().len(), 18);
        assert_eq!(areas.block_ticking.len(), 40);
    }

    /// The chunks of one update in Paper's loader order: nearest to a player centre first
    /// (squared Euclidean distance in chunks), ties in packed-key order.
    fn by_loader(mut chunks: Vec<ChunkPos>, centers: &[ChunkPos]) -> Vec<ChunkPos> {
        chunks.sort_unstable_by_key(|pos| {
            let nearest = centers
                .iter()
                .map(|c| {
                    let (dx, dz) = (i64::from(pos.x - c.x), i64::from(pos.z - c.z));
                    dx * dx + dz * dz
                })
                .min()
                .unwrap();
            (nearest, pos.pack())
        });
        chunks
    }

    #[test]
    fn entity_list_swap_removes_then_appends_nearest_first() {
        let mut areas = TickingAreas::default();
        let all = |_| true;
        let origin = ChunkPos::new(0, 0);
        areas.update(vec![origin], 1, true, all);
        let first = by_loader(square(origin, 1), &[origin]);
        // The player's own chunk first, then its four sides, then the corners.
        assert_eq!(first[0], origin);
        assert!(first[1..5].iter().all(|p| (p.x - p.z).abs() == 1));
        assert_eq!(areas.entity_ticking(), first.as_slice());

        // One chunk east: the column x = −1 leaves (in key order, each hole filled by the
        // last entry), then the column x = 2 joins (nearest to the new centre first).
        let east = ChunkPos::new(1, 0);
        areas.update(vec![east], 1, false, all);
        let mut expected = first.clone();
        for pos in by_key(first.iter().filter(|p| p.x == -1).copied().collect()) {
            let index = expected.iter().position(|p| *p == pos).unwrap();
            expected.swap_remove(index);
        }
        expected.extend(by_loader(
            (-1..=1).map(|z| ChunkPos::new(2, z)).collect(),
            &[east],
        ));
        assert_eq!(expected[expected.len() - 3], ChunkPos::new(2, 0));
        assert_eq!(areas.entity_ticking(), expected.as_slice());
        // The index follows the list.
        for (index, pos) in areas.entity_ticking().iter().enumerate() {
            assert_eq!(areas.entity_index[pos], index);
        }
        // Unchanged inputs and no transition: nothing is recomputed, nothing starts.
        assert!(
            areas
                .update(vec![ChunkPos::new(1, 0)], 1, false, |_| false)
                .is_empty()
        );
        assert_eq!(areas.entity_ticking(), expected.as_slice());
    }

    #[test]
    fn started_once_per_holder_life() {
        let mut areas = TickingAreas::default();
        let center = ChunkPos::new(0, 0);
        let started = areas.update(vec![center], 0, true, |_| true);
        assert_eq!(started, by_key(square(center, 1)));
        // Away and back: nothing starts again.
        let away = areas.update(vec![ChunkPos::new(10, 0)], 0, false, |_| true);
        assert_eq!(away, by_key(square(ChunkPos::new(10, 0), 1)));
        assert!(areas.update(vec![center], 0, false, |_| true).is_empty());
        // After an unload the chunk starts again.
        areas.forget(center);
        assert_eq!(areas.update(vec![center], 0, true, |_| true), [center]);
    }

    // --- Through the chunk manager -----------------------------------------------------------

    struct EmptyGenerator;

    impl ChunkGenerator for EmptyGenerator {
        fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
            Chunk::empty(pos, dimension, 0)
        }

        fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
            0
        }
    }

    fn overworld() -> &'static DimensionType {
        plank_mojang::testing::install_registries().expect("official server jar");
        dimension_type("minecraft:overworld").unwrap()
    }

    fn stored(pos: ChunkPos) -> Box<Chunk> {
        let mut chunk = Chunk::empty(pos, overworld(), 0);
        chunk.mark_saved();
        Box::new(chunk)
    }

    /// A view-distance-2 manager with one player at the origin whose loads (81 chunks) are
    /// issued but not completed.
    fn manager() -> (ChunkManager, MemoryStorage) {
        let tuning = StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            ..StorageTuning::default()
        };
        let mut chunks = ChunkManager::new(LevelId::OVERWORLD, overworld(), 2, &tuning);
        let storage = MemoryStorage::new(CollectingSink::new());
        chunks.add_player(1, ChunkPos::new(0, 0), 0);
        let ctx = ChunkCtx {
            storage: &storage,
            generator: &EmptyGenerator,
            game_time: 0,
            entities: None,
        };
        chunks.tick(1, &ctx);
        (chunks, storage)
    }

    fn light_all(chunks: &mut ChunkManager) {
        while chunks.run_lighting() > 0 {}
    }

    /// Entity ticking needs the whole 5×5 neighbourhood Ready and lit; block ticking follows
    /// the entity-ticking chunks one ring out; items follow entity ticking.
    #[test]
    fn ready_and_lit_required() {
        let (mut chunks, _storage) = manager();
        let held = ChunkPos::new(2, 2);
        for pos in square(ChunkPos::new(0, 0), 4) {
            if pos != held {
                chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
            }
        }
        // Ready but not lit: nothing ticks.
        chunks.update_ticking(1, true);
        assert!(chunks.ticking.entity_ticking().is_empty());
        assert!(!chunks.is_block_ticking(ChunkPos::new(0, 0)));

        light_all(&mut chunks);
        chunks.update_ticking(1, true);
        // (2, 2) is missing: (0, 0), (1, 0), (1, 1) and (0, 1) have it within Chebyshev 2.
        let entity: FxHashSet<ChunkPos> = chunks.ticking.entity_ticking().iter().copied().collect();
        let expected: FxHashSet<ChunkPos> = square(ChunkPos::new(0, 0), 1)
            .into_iter()
            .filter(|pos| chebyshev(*pos, held) > 2)
            .collect();
        assert_eq!(entity, expected);
        assert_eq!(entity.len(), 5);
        assert!(chunks.is_entity_ticking(ChunkPos::new(-1, -1)));
        assert!(!chunks.is_entity_ticking(ChunkPos::new(0, 0)));
        // Block ticking: next to an entity-ticking chunk.
        assert!(chunks.is_block_ticking(ChunkPos::new(0, 0)));
        assert!(chunks.is_block_ticking(ChunkPos::new(-2, -2)));
        assert!(chunks.is_block_ticking(ChunkPos::new(2, 0)));
        assert!(!chunks.is_block_ticking(ChunkPos::new(2, 2)));
        assert!(!chunks.is_block_ticking(ChunkPos::new(1, 2)));

        chunks.on_loaded(held, ChunkLoadResult::Loaded(stored(held)), 1);
        // Ready, not lit yet: unchanged.
        chunks.update_ticking(1, true);
        assert_eq!(chunks.ticking.entity_ticking().len(), 5);
        light_all(&mut chunks);
        chunks.update_ticking(1, true);
        assert_eq!(chunks.ticking.entity_ticking().len(), 9);
        assert_eq!(chunks.ticking.block_ticking.len(), 25);
        assert!(chunks.is_block_ticking(held));
    }

    /// Nobody nearby, nothing ticks; a chunk whose holder is gone ticks nowhere, even before
    /// the next update.
    #[test]
    fn players_and_holders_drive_the_levels() {
        let (mut chunks, _storage) = manager();
        for pos in square(ChunkPos::new(0, 0), 4) {
            chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
        }
        light_all(&mut chunks);
        chunks.update_ticking(2, true);
        assert_eq!(chunks.ticking.entity_ticking().len(), 25);
        chunks.holders.remove(&ChunkPos::new(0, 0));
        assert!(!chunks.is_block_ticking(ChunkPos::new(0, 0)));
        assert!(!chunks.is_entity_ticking(ChunkPos::new(0, 0)));
        assert!(chunks.is_block_ticking(ChunkPos::new(3, 0)));
        chunks.remove_player(1, 2);
        chunks.update_ticking(2, false);
        assert!(chunks.ticking.entity_ticking().is_empty());
        assert!(!chunks.is_block_ticking(ChunkPos::new(3, 0)));
    }

    /// `/forceload`: a forced chunk is entity ticking (and block ticking) with no player near
    /// it, and stops once the ticket is removed.
    #[test]
    fn forced_chunks_tick_without_players() {
        let (mut chunks, storage) = manager();
        let forced = ChunkPos::new(8, 8);
        // The forced ticket references its 5×5 square; those loads are issued and completed.
        chunks.restore_forced_chunk(forced);
        chunks.issue_loads(&storage);
        for pos in square(forced, 2) {
            chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
        }
        light_all(&mut chunks);
        chunks.update_ticking(2, true);
        assert!(chunks.is_entity_ticking(forced));
        assert!(chunks.is_block_ticking(forced));
        assert!(chunks.set_chunk_forced(forced, false, 2));
        chunks.update_ticking(2, true);
        assert!(!chunks.is_entity_ticking(forced));
        assert!(!chunks.is_block_ticking(forced));
    }

    /// The M11b inhabited-time fixture: the view-distance-2 manager, its 9×9 loaded and lit,
    /// ticking distance 1 (the 3×3 around the origin entity ticks).
    fn inhabited_fixture() -> ChunkManager {
        let (mut chunks, _storage) = manager();
        for pos in square(ChunkPos::new(0, 0), 4) {
            chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
        }
        light_all(&mut chunks);
        chunks.update_ticking(1, true);
        chunks
    }

    fn inhabited(chunks: &ChunkManager, pos: ChunkPos) -> i64 {
        chunks.get(pos).unwrap().inhabited_time()
    }

    fn standing(id: i32, x: f64, z: f64) -> plank_game::world::PlayerFacts {
        plank_game::world::PlayerFacts::standing(id, plank_types::Vec3::new(x, 64.0, z))
    }

    /// M11b FX: the creature category is due when the level's *game time* is a multiple of
    /// 400 (Paper's `ticks-per.animal-spawns`), whatever the day time: a daylight cycle
    /// stopped at midnight (18000, itself a multiple of 400) does not make every tick a
    /// creature tick. The creature attempts show in the level random's draws.
    #[test]
    fn m11b_creature_cadence_follows_the_game_time_not_the_day_time() {
        use plank_game::loot::random::{LegacyRandom, RandomSource};

        use crate::game::block_world::BlockChanges;

        let draw_after = |day_time: i64, game_time: i64| -> i64 {
            let mut chunks = inhabited_fixture();
            let mut scheduler = crate::game::spawning::SpawnScheduler::default();
            let mut changes = BlockChanges::default();
            changes.context.environment.day_time = day_time;
            changes.context.random = LegacyRandom::new(42);
            scheduler.tick(
                &mut chunks,
                &mut changes.context,
                &[standing(7, 8.0, 8.0)],
                2,
                Some(plank_types::BlockPos::new(0, 64, 0)),
                game_time,
            );
            changes.context.random.next_long()
        };
        // The day time does not pace the creatures.
        assert_eq!(draw_after(18_000, 401), draw_after(18_001, 401));
        // The game time does: tick 400 draws creature starts that tick 401 does not.
        assert_ne!(draw_after(18_001, 400), draw_after(18_001, 401));
    }

    /// M11b D8: every spawning chunk (entity ticking, its centre within a non-spectator
    /// player's spawn radius: min(8, view distance) chunks) gains one inhabited tick per
    /// spawn phase; loaded chunks that do not tick and chunks out of range do not. Local
    /// difficulty reads the new value.
    #[test]
    fn m11b_spawning_chunks_gain_one_inhabited_tick_per_step() {
        use plank_game::world::difficulty::DifficultyInstance;

        use crate::game::block_world::{BlockChanges, LevelBlocks};

        let mut chunks = inhabited_fixture();
        let origin = ChunkPos::new(0, 0);
        let corner = ChunkPos::new(1, 1);
        let loaded_only = ChunkPos::new(4, 4);
        assert!(chunks.is_entity_ticking(corner));
        assert!(!chunks.is_entity_ticking(loaded_only));
        let mut scheduler = crate::game::spawning::SpawnScheduler::default();
        let mut changes = BlockChanges::default();
        changes.context.environment.difficulty = 3;
        changes.context.environment.day_time = 2_000_000;
        // Radius 2 chunks (view distance 2) is 32 blocks: the origin chunk's centre is 18.4
        // blocks away, the south-east corner's 41.0.
        let players = [standing(7, -5.0, -5.0)];
        let at = plank_types::BlockPos::new(0, 64, 0);
        let before = DifficultyInstance::at(
            &LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new()),
            at,
        );
        for elapsed in 1..=3 {
            scheduler.tick(&mut chunks, &mut changes.context, &players, 2, Some(at), 0);
            assert_eq!(inhabited(&chunks, origin), elapsed);
            assert_eq!(inhabited(&chunks, ChunkPos::new(-1, 0)), elapsed);
            assert_eq!(inhabited(&chunks, corner), 0);
            assert_eq!(inhabited(&chunks, loaded_only), 0);
        }
        let after = DifficultyInstance::at(
            &LevelBlocks::new(&mut chunks, &mut changes, 3, Vec::new()),
            at,
        );
        assert!(after.effective_difficulty() > before.effective_difficulty());
        assert!(chunks.get(origin).unwrap().is_unsaved());
    }

    /// M11b D8: spectators own no spawning chunk; with `spawn_mobs` off from the start nobody
    /// has a spawn radius (Paper refreshes it only on spawning ticks), so nothing ages, while
    /// radii from an earlier spawning tick stay. The level random gives one long every phase.
    #[test]
    fn m11b_inhabited_time_follows_paper_spawn_radii() {
        use plank_game::loot::random::{LegacyRandom, RandomSource};

        use crate::game::block_world::BlockChanges;

        let mut chunks = inhabited_fixture();
        let origin = ChunkPos::new(0, 0);
        let mut scheduler = crate::game::spawning::SpawnScheduler::default();
        let mut changes = BlockChanges::default();
        let at = plank_types::BlockPos::new(0, 64, 0);
        let mut spectator = standing(7, 8.0, 8.0);
        spectator.spectator = true;
        scheduler.tick(
            &mut chunks,
            &mut changes.context,
            &[spectator],
            2,
            Some(at),
            0,
        );
        assert_eq!(inhabited(&chunks, origin), 0);

        changes.context.rules.spawn_mobs = false;
        changes.context.random = LegacyRandom::new(5);
        let mut expected = LegacyRandom::new(5);
        let mut fresh = crate::game::spawning::SpawnScheduler::default();
        fresh.tick(
            &mut chunks,
            &mut changes.context,
            &[standing(8, 8.0, 8.0)],
            2,
            Some(at),
            0,
        );
        assert_eq!(inhabited(&chunks, origin), 0);
        let _ = expected.next_long();
        assert_eq!(changes.context.random.next_long(), expected.next_long());

        // The spectator tick gave player 7 a radius; it stays while spawning is off.
        scheduler.tick(
            &mut chunks,
            &mut changes.context,
            &[standing(7, 8.0, 8.0)],
            2,
            Some(at),
            0,
        );
        assert_eq!(inhabited(&chunks, origin), 1);
        fresh.tick(&mut chunks, &mut changes.context, &[], 2, Some(at), 0);
        assert_eq!(inhabited(&chunks, origin), 1);
    }

    /// Paper gates the custom spawners on `doMobSpawning` (`spawn_mobs` and a player in the
    /// level): with nobody in the overworld the wandering trader's timers freeze instead of
    /// running due attempts that find no player.
    #[test]
    fn custom_spawners_freeze_without_players_in_the_level() {
        use crate::game::block_world::BlockChanges;

        let mut chunks = inhabited_fixture();
        let mut scheduler = crate::game::spawning::SpawnScheduler::default();
        // Past the session's first tick, which resets the delay and chance.
        scheduler.custom.wandering_trader.started = true;
        let trader = &mut scheduler.custom.wandering_trader.data;
        trader.tick_delay = 1;
        trader.spawn_delay = 0;
        trader.spawn_chance = 10;
        let mut changes = BlockChanges::default();
        let at = plank_types::BlockPos::new(0, 64, 0);

        scheduler.tick(&mut chunks, &mut changes.context, &[], 2, Some(at), 0);
        let trader = &scheduler.custom.wandering_trader.data;
        assert_eq!(trader.tick_delay, 1, "the due attempt did not run");
        assert_eq!(trader.spawn_delay, 0);
        assert_eq!(trader.spawn_chance, 10);

        scheduler.tick(
            &mut chunks,
            &mut changes.context,
            &[standing(7, 8.0, 8.0)],
            2,
            Some(at),
            0,
        );
        let trader = &scheduler.custom.wandering_trader.data;
        assert_eq!(trader.tick_delay, 1200, "the due attempt ran its step");
        assert_eq!(trader.spawn_delay, 24000, "the attempt reset the delay");
    }

    /// A player whose dead body was removed simulates nothing until the respawn; its chunks
    /// stay loaded.
    #[test]
    fn a_removed_dead_body_stops_simulating() {
        let (mut chunks, _storage) = manager();
        for pos in square(ChunkPos::new(0, 0), 4) {
            chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
        }
        light_all(&mut chunks);
        chunks.update_ticking_for(2, true, &|_| true);
        assert_eq!(chunks.ticking.entity_ticking().len(), 25);
        chunks.update_ticking_for(2, false, &|connection| connection != 1);
        assert!(chunks.ticking.entity_ticking().is_empty());
        assert!(!chunks.is_block_ticking(ChunkPos::new(0, 0)));
        assert!(chunks.holders.contains_key(&ChunkPos::new(0, 0)));
        chunks.update_ticking_for(2, false, &|_| true);
        assert_eq!(chunks.ticking.entity_ticking().len(), 25);
    }

    /// An `ender_pearl` ticket far from the players simulates its centre (M10b B22): the centre
    /// is entity ticking once its 5×5 square is Ready and lit, its ring block ticking, nothing
    /// further; the centre is in the entity-ticking list itself, so random ticks and the
    /// precipitation trigger walk it like any other entity-ticking chunk (official
    /// `forEachEntityTickingChunk` over the simulation tracker, Paper's entity-ticking list);
    /// when the ticket expires it stops.
    #[test]
    fn pearl_ticket_centre_entity_ticking() {
        let (mut chunks, storage) = manager();
        let center = ChunkPos::new(20, 0);
        chunks.add_pearl_ticket(center);
        let ctx = ChunkCtx {
            storage: &storage,
            generator: &EmptyGenerator,
            game_time: 0,
            entities: None,
        };
        chunks.tick(2, &ctx);
        let held = ChunkPos::new(22, 2);
        for pos in square(center, 2) {
            if pos != held {
                chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 2);
            }
        }
        light_all(&mut chunks);
        chunks.update_ticking(1, true);
        assert!(
            !chunks.is_entity_ticking(center),
            "the 5×5 square is not complete"
        );
        assert!(!chunks.is_block_ticking(center));

        chunks.on_loaded(held, ChunkLoadResult::Loaded(stored(held)), 2);
        light_all(&mut chunks);
        chunks.update_ticking(1, true);
        assert!(chunks.is_entity_ticking(center));
        assert_eq!(
            chunks.entity_level(center),
            plank_game::entity::store::Visibility::Ticking
        );
        for pos in square(center, 2) {
            let d = chebyshev(pos, center);
            assert_eq!(chunks.is_entity_ticking(pos), d == 0, "{pos}");
            assert_eq!(chunks.is_block_ticking(pos), d <= 1, "{pos}");
        }
        // The centre is in the entity-ticking list (the list random ticks walk): the player's
        // own area is not loaded, so the pearl centre is its only entry.
        assert_eq!(chunks.ticking.entity_ticking(), [center].as_slice());

        // The ticket runs out: the next update recomputes (its inputs changed).
        for now in 3..=43 {
            chunks.purge_pearl_tickets(now);
        }
        assert_eq!(chunks.pearl_ticket_left(center), None);
        chunks.update_ticking(1, false);
        assert!(!chunks.is_entity_ticking(center));
        assert!(!chunks.is_block_ticking(center));
        assert!(
            chunks.ticking.entity_ticking().is_empty(),
            "the expired centre leaves the list"
        );
    }

    /// Ticket-only chunks (a `forced` centre, a `portal` centre and its ring) are in the one
    /// entity-ticking list random ticks walk, nearest their simulation centres first; no
    /// player chunk joins because the player's loads never complete here.
    #[test]
    fn ticket_chunks_join_the_entity_ticking_list() {
        let (mut chunks, storage) = manager();
        let forced = ChunkPos::new(30, 0);
        let portal = ChunkPos::new(40, 0);
        chunks.restore_forced_chunk(forced);
        chunks.add_portal_ticket(portal);
        chunks.issue_loads(&storage);
        for pos in square(forced, 2).into_iter().chain(square(portal, 3)) {
            chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
        }
        light_all(&mut chunks);
        chunks.update_ticking(1, true);
        let list = chunks.ticking.entity_ticking();
        assert!(list.contains(&forced), "the forced centre random-ticks");
        assert!(list.contains(&portal), "the portal centre random-ticks");
        for pos in square(portal, 1) {
            assert!(list.contains(&pos), "{pos} (the portal ring) random-ticks");
        }
        assert_eq!(
            list.len(),
            1 + 9,
            "forced centre + portal 3×3, nothing else"
        );
        // Both centres (distance 0 from their ticket) precede the portal ring (distance 1).
        let centre_at = |pos: ChunkPos| list.iter().position(|p| *p == pos).unwrap();
        assert!(centre_at(forced) < centre_at(ChunkPos::new(41, 1)));
        assert!(centre_at(portal) < centre_at(ChunkPos::new(41, 1)));
        assert!(centre_at(forced) < centre_at(ChunkPos::new(39, -1)));

        // The forced ticket goes: its centre leaves the list at the next update.
        assert!(chunks.set_chunk_forced(forced, false, 2));
        chunks.update_ticking(1, true);
        assert!(!chunks.ticking.entity_ticking().contains(&forced));
        assert!(chunks.ticking.entity_ticking().contains(&portal));
    }

    /// The end's `dragon` ticket (radius 9 at the origin, ticket level 33 − 9 = 24) simulates:
    /// entity ticking reaches Chebyshev 7 (level 31) and block ticking Chebyshev 8 (level 32),
    /// so the outer arena keeps simulating with no player ticket reaching it, and the chunks
    /// random-tick. Releasing the ticket ends it.
    #[test]
    fn dragon_ticket_simulates_the_arena() {
        let (mut chunks, storage) = manager();
        let origin = ChunkPos::new(0, 0);
        chunks.set_dragon_ticket(true, 1);
        chunks.issue_loads(&storage);
        for pos in square(origin, 9) {
            chunks.on_loaded(pos, ChunkLoadResult::Loaded(stored(pos)), 1);
        }
        light_all(&mut chunks);
        // Player tick distance 0: only the dragon ticket can simulate past the centre.
        chunks.update_ticking(0, true);
        for pos in [
            ChunkPos::new(7, 0),
            ChunkPos::new(0, 7),
            ChunkPos::new(7, 7),
            ChunkPos::new(-7, -7),
        ] {
            assert!(
                chunks.is_entity_ticking(pos),
                "{pos} entity-ticks on the dragon ticket"
            );
            assert!(
                chunks.ticking.entity_ticking().contains(&pos),
                "{pos} random-ticks"
            );
        }
        assert!(!chunks.is_entity_ticking(ChunkPos::new(8, 0)));
        assert!(chunks.is_block_ticking(ChunkPos::new(8, 0)));
        assert!(chunks.is_block_ticking(ChunkPos::new(8, 8)));
        assert!(!chunks.is_block_ticking(ChunkPos::new(9, 0)));

        chunks.set_dragon_ticket(false, 2);
        chunks.update_ticking(0, true);
        assert!(!chunks.is_entity_ticking(ChunkPos::new(7, 7)));
        assert!(
            !chunks
                .ticking
                .entity_ticking()
                .contains(&ChunkPos::new(7, 7))
        );
    }

    /// The inhabited fixture with a stone floor at y 63 under all its chunks and `homes`
    /// claimed beds (occupied home points) just above it around (8, 64, 8).
    fn village_fixture(homes: i32) -> ChunkManager {
        use plank_game::village::poi::PoiKind;

        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let mut chunks = inhabited_fixture();
        for pos in square(ChunkPos::new(0, 0), 4) {
            let chunk = chunks.get_mut(pos).unwrap();
            for (x, z) in (0..16).flat_map(|x| (0..16).map(move |z| (x, z))) {
                chunk.set_block_state(x, 63, z, stone);
            }
        }
        for i in 0..homes {
            let pos = plank_types::BlockPos::new(6 + i, 64, 6);
            let manager = chunks.poi.manager_mut();
            manager.add(pos, PoiKind::Home);
            let taken = manager.take(|kind| kind == PoiKind::Home, |_, at| at == pos, pos, 1, 0);
            assert!(taken.is_some(), "the bed at {pos:?} is claimed");
        }
        chunks
    }

    /// Runs `ticks` spawn phases of the level as the server runs them, the custom spawners set
    /// up by `prepare`, at `day_time` with the sky darkened by `dark`: the entities of type
    /// `name` it holds then, and the spawners.
    fn custom_spawns(
        chunks: &mut ChunkManager,
        name: &str,
        seed: i64,
        (day_time, dark): (i64, u8),
        prepare: impl FnOnce(
            &mut crate::game::spawning::SpawnScheduler,
            &mut plank_game::world::WorldContext,
        ),
        ticks: u32,
    ) -> (usize, crate::game::spawning::SpawnScheduler) {
        use plank_game::loot::random::LegacyRandom;

        use crate::game::block_world::BlockChanges;

        plank_mojang::testing::install_registries().expect("official server jar");
        let type_id = plank_game::entity::types::type_id(name).unwrap();
        let mut scheduler = crate::game::spawning::SpawnScheduler::default();
        let mut changes = BlockChanges::default();
        changes.context.random = LegacyRandom::new(seed);
        changes.context.environment.day_time = day_time;
        changes.context.environment.sky_darken = dark.into();
        changes.context.environment.difficulty = 2;
        changes.context.rules.spawn_mobs = true;
        changes.context.rules.spawn_monsters = true;
        prepare(&mut scheduler, &mut changes.context);
        for game_time in 1..=i64::from(ticks) {
            scheduler.tick(
                chunks,
                &mut changes.context,
                &[standing(7, 8.0, 8.0)],
                2,
                Some(plank_types::BlockPos::new(0, 64, 0)),
                game_time,
            );
        }
        let count = changes
            .context
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == type_id)
            .count();
        (count, scheduler)
    }

    /// The cat spawner of the running level sees the claimed beds: five give a cat, four none.
    #[test]
    fn the_levels_cat_spawner_counts_the_claimed_beds() {
        let cats = |homes: i32| -> usize {
            (0..20)
                .map(|seed| {
                    let mut chunks = village_fixture(homes);
                    custom_spawns(&mut chunks, "minecraft:cat", seed, (1000, 0), |_, _| {}, 1).0
                })
                .sum()
        };
        assert_eq!(cats(4), 0, "four claimed beds are not a village for cats");
        assert!(cats(5) > 0, "five claimed beds bring a cat");
    }

    /// The siege of the running level finds the village: a selected siege sets up and spawns
    /// (its own count, since monsters also spawn naturally at night).
    #[test]
    fn the_levels_siege_finds_the_village() {
        use plank_game::village::siege::{Siege, SiegeState};

        let tonight = |scheduler: &mut crate::game::spawning::SpawnScheduler,
                       _: &mut plank_game::world::WorldContext| {
            scheduler.custom.siege.siege = Siege {
                state: SiegeState::Tonight,
                ..Siege::default()
            };
        };
        let spawned: i32 = (0..5)
            .map(|seed| {
                // Claimed beds every 16 blocks, so that every spawn position is in the village.
                let mut chunks = village_fixture(0);
                for (x, z) in (-3..=3).flat_map(|x| (-3..=3).map(move |z| (x, z))) {
                    let pos = plank_types::BlockPos::new(8 + 16 * x, 64, 8 + 16 * z);
                    let manager = chunks.poi.manager_mut();
                    manager.add(pos, plank_game::village::poi::PoiKind::Home);
                    let taken = manager.take(|_| true, |_, at| at == pos, pos, 1, 0);
                    assert!(taken.is_some());
                }
                let (_, scheduler) = custom_spawns(
                    &mut chunks,
                    "minecraft:zombie",
                    seed,
                    (20_000, 11),
                    tonight,
                    9,
                );
                let siege = scheduler.custom.siege.siege;
                if siege.has_setup {
                    plank_game::village::siege::ZOMBIES_TO_SPAWN - siege.zombies_to_spawn
                } else {
                    0
                }
            })
            .sum();
        assert!(spawned > 0, "the siege found no village to set up in");
    }

    /// The patrol spawner of the running level leaves a village alone.
    #[test]
    fn the_levels_patrol_stays_out_of_a_village() {
        let pillagers = |homes: i32| -> usize {
            (0..60)
                .map(|seed| {
                    let mut chunks = village_fixture(homes);
                    custom_spawns(
                        &mut chunks,
                        "minecraft:pillager",
                        seed,
                        // The sixth day at noon.
                        (6 * 24_000 + 6_000, 0),
                        |scheduler, _| scheduler.custom.patrol.next_tick = 1,
                        1,
                    )
                    .0
                })
                .sum()
        };
        assert!(
            pillagers(0) > 0,
            "the control: a patrol comes without a village"
        );
        assert_eq!(pillagers(1), 0, "no patrol next to a claimed bed");
    }

    /// The spawn phase reads the level's stored monster flag, not the game rules of the
    /// moment, and the difficulty is no part of it.
    #[test]
    fn the_levels_spawn_phase_reads_the_stored_monster_flag() {
        use plank_game::village::siege::{Siege, SiegeState};

        let siege_after = |flag: bool, rule: bool| {
            let mut chunks = village_fixture(0);
            custom_spawns(
                &mut chunks,
                "minecraft:zombie",
                1,
                (20_000, 11),
                |scheduler, context| {
                    scheduler.custom.siege.siege = Siege {
                        state: SiegeState::Tonight,
                        ..Siege::default()
                    };
                    context.spawning_monsters = flag;
                    context.rules.spawn_monsters = rule;
                },
                1,
            )
            .1
            .custom
            .siege
            .siege
            .state
        };
        // A siege without the flag is over at once; with it, it keeps waiting for a village.
        assert_eq!(siege_after(false, true), SiegeState::Done);
        assert_eq!(siege_after(true, false), SiegeState::Tonight);
    }

    /// The natural spawner's Monster category reads the level's stored flag too. Outside the
    /// overworld no custom spawner runs, so the level random shows the category's draws alone.
    #[test]
    fn the_levels_natural_spawner_reads_the_stored_monster_flag() {
        use plank_game::loot::random::{LegacyRandom, RandomSource};

        use crate::game::block_world::BlockChanges;

        let draw_after = |flag: bool, rule: bool| -> i64 {
            let mut chunks = inhabited_fixture();
            let mut scheduler = crate::game::spawning::SpawnScheduler::default();
            let mut changes = BlockChanges::default();
            changes.context.environment.dimension = "minecraft:the_nether";
            changes.context.random = LegacyRandom::new(42);
            changes.context.rules.spawn_mobs = true;
            changes.context.spawning_monsters = flag;
            changes.context.rules.spawn_monsters = rule;
            scheduler.tick(
                &mut chunks,
                &mut changes.context,
                &[standing(7, 8.0, 8.0)],
                2,
                Some(plank_types::BlockPos::new(0, 64, 0)),
                401,
            );
            changes.context.random.next_long()
        };
        let off = draw_after(false, false);
        assert_ne!(
            draw_after(true, false),
            off,
            "the flag alone runs the category"
        );
        assert_eq!(draw_after(false, true), off, "the live rule is not read");
    }
}
