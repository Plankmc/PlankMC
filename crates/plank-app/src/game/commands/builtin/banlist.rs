//! `/banlist [ips|players]` (level 3; vanilla `BanListCommands`).
//!
//! Without an argument, the player bans then the IP bans (those in force). None:
//! `commands.banlist.none`; otherwise `commands.banlist.list` (count) and one
//! `commands.banlist.entry` (name or address, source, reason message) per ban. Sent to the
//! source only; the result is the count.

use std::sync::Arc;

use plank_brigadier::{Requirement, literal};
use plank_ports::{AdminListKind, BanInfo};
use plank_types::TextComponent;

use super::admin_common::{arg, note_unread, tr};
use crate::admin::texts;
use crate::game::commands::{BuilderExt, CommandRegistry, CommandResult, Exec};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

/// Which lists to show.
#[derive(Clone, Copy)]
enum Lists {
    All,
    Ips,
    Players,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let ips = literal("ips").runs(registry, |_, exec| Ok(listed(exec, Lists::Ips)));
    let players = literal("players").runs(registry, |_, exec| Ok(listed(exec, Lists::Players)));
    let node = literal("banlist")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| Ok(listed(exec, Lists::All)))
        .then(ips)
        .then(players);
    registry.register(node);
}

/// [`show`], then which of the shown lists were not read.
fn listed(exec: &mut Exec<'_>, lists: Lists) -> CommandResult {
    let result = show(exec, lists);
    if matches!(lists, Lists::All | Lists::Players) {
        note_unread(exec, AdminListKind::BannedPlayers);
    }
    if matches!(lists, Lists::All | Lists::Ips) {
        note_unread(exec, AdminListKind::BannedIps);
    }
    result
}

fn show(exec: &mut Exec<'_>, lists: Lists) -> CommandResult {
    let now = crate::game::now_ms();
    let snapshot = Arc::clone(exec.state().admin.snapshot());
    let mut entries: Vec<(&str, &BanInfo)> = Vec::new();
    if matches!(lists, Lists::All | Lists::Players) {
        entries.extend(
            snapshot
                .banned_players(now)
                .map(|entry| (entry.user.name.as_str(), &entry.ban)),
        );
    }
    if matches!(lists, Lists::All | Lists::Ips) {
        entries.extend(
            snapshot
                .banned_ips(now)
                .map(|entry| (entry.ip.as_str(), &entry.ban)),
        );
    }
    if entries.is_empty() {
        exec.success(tr("commands.banlist.none"), false);
        return 0.into();
    }
    let count = i32::try_from(entries.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with("commands.banlist.list", vec![count.into()]),
        false,
    );
    for (name, ban) in entries {
        exec.success(
            TextComponent::translatable(
                "commands.banlist.entry",
                vec![arg(name), arg(&ban.source), texts::reason_message(ban)],
            ),
            false,
        );
    }
    count.into()
}
