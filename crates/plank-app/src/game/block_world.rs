//! [`BlockWorld`] over the loaded chunks (design D6), and the block-change state the server
//! keeps between ticks.
//!
//! [`LevelBlocks`] is a short-lived view built for one handler or command
//! ([`ServerState::level_blocks`]): it lends the chunk manager and the long-lived
//! [`BlockChanges`] (the rules' [`WorldContext`], the per-chunk changed-position sets waiting for
//! the next broadcast, and the per-player acknowledgement sequence numbers).
//!
//! A chunk that is not `Ready` counts as unloaded: reads give air and writes are refused.
//! Vanilla only queues client updates for chunks at the block-ticking level; until M9's
//! package K3 every loaded chunk's changes are broadcast (the players who can see them are
//! exactly those the chunk was sent to), and every `Ready` chunk counts as block ticking.
//!
//! The raw block-entity mutators drop the live entry of their position from the domain's
//! block-entity store (M9 design D15). The players with a container menu open are a snapshot
//! taken when the view is built ([`super::containers::viewer_snapshot`], D17).

use indexmap::IndexMap;
use plank_data::dimension::DimensionType;
use plank_data::shapes::Aabb;
use plank_game::blocks::{self, BlockBehaviour};
use plank_game::world::events::ChangedBlocks;
use plank_game::world::flags::DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES;
use plank_game::world::{BlockWorld, ContainerViewer, WorldContext};
use plank_ports::ConnectionId;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};
use rustc_hash::FxHashMap;

use super::ServerState;
use super::chunks::ChunkManager;

/// Half the width of a standing player's bounding box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's bounding box.
const PLAYER_HEIGHT: f64 = 1.8;

/// What block changes leave behind between ticks.
#[derive(Debug)]
pub(crate) struct BlockChanges {
    /// The rules' outbox, neighbour updater and scheduled-tick counter.
    pub context: WorldContext,
    /// Changed positions per chunk, in the order the chunks first changed (vanilla's
    /// `chunkHoldersToBroadcast`).
    pub changed: IndexMap<ChunkPos, ChangedBlocks>,
    /// Highest sequence number to acknowledge per player this tick (`ackBlockChangesUpTo`).
    acks: FxHashMap<ConnectionId, i32>,
    /// Source of sound seeds.
    seed: u64,
}

impl Default for BlockChanges {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES, 0)
    }
}

impl BlockChanges {
    /// Nothing changed yet; neighbour update runs are capped at `max_chained_neighbor_updates`
    /// (`server.properties`, negative for no cap); the level's randoms are seeded from `seed`.
    pub fn new(max_chained_neighbor_updates: i32, seed: i64) -> Self {
        Self {
            context: WorldContext::new(max_chained_neighbor_updates, seed),
            changed: IndexMap::new(),
            acks: FxHashMap::default(),
            seed: 0x5DEE_CE66_D1CE_4E5B,
        }
    }

    /// `ackBlockChangesUpTo`: remembers `sequence` for the player's next acknowledgement (the
    /// highest one wins). A negative sequence is refused (`false`): Paper kicks the player.
    pub fn ack(&mut self, connection: ConnectionId, sequence: i32) -> bool {
        if sequence < 0 {
            return false;
        }
        let entry = self.acks.entry(connection).or_insert(sequence);
        *entry = (*entry).max(sequence);
        true
    }

    /// Takes every pending acknowledgement.
    pub fn take_acks(&mut self) -> FxHashMap<ConnectionId, i32> {
        std::mem::take(&mut self.acks)
    }

    /// The next sound seed (a `SplitMix64` sequence; seeds are random in vanilla too).
    pub fn next_seed(&mut self) -> i64 {
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)).cast_signed()
    }

    /// Records a changed block for the next broadcast (`ChunkHolder.blockChanged`).
    fn block_changed(&mut self, dimension: &DimensionType, pos: BlockPos) {
        self.changed
            .entry(pos.chunk())
            .or_insert_with(|| {
                ChangedBlocks::new(dimension.min_section_y(), dimension.section_count())
            })
            .mark(pos);
    }
}

/// A [`BlockWorld`] over the chunk manager; see the module documentation.
pub(crate) struct LevelBlocks<'a> {
    chunks: &'a mut ChunkManager,
    changes: &'a mut BlockChanges,
    game_time: i64,
    /// Bounding boxes of the players that block building.
    obstacles: Vec<Aabb>,
    /// The players with a container menu open (D17).
    viewers: Vec<ContainerViewer>,
    behaviour: &'static dyn BlockBehaviour,
}

impl<'a> LevelBlocks<'a> {
    /// A view over `chunks` at `game_time`, with the given entity boxes blocking building.
    pub fn new(
        chunks: &'a mut ChunkManager,
        changes: &'a mut BlockChanges,
        game_time: i64,
        obstacles: Vec<Aabb>,
    ) -> Self {
        Self {
            chunks,
            changes,
            game_time,
            obstacles,
            viewers: Vec::new(),
            behaviour: blocks::vanilla(),
        }
    }

