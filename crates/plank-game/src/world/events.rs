//! [`WorldEvents`]: the side effects of world changes, drained by the application.
//!
//! The domain never sends packets. Whatever a block change makes visible beyond the block
//! itself (particles and sounds, block events, crack overlays, drops) is pushed here in the
//! order vanilla would have sent or performed it, and the application drains the list in that
//! order. Two kinds of records are kept apart because they are consumed elsewhere:
//!
//! * light work ([`LightWork`]): the per-block `checkBlock` and per-section emptiness changes
//!   the light engine processes once per tick (D35, step 6d);
//! * POI sections ([`WorldEvents::poi_sections`]): sections whose blocks changed, which are
//!   written with `Valid:0b` so Paper rebuilds their points of interest (D11).
//!
//! [`ChangedBlocks`] is the chunk holder's per-section set of changed positions (vanilla's
//! `changedBlocksPerSection`), with the iteration order of the fastutil set vanilla uses, so the
//! changes of a `section_blocks_update` come out in Paper's order.

use std::collections::HashSet;

use plank_items::ItemStack;
use plank_types::{BlockPos, Identifier, SectionPos, Vec3};
use plank_world::BlockEntity;

use crate::loot::eval::Neighbours;
use crate::world::BlockWorld;

/// A sound category (`SoundSource`), by ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)] // named after the vanilla categories
pub enum SoundSource {
    Master = 0,
    Music = 1,
    Records = 2,
    Weather = 3,
    Blocks = 4,
    Hostile = 5,
    Neutral = 6,
    Players = 7,
    Ambient = 8,
    Voice = 9,
    Ui = 10,
}

/// An inline sound event (vanilla `SoundEvent` direct form): its location and optional fixed
/// audible range, as a resource pack's component can hold one.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectSound {
    /// The sound's identifier.
    pub location: Identifier,
    /// `range`: a fixed audible range in blocks, over the volume rule when present.
    pub fixed_range: Option<f32>,
}

impl DirectSound {
    /// `SoundEvent.getRange(volume)`: the fixed range, or 16 blocks (more when louder).
    pub fn range(&self, volume: f32) -> f64 {
        match self.fixed_range {
            Some(range) => f64::from(range),
            None => 16.0 * f64::from(volume.max(1.0)),
        }
    }
}

