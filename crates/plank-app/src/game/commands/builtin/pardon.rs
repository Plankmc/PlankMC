//! `/pardon <targets>` (level 3; vanilla `PardonCommand`): lifts the ban of each profile,
//! `commands.pardon.success` (name) broadcast per pardon; none banned →
//! `commands.pardon.failed`. Suggests the names in `banned-players.json`.

use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;

use plank_ports::{AdminListKind, NameAndId};

use super::admin_common::{arg, suggest_from, with_game_profiles, writable};
use crate::game::commands::arguments::GameProfileArgument;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Exec, command_error_key};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let targets = argument("targets", GameProfileArgument)
        .suggests_shared(suggest_from(|data| {
            data.admin
                .banned_players(data.now_ms)
                .map(|entry| entry.user.name.clone())
                .collect()
        }))
        .runs(registry, |context, exec| {
            with_game_profiles(context, exec, "targets", pardon)
        });
    let node = literal("pardon")
        .requires(Requirement::Level(LEVEL))
        .then(targets);
    registry.register(node);
}

fn pardon(exec: &mut Exec<'_>, profiles: Vec<NameAndId>) -> CommandOutcome {
    writable(exec, AdminListKind::BannedPlayers)?;
    let mut count = 0;
    for profile in profiles {
        let now = crate::game::now_ms();
        if !exec.state().admin.pardon(profile.id, now) {
            continue;
        }
        count += 1;
        exec.success(
            TextComponent::translatable("commands.pardon.success", vec![arg(profile.name)]),
            true,
        );
    }
    if count == 0 {
        return Err(command_error_key("commands.pardon.failed", vec![]));
    }
    Ok(count.into())
}
