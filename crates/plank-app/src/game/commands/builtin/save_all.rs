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
//! token), and the success (and an RCON reply) is sent then. Storage reports failed writes
//! itself, so `commands.save.failed` is never sent.

use plank_brigadier::{Requirement, literal};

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
    save_everything(exec.state());
    if !flush {
        exec.success(tr("commands.save.success"), true);
        return 1.into();
    }
    let result = exec.pending(|exec, _flushed| {
        exec.success(tr("commands.save.success"), true);
        Ok(1.into())
    });
    if let CommandResult::Pending(token) = result {
        exec.state().storage.flush(token.0);
    }
    result
}

/// Hands the players, every dirty chunk and the level data to storage (in that order, like
/// vanilla's `saveEverything`).
fn save_everything(state: &mut ServerState) {
    let world_uuid = state.world.level_state.world_uuid();
    let mut connections: Vec<_> = state
        .players
        .values()
        .map(|p| (p.entity_id(), p.connection_id()))
        .collect();
    connections.sort_unstable();
    for (_, connection) in connections {
        // M10b (B22): the pearls are taken for the save with their owner.
        state.save_pearls(connection);
        if let Some(player) = state.players.get(&connection) {
            crate::game::save_player(state.storage.as_ref(), world_uuid, player);
        }
    }
    let ctx = ChunkCtx {
        storage: state.storage.as_ref(),
        generator: state.world.generator.as_ref(),
        game_time: state.game_time(),
    };
    state.world.chunks.save_dirty(&ctx);
    state.save_level();
}