/// One side effect, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum WorldEvent {
    /// `level_event` to players within 64 blocks (`ServerLevel.levelEvent`), or to everyone in
    /// the level when `global`; never to the entity `except`.
    LevelEvent {
        /// Event id (e.g. 2001 for break particles and sound).
        event: i32,
        /// The block.
        pos: BlockPos,
        /// Event data (2001: the global state id of the broken state).
        data: i32,
        /// Heard everywhere (the wither spawn, the end portal).
        global: bool,
        /// Entity id of the player the event is not sent to (the one who caused it).
        except: Option<i32>,
    },
    /// `sound` to players in range (`playSeededSound`): `16 × max(volume, 1)` blocks.
    Sound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: SoundSource,
        /// Position.
        pos: [f64; 3],
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// Entity id of the player the sound is not sent to.
        except: Option<i32>,
    },
    /// A sound event sent inline by name (`playSeededSound` with a direct holder: the
    /// packet's holder id 0, the name and its fixed range when it has one), whether or not
    /// the name is a registry entry; heard within the event's range ([`DirectSound::range`]).
    /// A player head's `note_block_sound` plays this way.
    DirectSound {
        /// The inline event.
        sound: DirectSound,
        /// Category.
        source: SoundSource,
        /// Position.
        pos: [f64; 3],
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// Entity id of the player the sound is not sent to.
        except: Option<i32>,
    },
    /// `block_event` to players within 64 blocks (chest lids, bells, note blocks).
    BlockEvent {
        /// The block.
        pos: BlockPos,
        /// `minecraft:block` registry id of the block.
        block: u32,
        /// Event type.
        b0: u8,
        /// Event parameter.
        b1: u8,
    },
    /// The progress of a raid's boss bar, changed outside the raid tick (a raider joined, was
    /// hurt or died), to the players that see the bar.
    RaidBarProgress {
        /// The bar's UUID.
        bar: u128,
        /// The players tracking it.
        players: Vec<u128>,
        /// The new progress.
        progress: f32,
    },
    /// `block_destruction` to every other player within 32 blocks (`destroyBlockProgress`).
    BlockDestruction {
        /// Entity id of the digging player (who does not receive it).
        breaker: i32,
        /// The block.
        pos: BlockPos,
        /// Stage 0–9; anything else (−1) removes the overlay.
        progress: i32,
    },
    /// A removed block's drops (`Block.dropResources`): the loot table of `state` evaluated
    /// at `pos` by the application, with the removed block entity (container contents, names).
    /// Each stack is spawned with `Block.popResource`'s random offset, motion and 10-tick
    /// pickup delay (`entity::item::pop_resource`), only while the `block_drops` game rule is
    /// on. Container contents are not part of it: they come as [`WorldEvent::SpawnItem`]s.
    DropResources {
        /// The block.
        pos: BlockPos,
        /// The removed state.
        state: u16,
        /// Its block entity, when it had one.
        block_entity: Option<BlockEntity>,
        /// Entity id of the entity that broke it, if any.
        breaker: Option<i32>,
        /// What stood below and above it before it changed.
        around: Neighbours,
    },
    /// An item entity to spawn, exactly at `pos` (the emitter applies its own offsets, e.g.
    /// `loot::drops::scatter` for container contents). Not subject to the
    /// `block_drops` game rule.
    SpawnItem {
        /// Position (the bottom centre of the item's box).
        pos: [f64; 3],
        /// The stack.
        stack: ItemStack,
        /// Initial motion; `None` lets the spawner choose vanilla's random motion.
        motion: Option<[f64; 3]>,
        /// Ticks before it can be picked up (vanilla default 10).
        pickup_delay: i32,
        /// UUID of the entity that threw it (saved as `Thrower`): set for stacks a player
        /// threw from the hand.
        thrower: Option<u128>,
        /// UUID of the only player who may pick it up (`Owner`, vanilla `setTarget`), e.g.
        /// the `/give` remainder.
        owner: Option<u128>,
        /// The spawner draws the item constructor's random motion from the entity random,
        /// also when `motion` replaces it: the constructor nearly every source uses draws
        /// it. `true` only when the source took the motion into the constructor
        /// (`Block.popResourceFromFace`) or drew it itself (a player's drop).
        motion_drawn: bool,
    },
    /// Experience worth `amount` to award at `pos` once the item spawns queued before it are
    /// done (`Block.popExperience`, a broken furnace's `RecipesUsed`; M10 D16, S6): the
    /// application runs `ExperienceOrb.award` when it drains the event and pairs the new orbs
    /// at once, so their entity ids and spawn bundles follow the items' like in Paper.
    AwardExperience {
        /// Where the orbs spawn (the block centre).
        pos: Vec3,
        /// The amount, split by the award ladder when awarded.
        amount: i32,
    },
    /// The neighbour updater hit `max-chained-neighbor-updates` and dropped the rest of its
    /// run (logged once per run as an error by the application, like vanilla).
    ChainedUpdatesCapped {
        /// The first position whose update was skipped.
        pos: BlockPos,
    },
    /// A position the neighbour updater's debug listener reported (M9 design D30): one
    /// `minecraft:neighbor_updates` `debug/event` to the subscribed operators tracking its chunk.
    NeighborUpdate {
        /// The position whose update starts.
        pos: BlockPos,
    },
    /// A block entity did not fit its new block state and was replaced (vanilla's "Found
    /// mismatched block entity" warning).
    MismatchedBlockEntity {
        /// The block.
        pos: BlockPos,
        /// `minecraft:block_entity_type` id of the dropped block entity.
        kind: u32,
        /// The block state.
        state: u16,
    },
    /// `level_particles` (`ServerLevel.sendParticles`, M9b design D12): to the players within
    /// 32 blocks of `pos` (512 with `override_limiter`), with the default randomization.
    Particles {
        /// The particle and its options.
        particle: Particle,
        /// `overrideLimiter`.
        override_limiter: bool,
        /// `alwaysShow`.
        always_show: bool,
        /// Position.
        pos: [f64; 3],
        /// The spread on each axis (`xDist`, `yDist`, `zDist`).
        dist: [f32; 3],
        /// The maximum speed on each axis.
        max_speed: [f32; 3],
        /// How many particles (0: one, with `max_speed` as its motion).
        count: i32,
    },
}

