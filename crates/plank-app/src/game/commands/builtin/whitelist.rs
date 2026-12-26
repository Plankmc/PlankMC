//! `/whitelist on|off|list|add <targets>|remove <targets>|reload` (level 3; vanilla
//! `WhitelistCommand`).
//!
//! * `on` / `off`: `commands.whitelist.alreadyOn|alreadyOff`, else the switch changes (and
//!   `white-list` is rewritten in `server.properties`, off-thread),
//!   `commands.whitelist.enabled|disabled` is broadcast and, for `on`, unlisted players are
//!   kicked when the whitelist is enforced. `on` is refused while `whitelist.json` cannot be
//!   read.
//! * `list`: `commands.whitelist.none`, or `commands.whitelist.list` (count, names joined
//!   with `, `), to the source only.
//! * `add` / `remove`: per profile not yet listed / listed, `commands.whitelist.add|remove.
//!   success` (name) broadcast; none → `commands.whitelist.add|remove.failed`. `remove` then
//!   kicks unlisted players. Only `whitelist.json` counts (operators are not considered).
//!   `add` suggests online players who are not listed, `remove` the listed names.
//! * `reload`: reads `whitelist.json` again (a read error keeps the list, is logged and
//!   fails the command; `add` and `remove` are refused until a reload succeeds), else
//!   broadcasts `commands.whitelist.reloaded`, then kicks unlisted players.
//!
//! Kicks use Paper's rules and text ([`AdminState::kick_unlisted`]).
//!
//! [`AdminState::kick_unlisted`]: crate::admin::AdminState::kick_unlisted

use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;
use tracing::error;

use plank_ports::{AdminListKind, NameAndId};

use super::admin_common::{
    apply_kicks, arg, note_unread, online, suggest_from, tr, with_game_profiles, writable,
};
use crate::game::commands::arguments::GameProfileArgument;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, CommandResult, Context, Exec, command_error,
    command_error_key,
};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let on = literal("on").runs(registry, |_, exec| switch(exec, true));
    let off = literal("off").runs(registry, |_, exec| switch(exec, false));
    let list = literal("list").runs(registry, |_, exec| Ok(show(exec)));
    let add_targets = argument("targets", GameProfileArgument)
        .suggests_shared(suggest_from(|data| {
            data.online
                .iter()
                .filter(|(_, id)| !data.admin.is_whitelisted(*id))
                .map(|(name, _)| name.clone())
                .collect()
        }))
        .runs(registry, add);
    let remove_targets = argument("targets", GameProfileArgument)
        .suggests_shared(suggest_from(|data| data.admin.whitelist_names()))
        .runs(registry, remove);
    let reload = literal("reload").runs(registry, |_, exec| reload(exec));
    let node = literal("whitelist")
        .requires(Requirement::Level(LEVEL))
        .then(on)
        .then(off)
        .then(list)
        .then(literal("add").then(add_targets))
        .then(literal("remove").then(remove_targets))
        .then(reload);
    registry.register(node);
}

fn switch(exec: &mut Exec<'_>, enabled: bool) -> CommandOutcome {
    // A list the server never read would keep everybody out but the operators.
    if enabled && !exec.state().admin.white_list() {
        writable(exec, AdminListKind::Whitelist)?;
    }
    let state = exec.state();
    let players = online(state);
    let outcome = state.admin.set_white_list(enabled, &players);
    if !outcome.changed {
        let key = if enabled {
            "commands.whitelist.alreadyOn"
        } else {
            "commands.whitelist.alreadyOff"
        };
        return Err(command_error_key(key, vec![]));
    }
    let key = if enabled {
        "commands.whitelist.enabled"
    } else {
        "commands.whitelist.disabled"
    };
    exec.success(tr(key), true);
    apply_kicks(exec.state(), outcome.kicks);
    Ok(1.into())
}

fn show(exec: &mut Exec<'_>) -> CommandResult {
    let names = exec.state().admin.snapshot().whitelist_names();
    let count = i32::try_from(names.len()).unwrap_or(i32::MAX);
    if names.is_empty() {
        exec.success(tr("commands.whitelist.none"), false);
    } else {
        exec.success(
            TextComponent::translatable_with(
                "commands.whitelist.list",
                vec![count.into(), names.join(", ").into()],
            ),
            false,
        );
    }
    note_unread(exec, AdminListKind::Whitelist);
    count.into()
}

fn add(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    with_game_profiles(context, exec, "targets", add_profiles)
}

fn add_profiles(exec: &mut Exec<'_>, profiles: Vec<NameAndId>) -> CommandOutcome {
    writable(exec, AdminListKind::Whitelist)?;
    let mut count = 0;
    for profile in profiles {
        let name = profile.name.clone();
        if !exec.state().admin.whitelist_add(profile) {
            continue;
        }
        count += 1;
        exec.success(
            TextComponent::translatable("commands.whitelist.add.success", vec![arg(name)]),
            true,
        );
    }
    if count == 0 {
        return Err(command_error_key("commands.whitelist.add.failed", vec![]));
    }
    Ok(count.into())
}

fn remove(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    with_game_profiles(context, exec, "targets", remove_profiles)
}

fn remove_profiles(exec: &mut Exec<'_>, profiles: Vec<NameAndId>) -> CommandOutcome {
    writable(exec, AdminListKind::Whitelist)?;
    let mut count = 0;
    for profile in profiles {
        // Kicks are decided once, after every change (below).
        if !exec.state().admin.whitelist_remove(profile.id, &[]).changed {
            continue;
        }
        count += 1;
        exec.success(
            TextComponent::translatable(
                "commands.whitelist.remove.success",
                vec![arg(profile.name)],
            ),
            true,
        );
    }
    if count == 0 {
        return Err(command_error_key(
            "commands.whitelist.remove.failed",
            vec![],
        ));
    }
    let state = exec.state();
    let kicks = state.admin.kick_unlisted(&online(state));
    apply_kicks(state, kicks);
    Ok(count.into())
}

fn reload(exec: &mut Exec<'_>) -> CommandOutcome {
    let state = exec.state();
    let players = online(state);
    let kicks = match state.admin.reload_whitelist(&players) {
        Ok(kicks) => kicks,
        Err(e) => {
            error!("Failed to load white-list: {e}");
            let kicks = state.admin.kick_unlisted(&players);
            apply_kicks(state, kicks);
            return Err(command_error(TextComponent::text(
                "whitelist.json could not be read; the list in force stays and the file is not \
                 changed (see the log)",
            )));
        }
    };
    exec.success(tr("commands.whitelist.reloaded"), true);
    apply_kicks(exec.state(), kicks);
    Ok(1.into())
}
