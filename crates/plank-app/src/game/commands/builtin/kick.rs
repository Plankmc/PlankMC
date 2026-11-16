//! `/kick <targets> [<reason>]` (level 3; vanilla `KickCommand`).
//!
//! Each target is disconnected with the reason (default `multiplayer.disconnect.kicked`,
//! "Kicked by an operator.") and `commands.kick.success` (display name, reason) is broadcast
//! to ops. A dedicated server is always published and has no singleplayer owner, so
//! `commands.kick.singleplayer.failed` never happens and `commands.kick.owner.failed` only
//! for an empty target list (which the selector already refuses).

use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;

use super::admin_common::{message, players, tr};
use crate::game::commands::arguments::{EntityArgument, MessageArgument};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let reason = argument("reason", MessageArgument).runs(registry, |context, exec| {
        let reason = message(context, exec, "reason")?;
        kick(context, exec, &reason)
    });
    let targets = argument("targets", EntityArgument::players())
        .runs(registry, |context, exec| {
            kick(context, exec, &tr("multiplayer.disconnect.kicked"))
        })
        .then(reason);
    let node = literal("kick")
        .requires(Requirement::Level(LEVEL))
        .then(targets);
    registry.register(node);
}

fn kick(context: &Context, exec: &mut Exec<'_>, reason: &TextComponent) -> CommandOutcome {
    let targets = players(context, exec, "targets")?;
    let mut count = 0;
    for target in targets {
        if let Some(player) = exec.state().players.get_mut(&target.connection) {
            player.kick(reason.clone());
        }
        exec.success(
            TextComponent::translatable(
                "commands.kick.success",
                vec![target.display_name, reason.clone()],
            ),
            true,
        );
        count += 1;
    }
    if count == 0 {
        return Err(command_error_key("commands.kick.owner.failed", vec![]));
    }
    Ok(count.into())
}