impl WorldEvent {
    /// The [`WorldEvent::DropResources`] of the block of `state` at `pos`: its block entity
    /// and its neighbours as they are now. Call it before the block changes.
    pub fn drop_resources(
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        state: u16,
        breaker: Option<i32>,
    ) -> Self {
        let block_entity = if crate::blocks::has_block_entity(state) {
            world.block_entity(pos).cloned()
        } else {
            None
        };
        Self::DropResources {
            pos,
            state,
            block_entity,
            breaker,
            around: Neighbours::at(world.as_dyn(), pos),
        }
    }
}

/// A particle with its options (`ParticleOptions`): the ones the block rules send.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Particle {
    /// `minecraft:trail` (`TrailParticleOption`): the eyeblossom's switch trail.
    Trail {
        /// Where the trail ends.
        target: [f64; 3],
        /// The ARGB colour.
        color: i32,
        /// Its duration in ticks.
        duration: i32,
    },
    /// `minecraft:vibration` (`VibrationParticleOption`): the signal flying from a listener's
    /// vibration to its destination (M11c2 SC).
    Vibration {
        /// Where it ends.
        destination: crate::world::game_event::PositionSource,
        /// Ticks until it arrives.
        arrival_ticks: i32,
    },
    /// An option-less particle (its `minecraft:particle_type` id): a squid's ink (M11b AQ).
    Simple(u32),
    /// `minecraft:block` (`BlockParticleOption`): the block state's global id (an armor stand's
    /// breaking particles).
    Block(u16),
    /// `minecraft:item` (`ItemParticleOption`): the item, one of it with default components
    /// (a wolf armor crack's armadillo scute).
    Item(plank_items::ItemId),
}

/// Work for the light engine, in the order vanilla's chunk queued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightWork {
    /// A section changed between "only air" and "not only air" (`updateSectionStatus`).
    SectionEmptiness {
        /// The section.
        section: SectionPos,
        /// Its new "only air" value.
        empty: bool,
    },
    /// A block's light properties changed (`checkBlock`).
    CheckBlock(BlockPos),
}

/// The outbox: side effects, light work and changed POI sections.
#[derive(Debug, Default)]
pub struct WorldEvents {
    events: Vec<WorldEvent>,
    light: Vec<LightWork>,
    poi: Vec<SectionPos>,
    poi_seen: HashSet<SectionPos>,
    /// The entity outbox (M10 design D5): entity side effects and player requests, drained by
    /// the application after the entity phase (drain 2b) and the other phases.
    pub entities: crate::entity::events::EntityEvents,
    /// The hooks' post-events (ADR 0022), queued only when the hooks observe
    /// ([`super::WorldContext::observe`]) and delivered by the application's drain.
    pub observed: Vec<crate::hooks::Observed>,
}

impl WorldEvents {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a side effect.
    pub fn push(&mut self, event: WorldEvent) {
        self.events.push(event);
    }

    /// The side effects not drained yet, in push order.
    pub fn events(&self) -> &[WorldEvent] {
        &self.events
    }

