//! `/ban <targets> [<reason>]` (level 3; vanilla `BanPlayerCommands`).
//!
//! For each profile without a ban in force: a `banned-players.json` entry (source = the
//! command source's name: `Server`, `Rcon` or the player; reason = the plain text of the
//! resolved message; no expiry), `commands.ban.success` (name, reason message) broadcast to
//! ops, then the player is disconnected with `multiplayer.disconnect.banned` if online.
//! Nothing banned: `commands.ban.failed`.

use plank_brigadier::{Requirement, argument, literal};
use plank_ports::{AdminListKind, BanInfo, NameAndId};
use plank_types::TextComponent;

use super::admin_common::{apply_kicks, arg, message, online, with_game_profiles, writable};
use crate::admin::texts;
use crate::game::commands::arguments::{GameProfileArgument, MessageArgument};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key, render_english,
};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let reason = argument("reason", MessageArgument).runs(registry, |context, exec| {
        let reason = message(context, exec, "reason")?;
        ban(context, exec, Some(&reason))
    });
    let targets = argument("targets", GameProfileArgument)
        .runs(registry, |context, exec| ban(context, exec, None))
        .then(reason);
    let node = literal("ban")
        .requires(Requirement::Level(LEVEL))
        .then(targets);
    registry.register(node);
}

fn ban(context: &Context, exec: &mut Exec<'_>, reason: Option<&TextComponent>) -> CommandOutcome {
    let source = exec.source().text_name.clone();
    let reason = reason.cloned();
    with_game_profiles(context, exec, "targets", move |exec, profiles| {
        ban_profiles(exec, profiles, &source, reason.as_ref())
    })
}

fn ban_profiles(
    exec: &mut Exec<'_>,
    profiles: Vec<NameAndId>,
    source: &str,
    reason: Option<&TextComponent>,
) -> CommandOutcome {
    writable(exec, AdminListKind::BannedPlayers)?;
    let mut count = 0;
    for profile in profiles {
        let now = crate::game::now_ms();
        let ban = BanInfo {
            created_ms: now,
            source: source.to_owned(),
            expires_ms: None,
            reason: reason.map(render_english),
        };
        let reason_message = texts::reason_message(&ban);
        let name = profile.name.clone();
        let state = exec.state();
        let players = online(state);
        let outcome = state.admin.ban(profile, ban, &players, now);
        if !outcome.changed {
            continue;
        }
        count += 1;
        exec.success(
            TextComponent::translatable("commands.ban.success", vec![arg(name), reason_message]),
            true,
        );
        apply_kicks(exec.state(), outcome.kicks);
    }
    if count == 0 {
        return Err(command_error_key("commands.ban.failed", vec![]));
    }
    Ok(count.into())
}
