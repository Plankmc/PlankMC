//! A loaded level: its dimension, generator, chunk lifecycle and the server's level data.

use std::sync::Arc;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_game::world::WorldBorder;
use plank_game::world::border::StoredBorder;
use plank_ports::{BorderSettings, ChunkGenerator, LevelId, WorldInfo};
use plank_world::DebugBlocks;
use uuid::Uuid;

use super::chunks::ChunkManager;
use super::end::EndFight;
use super::level::LevelState;
use super::tick_rate::TickingView;
use crate::StorageTuning;

/// One dimension with its loaded chunks.
pub(crate) struct World {
    dimension_name: &'static str,
    /// The world's folder name (vanilla's `level-name`), for log lines.
    level_name: String,
    /// The level's storage id.
    pub level: LevelId,
    dimension: &'static DimensionType,
    /// Makes chunks storage does not have.
    pub generator: Arc<dyn ChunkGenerator>,
    /// The loaded chunks and their lifecycle.
    pub chunks: ChunkManager,
    /// The level's world UUID (Paper's `paper/metadata`), stamped on the players saved in it.
    pub uuid: Option<Uuid>,
    /// The level values the game changes while it runs (game time, clocks) and the stored
    /// ones it reads (seed, spawn, difficulty). Built from the opened [`WorldInfo`] and saved
    /// back through [`LevelState::save_request`], so the opened info is not kept.
    ///
    /// These are the server's (the overworld's) values: like vanilla's `DerivedLevelData`,
    /// the other levels share the overworld's time, weather, rules and difficulty. Only the
    /// level the game is working on holds the live state; it moves with that level
    /// ([`super::levels`]), so a level waiting its turn holds a stale copy nobody reads.
    pub level_state: LevelState,
    /// The debug world's block view when the world is a debug world (vanilla's
    /// `Level.isDebug`, which every level of such a world shares): no block, fluid or random
    /// ticks, and every block write refused ([`World::set_debug`]).
    debug: Option<DebugBlocks>,
    /// The server's tick rate state as of the last change or tick start (kept by the server
    /// state, which owns the manager): the join sequence sends it and movement validation
    /// reads `runs_normally`.
    pub ticking: TickingView,
    /// The end's dragon fight, without the dragon (`game::end`); `None` in every other level.
    pub end_fight: Option<EndFight>,
    /// The level's raids (M11e SK-W): the `minecraft:raids` saved data and its dirty flag,
    /// empty until RS loads it.
    pub raids: super::village::RaidsLevel,
    /// The level's map saved data (`data/maps/<id>.dat`), by map id.
    pub maps: super::map::Maps,
}

impl World {
    /// The overworld of the world described by `info`.
    pub fn overworld(
        info: &WorldInfo,
        generator: Arc<dyn ChunkGenerator>,
        view_distance: u8,
        tuning: &StorageTuning,
    ) -> Self {
        Self::new(LevelId::OVERWORLD, info, generator, view_distance, tuning)
            .unwrap_or_else(|| panic!("generated data has no minecraft:overworld dimension type"))
    }

