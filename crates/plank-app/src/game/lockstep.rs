//! Lockstep test mode (ADR 0029): the real server's side of the per-tick differential.
//!
//! Off unless `ServerSettings::lockstep` names a folder; then the test-only `/lockstep`
//! command exists (`commands/builtin/lockstep.rs`) and this module holds its state. The
//! reference side is the seed plugin's `/lockstep`, with the same sub-commands:
//!
//! * `init`: every entity ticks regardless of players (the reference's activation ranges at
//!   0). The reference's `tickChunks` draw (`shuffleRandom.setSeed(random.nextLong())`) is
//!   the real server's own, in `spawning::SpawnScheduler::tick`.
//! * `force x1 z1 x2 z2`: chunks (chunk coordinates, inclusive) that are loaded and entity
//!   ticking without a player, like the reference's force-loaded chunks. A ticket is asked for
//!   on every tick.
//! * `seed n`: the entity, level and random-tick randoms restart from `n`.
//! * `begin seed ticks name`: `seed`, then record 0 of the dump; the next `ticks` game ticks
//!   each add one record, at the end of the overworld's tick. When the last one is written
//!   the dump goes to `<folder>/<name>.txt`.
//! * `status`: `idle`, `forced <ready>/<total>`, `running <n>` or `done <name> <n>`.

use std::path::PathBuf;

use plank_game::lockstep::Lockstep;
use plank_types::ChunkPos;

use super::{LevelId, ServerState};

/// The state of the test mode.
#[derive(Debug)]
pub(super) struct Mode {
    dir: PathBuf,
    initialised: bool,
    forced: Vec<ChunkPos>,
    run: Option<Run>,
    done: Option<(String, u32)>,
}

struct Run {
    name: String,
    total: u32,
    recorded: u32,
    recorder: Lockstep,
}

impl std::fmt::Debug for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Run")
            .field("name", &self.name)
            .field("recorded", &self.recorded)
            .finish_non_exhaustive()
    }
}

impl Mode {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            initialised: false,
            forced: Vec::new(),
            run: None,
            done: None,
        }
    }
}

impl ServerState {
    /// `/lockstep init`.
    pub(crate) fn lockstep_init(&mut self) -> Result<(), &'static str> {
        let mode = self.lockstep.as_mut().ok_or("lockstep mode is off")?;
        mode.initialised = true;
        if self.world.level != LevelId::OVERWORLD {
            return Err("lockstep runs in the overworld");
        }
        self.block_changes.context.entities.activation.disable();
        Ok(())
    }

    /// `/lockstep force`: the chunks `x1..=x2` by `z1..=z2` (chunk coordinates).
    pub(crate) fn lockstep_force(
        &mut self,
        x1: i32,
        z1: i32,
        x2: i32,
        z2: i32,
    ) -> Result<usize, &'static str> {
        let mode = self.lockstep.as_mut().ok_or("lockstep mode is off")?;
        for x in x1.min(x2)..=x1.max(x2) {
            for z in z1.min(z2)..=z1.max(z2) {
                let pos = ChunkPos::new(x, z);
                if !mode.forced.contains(&pos) {
                    mode.forced.push(pos);
                }
            }
        }
        Ok(mode.forced.len())
    }

    /// `/lockstep seed`.
    pub(crate) fn lockstep_seed(&mut self, seed: i64) -> Result<(), &'static str> {
        self.lockstep.as_ref().ok_or("lockstep mode is off")?;
        self.block_changes.context.seed_lockstep(seed);
        Ok(())
    }

    /// `/lockstep levelstate`: the level random's 48-bit state, as a decimal.
    pub(crate) fn lockstep_level_state(&self) -> Result<String, &'static str> {
        self.lockstep.as_ref().ok_or("lockstep mode is off")?;
        Ok(format!(
            "levelstate {}",
            self.block_changes.context.random.state()
        ))
    }

    /// `/lockstep begin`.
    pub(crate) fn lockstep_begin(
        &mut self,
        seed: i64,
        ticks: u32,
        name: &str,
    ) -> Result<(), &'static str> {
        let mode = self.lockstep.as_ref().ok_or("lockstep mode is off")?;
        if !mode.initialised {
            return Err("run `lockstep init` first");
        }
        if mode.run.is_some() {
            return Err("busy");
        }
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err("the name is letters, digits, `_` and `-`");
        }
        self.block_changes.context.seed_lockstep(seed);
        let recorder = Lockstep::new(&format!("lockstep seed={seed} ticks={ticks} (real server)"));
        {
            let world = self.level_blocks();
            recorder.snapshot(&world);
        }
        if let Some(mode) = self.lockstep.as_mut() {
            mode.done = None;
            mode.run = Some(Run {
                name: name.to_owned(),
                total: ticks,
                recorded: 0,
                recorder,
            });
        }
        Ok(())
    }

    /// `/lockstep status`.
    pub(crate) fn lockstep_status(&self) -> String {
        let Some(mode) = &self.lockstep else {
            return "off".to_owned();
        };
        if let Some(run) = &mode.run {
            return format!("running {}", run.recorded);
        }
        if let Some((name, n)) = &mode.done {
            return format!("done {name} {n}");
        }
        if mode.forced.is_empty() {
            return "idle".to_owned();
        }
        let ready = mode
            .forced
            .iter()
            .filter(|pos| self.world.chunks.is_entity_ticking(**pos))
            .count();
        format!("forced {ready}/{}", mode.forced.len())
    }

    /// The start of an overworld tick: the forced chunks ask for their ticket.
    pub(super) fn lockstep_tick_start(&mut self) {
        if self.world.level != LevelId::OVERWORLD {
            return;
        }
        if let Some(mode) = &self.lockstep {
            for pos in mode.forced.clone() {
                self.world.chunks.add_pearl_ticket(pos);
            }
        }
    }

    /// The end of an overworld tick that advanced the game: one record.
    pub(super) fn lockstep_tick_end(&mut self, advanced: bool) {
        if !advanced || self.world.level != LevelId::OVERWORLD {
            return;
        }
        let Some(mut run) = self.lockstep.as_mut().and_then(|m| m.run.take()) else {
            return;
        };
        {
            let world = self.level_blocks();
            run.recorder.snapshot(&world);
        }
        run.recorded += 1;
        let Some(mode) = self.lockstep.as_mut() else {
            return;
        };
        if run.recorded < run.total {
            mode.run = Some(run);
            return;
        }
        let path = mode.dir.join(format!("{}.txt", run.name));
        if let Err(error) = std::fs::create_dir_all(&mode.dir)
            .and_then(|()| std::fs::write(&path, run.recorder.text()))
        {
            tracing::warn!("lockstep: cannot write {}: {error}", path.display());
        }
        mode.done = Some((run.name, run.recorded));
    }
}
