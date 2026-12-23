//! What runs while the server is paused because it is empty (`pause-when-empty-seconds`).
//!
//! The rule, Paper's paused branch of the server tick: connections and the chunk lifecycle go
//! on, and nothing ticks. So a join can prepare its spawn: tickets count down and expire,
//! chunks load, generate, light and unload, and the entities they hold enter and leave the
//! level. Game time, entity, block and fluid ticks, random ticks, weather, spawning, raids and
//! the periodic autosave all stand still. Loads and generation results reach the game
//! through the inbox as at any other time, and so do commands.
//!
//! With nothing loaded and nobody joining, a paused tick is one empty chunk step per level
//! that the running tick would not skip either.

use std::time::Instant;

use plank_ports::LevelId;

use super::chunks::{ChunkCtx, LifecycleStep};
use super::{ServerState, broadcast, light};

impl ServerState {
    /// The ticks of the game loop, paused ones included (`tick_count` leaves those out).
    pub(super) fn loop_ticks(&self) -> u64 {
        self.tick_count.saturating_add(self.paused_ticks)
    }

    /// One tick of a paused server.
    pub(super) fn tick_paused(&mut self, now: Instant) {
        self.paused_ticks += 1;
        self.tick_connections(now);
        for level in self.level_ids() {
            // Records that moved or spawned where nothing loads, in an idle level too.
            if self.has_strays(level) {
                self.in_level(level, true, Self::settle_strays);
            }
            let idle = level != LevelId::OVERWORLD
                && self
                    .level_world(level)
                    .is_none_or(|world| world.is_idle(false));
            if !idle {
                self.in_level(level, true, Self::tick_paused_level);
            }
        }
    }

    /// The paused tick of the level worked on.
    fn tick_paused_level(&mut self) {
        self.refresh_environment();
        self.step_chunks(LifecycleStep::Paused);
        if self.world.chunks.has_transitions() {
            self.update_ticking_levels();
        }
        self.entity_lifecycle();
        self.drain_entity_events();
        // What loading wrote (post-processing, the creatures of new chunks).
        self.drain_phase_outbox(0);
        light::broadcast(&mut self.world.chunks, &mut self.players);
        broadcast::broadcast_block_changes(
            &mut self.block_changes,
            &self.world.chunks,
            &mut self.players,
        );
        let work = self.block_changes.context.events.take_light_work();
        light::pass(&mut self.world.chunks, work);
    }

    /// The chunk lifecycle step of the level worked on.
    pub(super) fn step_chunks(&mut self, step: LifecycleStep) {
        // Generation reads this tick's level facts (M11b D8: structure mobs' difficulty,
        // clocks and moon).
        let environment = self.block_changes.context.environment;
        self.world
            .generator
            .set_generation_facts(plank_ports::GenerationFacts {
                difficulty: environment.difficulty,
                day_time: environment.day_time,
                game_time: self.game_time(),
                moon_brightness: environment.moon_brightness,
            });
        let ctx = ChunkCtx {
            storage: self.storage.as_ref(),
            generator: self.world.generator.as_ref(),
            game_time: self.game_time(),
            entities: Some(&self.block_changes.context.entities),
        };
        self.world.chunks.step(step, self.tick_count, &ctx);
        // Right after the unloads, before a move can put another record into those chunks.
        self.drop_unloaded_records();
    }
}
