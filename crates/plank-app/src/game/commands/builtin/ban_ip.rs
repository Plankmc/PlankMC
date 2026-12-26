//! `/ban-ip <target> [<reason>]` (level 3; vanilla `BanIpCommands`).
//!
//! The target is an IP literal, or the name of an online player whose address is banned
//! (Java's textual form); anything else is `commands.banip.invalid`. A ban in force for that
//! text is `commands.banip.failed`. Otherwise the entry is added, `commands.banip.success`
//! (address, reason message) is broadcast, then `commands.banip.info` (count, names) when
//! online players use that address, and they are disconnected with
//! `multiplayer.disconnect.ip_banned`. The result is the number of players kicked.

use plank_brigadier::arguments::{get_string, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_ports::{AdminListKind, BanInfo};
use plank_types::TextComponent;

use super::admin_common::{apply_kicks, arg, is_ip_literal, message, online, writable};
use crate::admin::texts;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{MessageArgument, join_names};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key, render_english,
};
use crate::game::player::Player;

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let reason = argument("reason", MessageArgument).runs(registry, |context, exec| {
        let reason = message(context, exec, "reason")?;
        ban_ip_or_name(context, exec, Some(&reason))
    });
    let target = argument("target", word())
        .runs(registry, |context, exec| {
            ban_ip_or_name(context, exec, None)
        })
        .then(reason);
    let node = literal("ban-ip")
        .requires(Requirement::Level(LEVEL))
        .then(target);
    registry.register(node);
}

fn ban_ip_or_name(
    context: &Context,
    exec: &mut Exec<'_>,
    reason: Option<&TextComponent>,
) -> CommandOutcome {
    let target = get_string(context, "target")?;
    if is_ip_literal(&target) {
        return ban_ip(exec, &target, reason);
    }
    // `PlayerList.getPlayerByName`, then `ServerPlayer.getIpAddress` (Java's textual form).
    let state = exec.state();
    let address = StateWorld::new(state)
        .player_by_name(&target)
        .and_then(|player| state.players.get(&player.connection))
        .and_then(Player::address)
        .map(|address| texts::ip_text(address.ip()));
    match address {
        Some(address) => ban_ip(exec, &address, reason),
        None => Err(command_error_key("commands.banip.invalid", vec![])),
    }
}

fn ban_ip(exec: &mut Exec<'_>, ip: &str, reason: Option<&TextComponent>) -> CommandOutcome {
    writable(exec, AdminListKind::BannedIps)?;
    let now = crate::game::now_ms();
    let ban = BanInfo {
        created_ms: now,
        source: exec.source().text_name.clone(),
        expires_ms: None,
        reason: reason.map(render_english),
    };
    let reason_message = texts::reason_message(&ban);
    let state = exec.state();
    let players = online(state);
    let outcome = state.admin.ban_ip(ip.to_owned(), ban, &players, now);
    if !outcome.changed {
        return Err(command_error_key("commands.banip.failed", vec![]));
    }
    let world = StateWorld::new(state);
    let kicked: Vec<_> = outcome
        .kicks
        .iter()
        .filter_map(|kick| world.player_by_uuid(kick.player))
        .collect();
    exec.success(
        TextComponent::translatable("commands.banip.success", vec![arg(ip), reason_message]),
        true,
    );
    if !kicked.is_empty() {
        exec.success(
            TextComponent::translatable(
                "commands.banip.info",
                vec![arg(kicked.len().to_string()), join_names(&kicked)],
            ),
            true,
        );
    }
    let count = i32::try_from(outcome.kicks.len()).unwrap_or(i32::MAX);
    apply_kicks(exec.state(), outcome.kicks);
    Ok(count.into())
}
