//! `/save-all [flush]` (level 4; vanilla `SaveAllCommand`).
//!
//! `commands.save.saving` to the source, then everything is handed to storage like vanilla's
//! `saveEverything(silent, flush, force = true)`: every online player, every dirty chunk (even
//! while `/save-off` is in effect) and the level data. Then `commands.save.success` is
//! broadcast to ops.
//!
//! Saves are asynchronous in Plank (the game thread never waits for the disk). Without
//! `flush` the success follows at once, once the writes are queued; with `flush` the command
//! is pending (M6 D18) until storage reports every write submitted before it as done
//! ([`IoCompletion::Flushed`](plank_ports::IoCompletion::Flushed), whose token is the pending
//! token), and the success (and an RCON reply) is sent then. When writes are not on disk at
//! that point, the answer is an error with their number instead; the log has each failure.
//! These are the writes that failed for good since the command
//! ([`WorldStorage::write_failures`](plank_ports::WorldStorage::write_failures)) and those
//! storage still holds after one more try, whenever they failed
//! ([`WorldStorage::held_writes`](plank_ports::WorldStorage::held_writes)). Without `flush` the
//! writes are not waited for, and `commands.save.failed` is never sent.

use plank_brigadier::{Requirement, literal};
use plank_types::TextComponent;

use super::admin_common::tr;
use crate::game::ServerState;
use crate::game::chunks::ChunkCtx;
use crate::game::commands::{
    BuilderExt, CommandRegistry, CommandResult, Exec, MAX_PERMISSION_LEVEL,
};

pub(super) fn register(registry: &mut CommandRegistry) {
    let flush = literal("flush").runs(registry, |_, exec| Ok(save_all(exec, true)));
    let node = literal("save-all")
        .requires(Requirement::Level(MAX_PERMISSION_LEVEL))
        .runs(registry, |_, exec| Ok(save_all(exec, false)))
        .then(flush);
    registry.register(node);
}

fn save_all(exec: &mut Exec<'_>, flush: bool) -> CommandResult {
    exec.success(tr("commands.save.saving"), false);
    let failures_before = exec.state().storage.write_failures();
    save_everything(exec.state());
    if !flush {
        exec.success(tr("commands.save.success"), true);
        return 1.into();
    }
    let result = exec.pending(move |exec, _flushed| {
        let failures = exec.state().storage.write_failures();
        // What failed for good since the command, and what is still held from any time.
        let failed = failures.saturating_sub(failures_before) + exec.state().storage.held_writes();
        if failed > 0 {
            exec.failure(TextComponent::text(format!(
                "The game was not saved: {failed} write(s) failed, see the server log"
            )));
            return Ok(0.into());
        }
        exec.success(tr("commands.save.success"), true);
        Ok(1.into())
    });
    if let CommandResult::Pending(token) = result {
        exec.state().storage.flush(token.0);
    }
    result
}

/// Hands the players, every dirty chunk and the level data to storage (in that order, like
/// vanilla's `saveEverything`). Also used by the panic recovery of the game loop.
pub(crate) fn save_everything(state: &mut ServerState) {
    save(state, true);
}

/// [`save_everything`] as an autosave does it: the chunks of a level with saving off
/// (`/save-off`) are left alone.
pub(crate) fn save_as_autosave(state: &mut ServerState) {
    save(state, false);
}

fn save(state: &mut ServerState, forced: bool) {
    let mut connections: Vec<_> = state
        .players
        .values()
        .map(|p| (p.entity_id(), p.connection_id()))
        .collect();
    connections.sort_unstable();
    for (_, connection) in connections {
        state.save_in_place(connection);
    }
    // Records where no chunk is loaded are in no holder: they are written here.
    for level in state.level_ids() {
        let saving_off = state
            .level_world(level)
            .is_some_and(|world| !world.chunks.autosave_on());
        if (forced || !saving_off) && state.has_strays(level) {
            state.in_level(level, true, ServerState::flush_strays);
        }
    }
    // M12: every loaded level's dirty chunks, in vanilla's order.
    let storage = std::sync::Arc::clone(&state.storage);
    let game_time = state.game_time();
    for (world, entities) in state.worlds_with_entities_mut() {
        if !forced && !world.chunks.autosave_on() {
            continue;
        }
        let ctx = ChunkCtx {
            storage: storage.as_ref(),
            generator: world.generator.as_ref(),
            game_time,
            entities: Some(entities),
        };
        world.chunks.save_dirty(&ctx);
    }
    state.save_level();
}
