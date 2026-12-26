//! `/op <targets>` (level 3; vanilla `OpCommand`).
//!
//! Each profile that is not an operator gets an `ops.json` entry with `op-permission-level`;
//! an online target first receives its new op level (`entity_event`) and command tree, then
//! `commands.op.success` (name) is broadcast (so the new op sees the grey broadcast too).
//! Nobody changed: `commands.op.failed`. Suggests online players who are not operators.

use plank_brigadier::{Requirement, argument, literal};
use plank_ports::{AdminListKind, NameAndId};
use plank_types::TextComponent;

use super::admin_common::{arg, refresh_permissions, suggest_from, with_game_profiles, writable};
use crate::game::commands::arguments::GameProfileArgument;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Exec, command_error_key};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let targets = argument("targets", GameProfileArgument)
        .suggests_shared(suggest_from(|data| {
            data.online
                .iter()
                .filter(|(_, id)| !data.admin.is_op(*id))
                .map(|(name, _)| name.clone())
                .collect()
        }))
        .runs(registry, |context, exec| {
            with_game_profiles(context, exec, "targets", op)
        });
    let node = literal("op")
        .requires(Requirement::Level(LEVEL))
        .then(targets);
    registry.register(node);
}

fn op(exec: &mut Exec<'_>, profiles: Vec<NameAndId>) -> CommandOutcome {
    writable(exec, AdminListKind::Ops)?;
    let mut count = 0;
    for profile in profiles {
        let (id, name) = (profile.id, profile.name.clone());
        let state = exec.state();
        if !state.admin.op(profile) {
            continue;
        }
        refresh_permissions(state, id);
        count += 1;
        exec.success(
            TextComponent::translatable("commands.op.success", vec![arg(name)]),
            true,
        );
    }
    if count == 0 {
        return Err(command_error_key("commands.op.failed", vec![]));
    }
    Ok(count.into())
}