    /// The same view with the players who have a container menu open.
    #[must_use]
    pub fn with_viewers(mut self, viewers: Vec<ContainerViewer>) -> Self {
        self.viewers = viewers;
        self
    }

    fn chunk(&self, pos: BlockPos) -> Option<&Chunk> {
        self.chunks.get(pos.chunk())
    }

    fn chunk_mut(&mut self, pos: BlockPos) -> Option<&mut Chunk> {
        self.chunks.get_mut(pos.chunk())
    }
}

fn local(pos: BlockPos) -> (usize, usize) {
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_sign_loss)]
    let xz = ((pos.x & 15) as usize, (pos.z & 15) as usize);
    xz
}

fn local_pos(pos: BlockPos) -> LocalPos {
    LocalPos::from_block(pos.x, pos.y, pos.z)
}

impl BlockWorld for LevelBlocks<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        self.chunks.dimension().min_y
    }

    fn height(&self) -> i32 {
        self.chunks.dimension().height
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.chunk(pos).is_some()
    }

    fn state(&self, pos: BlockPos) -> u16 {
        let (x, z) = local(pos);
        self.chunk(pos).map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        let (x, z) = local(pos);
        self.chunk_mut(pos)?.set_block_state(x, pos.y, z, state)
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.chunk(pos)?.block_entities().get(local_pos(pos))
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.changes.context.block_entities.invalidate(pos);
        self.chunk_mut(pos)?
            .block_entities_mut()
            .get_mut(local_pos(pos))
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.changes.context.block_entities.invalidate(pos);
        self.chunk_mut(pos)?
            .block_entities_mut()
            .insert(local_pos(pos), entity)
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.changes.context.block_entities.invalidate(pos);
        let chunk = self.chunk_mut(pos)?;
        // Only unshare (and dirty) the block entities when there is one to remove.
        chunk.block_entities().get(local_pos(pos))?;
        chunk.block_entities_mut().remove(local_pos(pos))
    }

    fn block_changed(&mut self, pos: BlockPos) {
        if self.chunk(pos).is_some() {
            self.changes.block_changed(self.chunks.dimension(), pos);
        }
    }

    fn obstructing(&self, aabb: &Aabb) -> bool {
        self.obstacles
            .iter()
            .any(|o| (0..3).all(|axis| o[axis] < aabb[axis + 3] && aabb[axis] < o[axis + 3]))
    }

    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
        Some(self.chunk(pos)?.scheduled_ticks())
    }

    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks> {
        Some(self.chunk_mut(pos)?.scheduled_ticks_mut())
    }

    fn game_time(&self) -> i64 {
        self.game_time
    }

    fn context(&mut self) -> &mut WorldContext {
        &mut self.changes.context
    }

    fn context_ref(&self) -> &WorldContext {
        &self.changes.context
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        self.behaviour
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(pos)
    }

    fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        self.chunks.is_block_ticking(pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &self.viewers
    }
}

impl ServerState {
    /// The overworld's blocks as a [`BlockWorld`]: players that are not spectators block
    /// building with a standing player's box; the players with a container menu open are
    /// snapshotted for the opener rechecks.
    pub(crate) fn level_blocks(&mut self) -> LevelBlocks<'_> {
        let viewers = super::containers::viewer_snapshot(&self.containers, &self.players);
        let obstacles = self
            .players
            .values()
            .filter(|p| !p.is_spectator())
            .map(|p| {
                let pos = p.pos();
                [
                    pos.x - PLAYER_HALF_WIDTH,
                    pos.y,
                    pos.z - PLAYER_HALF_WIDTH,
                    pos.x + PLAYER_HALF_WIDTH,
                    pos.y + PLAYER_HEIGHT,
                    pos.z + PLAYER_HALF_WIDTH,
                ]
            })
            .collect();
        let game_time = self.game_time();
        LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            game_time,
            obstacles,
        )
        .with_viewers(viewers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acks_keep_the_highest_sequence_and_refuse_negative_ones() {
        let mut changes = BlockChanges::default();
        let a: ConnectionId = 1;
        assert!(changes.ack(a, 5));
        assert!(changes.ack(a, 3));
        assert!(!changes.ack(a, -1));
        assert!(changes.ack(2, 0));
        let acks = changes.take_acks();
        assert_eq!(acks.get(&a), Some(&5));
        assert_eq!(acks.get(&2), Some(&0));
        assert!(changes.take_acks().is_empty());
    }

    #[test]
    fn sound_seeds_differ() {
        let mut changes = BlockChanges::default();
        assert_ne!(changes.next_seed(), changes.next_seed());
    }
}
