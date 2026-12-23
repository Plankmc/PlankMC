//! Commands across levels (M12): running a command in another level, seeing the entities of
//! every level, and moving a target to another level.
//!
//! Vanilla hands each command the `ServerLevel` of its source (`/execute in <dimension>`
//! changes it). Plank works on one level at a time ([`crate::game::levels`]), so a command
//! runs with its source's level swapped in ([`with_level`]) and an operation on a target in
//! another level swaps that level in for the operation.
//!
//! [`change_level`] moves a player inside its own level with the command teleport, and to
//! another level through the level change ([`ServerState::change_level`]). A non-player
//! entity moves to another level through the portal copy
//! ([`ServerState::teleport_stored_across`]).

use plank_brigadier::CommandSyntaxError;
use plank_ports::{ConnectionId, LevelId};
use plank_types::{TextComponent, Vec3};

use super::arguments::world::CommandWorld;
use super::world_impl::StateWorld;
use super::{Exec, command_error, command_error_key};
use crate::game::ServerState;
use crate::game::entities::{EntityTargetView, SelectorTarget};
use crate::game::player::{LevelChange, LevelTransition};

/// Runs `f` with `level` as the level the game works on, then goes back to the level worked on
/// before. A level that is not loaded leaves the level as it is.
pub(crate) fn with_level<R>(
    exec: &mut Exec<'_>,
    level: LevelId,
    f: impl FnOnce(&mut Exec<'_>) -> R,
) -> R {
    let previous = exec.state().world.level;
    let switched = level != previous && exec.state().enter_level(level);
    let result = f(exec);
    if switched {
        exec.state().enter_level(previous);
    }
    result
}

/// The level a selector target is in.
pub(crate) fn target_level(target: &SelectorTarget) -> LevelId {
    match target {
        SelectorTarget::Player(player) => player.level,
        SelectorTarget::Entity(entity) => entity.level,
    }
}

/// The source's entity (`getEntityOrException`): the executing player or, after `/execute as`,
/// the executing entity of the store; `permissions.requires.entity` otherwise.
pub(crate) fn source_target(exec: &mut Exec<'_>) -> Result<SelectorTarget, CommandSyntaxError> {
    let (player, stored) = (exec.source().entity, exec.source().store_entity);
    if let Some(player) = player.and_then(|c| StateWorld::new(exec.state()).player(c)) {
        return Ok(SelectorTarget::Player(player));
    }
    if let Some(id) = stored
        && let Some(entity) = exec
            .state()
            .command_entities()
            .into_iter()
            .find(|entity| entity.id == id)
    {
        return Ok(SelectorTarget::Entity(entity));
    }
    Err(command_error_key("permissions.requires.entity", vec![]))
}

impl ServerState {
    /// Gives a command what vanilla's server-wide player list gives it: the players set
    /// aside by a level tick (or a player's packet) come back until
    /// [`ServerState::close_command_view`]. `true` when this call opened the view; a
    /// command run inside an open one, or where nobody is set aside, opens none.
    pub(crate) fn open_command_view(&mut self) -> bool {
        if self.command_view || !(self.in_level_tick || self.players_parked()) {
            return false;
        }
        self.unpark_players();
        self.command_view = true;
        #[cfg(test)]
        {
            self.command_views += 1;
        }
        // Level changes asked for earlier in this tick happen before the command's own.
        self.run_queued_level_work();
        true
    }

    /// Ends the command view: every player outside the level worked on is set aside again,
    /// the ones the commands moved there included.
    pub(crate) fn close_command_view(&mut self) {
        if std::mem::take(&mut self.command_view) {
            self.park_players();
        }
    }

    /// The non-player entities of every loaded level as entity selectors see them, in level
    /// order and entity id order within a level. Selectors that are not limited to the
    /// source's level (no `distance`, `x`/`y`/`z` or volume) match across all of them, as in
    /// vanilla.
    pub(crate) fn command_entities(&mut self) -> Vec<EntityTargetView> {
        let mut all = Vec::new();
        for level in self.level_ids() {
            if let Some(mut found) = self.in_level(level, false, |state| state.selector_entities())
            {
                all.append(&mut found);
            }
        }
        all
    }
}

/// The text of a refused level change.
const UNAVAILABLE: &str = "Moving to another level is not available yet";

/// Moves the player on `connection` to `pos` in `level`, facing `rot` (`(yaw, pitch)`, each
/// absolute or, for the angles in `relatives`, an offset from the player's own).
///
/// A move inside the player's own level is the command teleport. A move to another level is
/// `ServerPlayer.teleport` with the command's transition (`teleportTo(level, …)`): the
/// position is absolute and `relatives` keeps the direction and rotation flags, which reach
/// the client's `player_position` as they are.
pub(crate) fn change_level(
    exec: &mut Exec<'_>,
    connection: ConnectionId,
    level: LevelId,
    pos: Vec3,
    rot: (f32, f32),
    relatives: i32,
) -> Result<(), CommandSyntaxError> {
    if exec.state().player_level(connection) == Some(level) {
        with_level(exec, level, |exec| {
            exec.state()
                .command_teleport(connection, pos, rot, relatives);
        });
        return Ok(());
    }
    // The command moves through `teleportTo`: a sleeping player leaves its bed first, in
    // the level it sleeps in, and the flying counter restarts on success.
    if let Some(current) = exec.state().player_level(connection) {
        with_level(exec, current, |exec| {
            exec.state().wake_player(connection, true, true);
        });
    }
    let transition = LevelTransition::new(level, pos, rot.0, rot.1)
        .with_relatives(relatives)
        .with_reset_flying_ticks();
    match exec.state().change_level(connection, transition) {
        LevelChange::Moved | LevelChange::SameLevel | LevelChange::Queued => Ok(()),
        LevelChange::Refused => Err(command_error(TextComponent::text(UNAVAILABLE))),
    }
}

/// `/teleport` and `/spreadplayers` move with `teleportTo`'s camera reset: a player `target`
/// watching another entity gets its own view back before it moves.
pub(crate) fn reset_target_camera(exec: &mut Exec<'_>, target: &SelectorTarget) {
    if let SelectorTarget::Player(player) = target
        && let Some(current) = exec.state().player_level(player.connection)
    {
        with_level(exec, current, |exec| {
            exec.state().reset_camera(player.connection);
        });
    }
}

/// Moves the stored entity `id` of level `from` to `pos` in `level`, facing `rot` (`(yaw,
/// pitch)`, each absolute or, for the angles in `relatives`, an offset from the entity's
/// own): `Entity.teleport` with the command's transition. `None` from the copy (the entity
/// or the destination level missing) is the unavailable error, as for a refused player
/// change.
pub(crate) fn change_entity_level(
    exec: &mut Exec<'_>,
    from: LevelId,
    id: i32,
    level: LevelId,
    pos: Vec3,
    rot: (f32, f32),
    relatives: i32,
) -> Result<(), CommandSyntaxError> {
    // A target already gone (a vehicle's move recreates its passenger under a new id)
    // is skipped silently: official `Entity.teleport` returns null for a removed entity
    // and `performTeleport` goes on.
    let present = exec.state().in_level(from, false, |state| {
        state.block_changes.context.entities.get(id).is_some()
    });
    if present == Some(false) {
        return Ok(());
    }
    match exec
        .state()
        .teleport_stored_across(from, id, level, pos, rot.0, rot.1, relatives)
    {
        Some(_) => Ok(()),
        None => Err(command_error(TextComponent::text(UNAVAILABLE))),
    }
}