    /// The vanilla level `level` of the world described by `info`; `None` for an id that
    /// names no vanilla level or whose dimension type the generated data lacks.
    pub fn new(
        level: LevelId,
        info: &WorldInfo,
        generator: Arc<dyn ChunkGenerator>,
        view_distance: u8,
        tuning: &StorageTuning,
    ) -> Option<Self> {
        let dimension_name = level.name()?;
        let dimension = dimension_type(dimension_name)?;
        let mut chunks = ChunkManager::new(level, dimension, view_distance, tuning);
        // The one-time POI ticket repair runs only on a world a Plank build saved
        // before (its brand) and only until its record says it ran.
        chunks.set_poi_repair_eligible(info.written_by_plank && !info.poi_ticket_repair_done);
        // M12 Q3: the stored `portal` tickets come back (`activateAllDeactivatedTickets`).
        let stored = if level == LevelId::OVERWORLD {
            Some(&info.portal_tickets)
        } else {
            info.levels
                .iter()
                .find(|data| data.level == level)
                .map(|data| &data.portal_tickets)
        };
        for ticket in stored.into_iter().flatten() {
            chunks.restore_portal_ticket(ticket.chunk, ticket.ticks_left);
        }
        // The world border starts from its stored saved data (vanilla's
        // `applyInitialSettings` at the stored game time).
        chunks
            .world_border
            .apply_initial(&stored_border(&info.border_of(level)), info.game_time);
        // The stored `forced` chunk tickets keep their chunks loaded and ticking again.
        let forced: &[plank_types::ChunkPos] = if level == LevelId::OVERWORLD {
            &info.forced_chunks
        } else {
            info.levels
                .iter()
                .find(|data| data.level == level)
                .map_or(&[], |data| data.forced_chunks.as_slice())
        };
        for pos in forced {
            chunks.restore_forced_chunk(*pos);
        }
        let mut maps = super::map::Maps::new();
        for (id, stored) in info.maps_of(level) {
            match plank_game::map::MapData::from_nbt(stored) {
                Ok(data) => maps.insert(*id, data),
                Err(error) => tracing::warn!("Ignoring map {id}: {error}"),
            }
        }
        Some(Self {
            dimension_name,
            level_name: info.level_name.clone(),
            level,
            dimension,
            generator,
            chunks,
            uuid: info.world_uuid_of(level),
            level_state: LevelState::for_level(info, level),
            debug: None,
            ticking: TickingView::default(),
            end_fight: (level == LevelId::END).then(|| {
                let stored = info
                    .levels
                    .iter()
                    .find(|data| data.level == level)
                    .and_then(|data| data.end_fight.as_ref());
                EndFight::new(info.seed, stored)
            }),
            raids: super::village::RaidsLevel::from_saved(if level == LevelId::OVERWORLD {
                info.raids.as_ref()
            } else {
                info.levels
                    .iter()
                    .find(|data| data.level == level)
                    .and_then(|data| data.raids.as_ref())
            }),
            maps,
        })
    }

    /// The level's world border (vanilla `Level.getWorldBorder`).
    pub fn border(&self) -> WorldBorder {
        self.chunks.world_border
    }

    /// Makes the level a level of a debug world, when `blocks` is some: its chunks read as the
    /// debug world's blocks and refuse writes, and it ticks no blocks.
    pub fn set_debug(&mut self, blocks: Option<DebugBlocks>) {
        self.debug = blocks;
        self.chunks.set_debug(blocks);
    }

    /// Whether the level is a level of a debug world.
    pub fn is_debug(&self) -> bool {
        self.debug.is_some()
    }

    /// The debug world's fixed blocks, when the level is a level of a debug world.
    pub fn debug_blocks(&self) -> Option<DebugBlocks> {
        self.debug
    }

    /// Whether nothing can happen in the level this tick: no loaded chunk (so no block, block
    /// entity or entity to tick) and no player in it.
    pub fn is_idle(&self, players_here: bool) -> bool {
        !players_here && self.chunks.loaded_count() == 0
    }

    /// The dimension (level) identifier.
    pub fn name(&self) -> &'static str {
        self.dimension_name
    }

    /// The world's name (its folder name, vanilla's `level-name`).
    pub fn level_name(&self) -> &str {
        &self.level_name
    }

    /// The dimension type.
    pub fn dimension(&self) -> &'static DimensionType {
        self.dimension
    }

    /// The generator.
    pub fn generator(&self) -> &dyn ChunkGenerator {
        self.generator.as_ref()
    }
}

/// The stored border values as the game's border reads them.
pub(in crate::game) fn stored_border(border: &BorderSettings) -> StoredBorder {
    StoredBorder {
        center_x: border.center_x,
        center_z: border.center_z,
        damage_per_block: border.damage_per_block,
        safe_zone: border.safe_zone,
        warning_blocks: border.warning_blocks,
        warning_time: border.warning_time,
        size: border.size,
        lerp_time: border.lerp_time,
        lerp_target: border.lerp_target,
    }
}

/// A level border as it is saved.
pub(in crate::game) fn border_settings(border: &WorldBorder) -> BorderSettings {
    let stored = border.stored();
    BorderSettings {
        center_x: stored.center_x,
        center_z: stored.center_z,
        damage_per_block: stored.damage_per_block,
        safe_zone: stored.safe_zone,
        warning_blocks: stored.warning_blocks,
        warning_time: stored.warning_time,
        size: stored.size,
        lerp_time: stored.lerp_time,
        lerp_target: stored.lerp_target,
    }
}
