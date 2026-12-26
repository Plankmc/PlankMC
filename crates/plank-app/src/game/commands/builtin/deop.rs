//! `/deop <targets>` (level 3; vanilla `DeOpCommands`).
//!
//! Each operator is removed from `ops.json`; an online target receives op level 0 and the
//! level-0 command tree, then `commands.deop.success` (name) is broadcast. Nobody changed:
//! `commands.deop.failed`. Afterwards unlisted players are kicked when the whitelist is
//! enforced (`kickUnlistedPlayers`). Suggests the names in `ops.json`.

use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;

use plank_ports::{AdminListKind, NameAndId};

use super::admin_common::{
    apply_kicks, arg, online, refresh_permissions, suggest_from, with_game_profiles, writable,
};
use crate::game::commands::arguments::GameProfileArgument;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Exec, command_error_key};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let targets = argument("targets", GameProfileArgument)
        .suggests_shared(suggest_from(|data| {
            data.admin.ops().map(|op| op.user.name.clone()).collect()
        }))
        .runs(registry, |context, exec| {
            with_game_profiles(context, exec, "targets", deop)
        });
    let node = literal("deop")
        .requires(Requirement::Level(LEVEL))
        .then(targets);
    registry.register(node);
}

fn deop(exec: &mut Exec<'_>, profiles: Vec<NameAndId>) -> CommandOutcome {
    writable(exec, AdminListKind::Ops)?;
    let mut count = 0;
    for profile in profiles {
        let state = exec.state();
        // Kicks are decided once, after every change (below).
        if !state.admin.deop(profile.id, &[]).changed {
            continue;
        }
        refresh_permissions(state, profile.id);
        count += 1;
        exec.success(
            TextComponent::translatable("commands.deop.success", vec![arg(profile.name)]),
            true,
        );
    }
    if count == 0 {
        return Err(command_error_key("commands.deop.failed", vec![]));
    }
    let state = exec.state();
    let kicks = state.admin.kick_unlisted(&online(state));
    apply_kicks(state, kicks);
    Ok(count.into())
}