    /// Removes and returns every side effect, in push order.
    pub fn drain(&mut self) -> std::vec::Drain<'_, WorldEvent> {
        self.events.drain(..)
    }

    /// Removes and returns the first `count` side effects (all of them when fewer are
    /// queued), in push order; the later ones stay. With [`WorldEvents::prepend`], a tick
    /// phase drains only its own side effects (M9 design D7).
    pub fn split_off_front(&mut self, count: usize) -> Vec<WorldEvent> {
        let count = count.min(self.events.len());
        self.events.drain(..count).collect()
    }

    /// Removes the level events (not global, with no excluded entity) queued since the outbox
    /// held `mark` side effects and returns them, in push order; the other side effects stay.
    pub fn take_level_events_from(&mut self, mark: usize) -> Vec<(i32, BlockPos, i32)> {
        let mut taken = Vec::new();
        let mut index = mark;
        while index < self.events.len() {
            match &self.events[index] {
                WorldEvent::LevelEvent {
                    event,
                    pos,
                    data,
                    global: false,
                    except: None,
                } => {
                    taken.push((*event, *pos, *data));
                    self.events.remove(index);
                }
                _ => index += 1,
            }
        }
        taken
    }

    /// Puts `earlier` side effects back in front of the queued ones.
    pub fn prepend(&mut self, mut earlier: Vec<WorldEvent>) {
        earlier.append(&mut self.events);
        self.events = earlier;
    }

    /// Appends light work.
    pub fn push_light(&mut self, work: LightWork) {
        self.light.push(work);
    }

    /// Light work not taken yet, in push order.
    pub fn light_work(&self) -> &[LightWork] {
        &self.light
    }

    /// Removes and returns the light work, in push order.
    pub fn take_light_work(&mut self) -> Vec<LightWork> {
        std::mem::take(&mut self.light)
    }

    /// Records that a block of `section` changed (each section once until taken).
    pub fn poi_changed(&mut self, section: SectionPos) {
        if self.poi_seen.insert(section) {
            self.poi.push(section);
        }
    }

    /// Sections recorded by [`WorldEvents::poi_changed`] and not taken yet, first change first.
    pub fn poi_sections(&self) -> &[SectionPos] {
        &self.poi
    }

    /// Removes and returns the recorded POI sections.
    pub fn take_poi_sections(&mut self) -> Vec<SectionPos> {
        self.poi_seen.clear();
        std::mem::take(&mut self.poi)
    }

    /// Whether nothing at all is recorded.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
            && self.light.is_empty()
            && self.poi.is_empty()
            && self.entities.is_empty()
    }
}

/// fastutil's `HashCommon.mix` for an `int` key: multiply by the 32-bit golden ratio, then fold
/// the high half into the low half.
const fn mix(key: i32) -> i32 {
    let h = key.wrapping_mul(0x9E37_79B9_u32.cast_signed());
    h ^ ((h.cast_unsigned() >> 16).cast_signed())
}

/// fastutil's `arraySize(expected, 0.75)`: the smallest power of two at least
/// `ceil(expected / 0.75)`, and at least 2.
fn array_size(expected: usize) -> usize {
    expected
        .saturating_mul(4)
        .div_ceil(3)
        .next_power_of_two()
        .max(2)
}

/// A set of `short`s with the layout and iteration order of fastutil's `ShortOpenHashSet`
/// (default capacity, load factor 0.75): open addressing with linear probing, key 0 held
/// apart; iteration returns 0 first (if present), then the table from the last slot down.
///
/// Only insertion is needed: vanilla never removes a changed position before the set is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortSet {
    /// `n + 1` slots: the table, then the slot of key 0.
    keys: Vec<i16>,
    contains_zero: bool,
    size: usize,
    max_fill: usize,
}

impl Default for ShortSet {
    fn default() -> Self {
        Self::new()
    }
}

impl ShortSet {
    /// An empty set with fastutil's default capacity (16 expected entries: 32 slots).
    pub fn new() -> Self {
        let n = array_size(16);
        Self {
            keys: vec![0; n + 1],
            contains_zero: false,
            size: 0,
            max_fill: Self::max_fill(n),
        }
    }

    /// `maxFill(n, 0.75)`: `min(ceil(n × 0.75), n − 1)`.
    fn max_fill(n: usize) -> usize {
        (n * 3).div_ceil(4).min(n - 1)
    }

    fn n(&self) -> usize {
        self.keys.len() - 1
    }

    fn slot(key: i16, mask: usize) -> usize {
        // The mask keeps the value within the table, so the cast cannot truncate.
        #[allow(clippy::cast_sign_loss)]
        let hash = mix(i32::from(key)) as u32 as usize;
        hash & mask
    }

    /// Adds `key`; returns whether it was new.
    pub fn insert(&mut self, key: i16) -> bool {
        let n = self.n();
        if key == 0 {
            if self.contains_zero {
                return false;
            }
            self.contains_zero = true;
        } else {
            let mask = n - 1;
            let mut pos = Self::slot(key, mask);
            while self.keys[pos] != 0 {
                if self.keys[pos] == key {
                    return false;
                }
                pos = (pos + 1) & mask;
            }
            self.keys[pos] = key;
        }
        let old_size = self.size;
        self.size += 1;
        if old_size >= self.max_fill {
            self.rehash(array_size(self.size + 1));
        }
        true
    }

