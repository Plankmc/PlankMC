//! `/transfer <hostname> [<port> [<players>]]` (level 3; vanilla `TransferCommand`).
//!
//! Sends the `transfer` packet (host, port; default port 25565, default target the source
//! player, else `permissions.requires.player`) to each player, then reports through vanilla's
//! response tracker: `commands.transfer.success.single` (display name, host, port) for one
//! player, `commands.transfer.success.multiple` (count, host, port) otherwise, broadcast to
//! ops; no players → `commands.transfer.error.no_players`.

use plank_brigadier::arguments::{get_integer, get_string, integer_range, string};
use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::Transfer;
use plank_protocol::types::VarInt;
use plank_types::TextComponent;

use super::admin_common::players;
use crate::game::commands::arguments::EntityArgument;
use crate::game::commands::arguments::world::{CommandWorld, PlayerView};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

/// The port used when none is given.
const DEFAULT_PORT: i32 = 25565;

pub(super) fn register(registry: &mut CommandRegistry) {
    let targets = argument("players", EntityArgument::players()).runs(registry, |context, exec| {
        let targets = players(context, exec, "players")?;
        let port = get_integer(context, "port")?;
        transfer(context, exec, port, &targets)
    });
    let port = argument("port", integer_range(1, 65535))
        .runs(registry, |context, exec| {
            let port = get_integer(context, "port")?;
            let target = source_player(exec)?;
            transfer(context, exec, port, &[target])
        })
        .then(targets);
    let hostname = argument("hostname", string())
        .runs(registry, |context, exec| {
            let target = source_player(exec)?;
            transfer(context, exec, DEFAULT_PORT, &[target])
        })
        .then(port);
    let node = literal("transfer")
        .requires(Requirement::Level(LEVEL))
        .then(hostname);
    registry.register(node);
}

/// The source's player (`getPlayerOrException`).
fn source_player(exec: &mut Exec<'_>) -> Result<PlayerView, plank_brigadier::CommandSyntaxError> {
    let entity = exec.source().entity;
    entity
        .and_then(|connection| StateWorld::new(exec.state()).player(connection))
        .ok_or_else(|| command_error_key("permissions.requires.player", vec![]))
}

fn transfer(
    context: &Context,
    exec: &mut Exec<'_>,
    port: i32,
    targets: &[PlayerView],
) -> CommandOutcome {
    let host = get_string(context, "hostname")?;
    let packet = Transfer {
        host: host.clone(),
        port: VarInt(port),
        properties: std::collections::BTreeMap::new(),
    };
    for target in targets {
        if let Some(player) = exec.state().players.get_mut(&target.connection) {
            player.send(&packet);
        }
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets {
        [] => {
            return Err(command_error_key(
                "commands.transfer.error.no_players",
                vec![],
            ));
        }
        [only] => TextComponent::translatable_with(
            "commands.transfer.success.single",
            vec![only.display_name.clone().into(), host.into(), port.into()],
        ),
        _ => TextComponent::translatable_with(
            "commands.transfer.success.multiple",
            vec![count.into(), host.into(), port.into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}