    /// Moves the table to `new_n` slots the way fastutil does: the old table is walked from
    /// the top down and each key reinserted with linear probing.
    fn rehash(&mut self, new_n: usize) {
        let mask = new_n - 1;
        let mut table = vec![0i16; new_n + 1];
        let old_n = self.n();
        for &key in self.keys[..old_n].iter().rev() {
            if key == 0 {
                continue;
            }
            let mut pos = Self::slot(key, mask);
            while table[pos] != 0 {
                pos = (pos + 1) & mask;
            }
            table[pos] = key;
        }
        self.keys = table;
        self.max_fill = Self::max_fill(new_n);
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.size
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// The keys in fastutil's iteration order.
    pub fn iter(&self) -> impl Iterator<Item = i16> + '_ {
        let n = self.n();
        self.contains_zero
            .then_some(0)
            .into_iter()
            .chain(self.keys[..n].iter().rev().copied().filter(|&k| k != 0))
    }
}

/// `SectionPos.sectionRelativePos`: `x << 8 | z << 4 | y` of the block's position inside its
/// section.
pub fn section_relative(pos: BlockPos) -> i16 {
    // Each part is 0..=15, so the value fits 12 bits.
    #[allow(clippy::cast_possible_truncation)]
    let packed = (((pos.x & 15) << 8) | ((pos.z & 15) << 4) | (pos.y & 15)) as i16;
    packed
}

/// The block position of a section-relative position (`SectionPos.relativeToBlockPos`).
pub fn relative_to_block(section: SectionPos, packed: i16) -> BlockPos {
    let packed = i32::from(packed);
    BlockPos::new(
        (section.x << 4) + ((packed >> 8) & 15),
        (section.y << 4) + (packed & 15),
        (section.z << 4) + ((packed >> 4) & 15),
    )
}

/// The changed positions of one chunk, per section (vanilla's `ChunkHolder`
/// `changedBlocksPerSection` and `hasChangedSections`), until the next broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedBlocks {
    min_section_y: i32,
    sections: Vec<Option<ShortSet>>,
    any: bool,
}

impl ChangedBlocks {
    /// No changes, for a chunk with `section_count` sections starting at `min_section_y`.
    pub fn new(min_section_y: i32, section_count: usize) -> Self {
        Self {
            min_section_y,
            sections: vec![None; section_count],
            any: false,
        }
    }

    /// Records a changed block (`blockChanged`). Positions outside the sections are ignored
    /// (Paper's guard). Returns whether this is the chunk's first change since the last
    /// broadcast (vanilla then queues the holder for broadcasting).
    pub fn mark(&mut self, pos: BlockPos) -> bool {
        let index = usize::try_from(i64::from(pos.y >> 4) - i64::from(self.min_section_y));
        let Some(set) = index.ok().and_then(|i| self.sections.get_mut(i)) else {
            return false;
        };
        let first = !self.any;
        if set.is_none() {
            self.any = true;
        }
        set.get_or_insert_with(ShortSet::new)
            .insert(section_relative(pos));
        first
    }

    /// Whether any block changed since the last broadcast.
    pub fn has_changes(&self) -> bool {
        self.any
    }

    /// Takes the changes: for each section with changes, bottom first, its section y and its
    /// section-relative positions in fastutil's iteration order.
    pub fn take(&mut self) -> Vec<(i32, Vec<i16>)> {
        self.any = false;
        let min = self.min_section_y;
        self.sections
            .iter_mut()
            .zip(min..)
            .filter_map(|(set, y)| set.take().map(|set| (y, set.iter().collect())))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_events_move_out_from_the_mark_only() {
        let level = |event, except| WorldEvent::LevelEvent {
            event,
            pos: BlockPos::new(1, 2, 3),
            data: event + 1,
            global: false,
            except,
        };
        let mut events = WorldEvents::new();
        events.push(level(1, None));
        events.push(level(2, None));
        events.push(level(3, Some(7)));
        events.push(level(4, None));
        let taken = events.take_level_events_from(1);
        assert_eq!(
            taken,
            [
                (2, BlockPos::new(1, 2, 3), 3),
                (4, BlockPos::new(1, 2, 3), 5)
            ]
        );
        // The earlier one and the one with an excluded entity stay, in order.
        assert_eq!(events.events(), [level(1, None), level(3, Some(7))]);
    }

    #[test]
    fn mix_matches_hand_computed_values() {
        // 1 × 0x9E3779B9 = 0x9E3779B9, folded: 0x9E37E78E.
        assert_eq!(mix(1).cast_unsigned(), 0x9E37_E78E);
        // 2 × 0x9E3779B9 = 0x3C6EF372 (mod 2^32), folded: 0x3C6ECF1C.
        assert_eq!(mix(2).cast_unsigned(), 0x3C6E_CF1C);
    }

    #[test]
    fn iteration_is_zero_first_then_slots_descending() {
        // Slots in a 32-slot table: 1 → 14, 2 → 28.
        let mut set = ShortSet::new();
        assert!(set.insert(1));
        assert!(set.insert(2));
        assert!(!set.insert(1));
        assert_eq!(set.iter().collect::<Vec<_>>(), [2, 1]);
        assert!(set.insert(0));
        assert!(!set.insert(0));
        assert_eq!(set.iter().collect::<Vec<_>>(), [0, 2, 1]);
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn growth_keeps_every_key_once() {
        let mut set = ShortSet::new();
        for key in 0..4096 {
            assert!(set.insert(key));
        }
        assert_eq!(set.len(), 4096);
        let mut keys: Vec<i16> = set.iter().collect();
        assert_eq!(keys[0], 0);
        keys.sort_unstable();
        assert_eq!(keys, (0..4096).collect::<Vec<_>>());
        // 4096 keys need 8192 slots at load factor 0.75.
        assert_eq!(set.keys.len(), 8193);
    }

    #[test]
    fn array_sizes_match_fastutil() {
        assert_eq!(array_size(16), 32);
        assert_eq!(array_size(26), 64);
        assert_eq!(ShortSet::max_fill(32), 24);
        assert_eq!(ShortSet::max_fill(2), 1);
    }

    #[test]
    fn section_relative_positions_round_trip() {
        let pos = BlockPos::new(-1, -60, 17);
        let packed = section_relative(pos);
        assert_eq!(packed, (15 << 8) | (1 << 4) | 4);
        assert_eq!(relative_to_block(pos.section(), packed), pos);
    }

    #[test]
    fn changed_blocks_per_section() {
        let mut changes = ChangedBlocks::new(-4, 24);
        assert!(!changes.has_changes());
        assert!(changes.mark(BlockPos::new(0, -64, 0)));
        assert!(!changes.mark(BlockPos::new(1, -64, 0)));
        assert!(!changes.mark(BlockPos::new(1, 100, 0)));
        // Outside the world: ignored.
        assert!(!changes.mark(BlockPos::new(1, 400, 0)));
        assert!(!changes.mark(BlockPos::new(1, -65, 0)));
        assert!(changes.has_changes());
        let taken = changes.take();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].0, -4);
        assert_eq!(taken[0].1.len(), 2);
        assert_eq!(
            taken[1],
            (6, vec![section_relative(BlockPos::new(1, 100, 0))])
        );
        assert!(!changes.has_changes());
        assert!(changes.take().is_empty());
        assert!(changes.mark(BlockPos::new(0, 0, 0)));
    }

    #[test]
    fn outbox_keeps_push_order_and_dedupes_poi_sections() {
        let mut events = WorldEvents::new();
        assert!(events.is_empty());
        let a = BlockPos::new(1, 2, 3);
        events.push(WorldEvent::ChainedUpdatesCapped { pos: a });
        events.push(WorldEvent::BlockEvent {
            pos: a,
            block: 1,
            b0: 1,
            b1: 0,
        });
        events.push_light(LightWork::CheckBlock(a));
        events.poi_changed(a.section());
        events.poi_changed(a.section());
        assert_eq!(events.poi_sections(), [a.section()]);
        let drained: Vec<WorldEvent> = events.drain().collect();
        assert!(matches!(
            drained[0],
            WorldEvent::ChainedUpdatesCapped { .. }
        ));
        assert_eq!(drained.len(), 2);
        assert_eq!(events.take_light_work(), [LightWork::CheckBlock(a)]);
        assert_eq!(events.take_poi_sections(), [a.section()]);
        events.poi_changed(a.section());
        assert_eq!(events.poi_sections().len(), 1);
    }
}
