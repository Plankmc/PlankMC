//! `/pardon-ip <target>` (level 3; vanilla `PardonIpCommand`): the target must be an IP
//! literal (`commands.pardonip.invalid`) with a ban in force for exactly that text
//! (`commands.pardonip.failed`); `commands.pardonip.success` (address) is broadcast. Suggests
//! the addresses in `banned-ips.json`.

use plank_brigadier::arguments::{get_string, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_ports::AdminListKind;
use plank_types::TextComponent;

use super::admin_common::{arg, is_ip_literal, suggest_from, writable};
use crate::game::commands::{BuilderExt, CommandRegistry, command_error_key};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let target = argument("target", word())
        .suggests_shared(suggest_from(|data| {
            data.admin
                .banned_ips(data.now_ms)
                .map(|entry| entry.ip.clone())
                .collect()
        }))
        .runs(registry, |context, exec| {
            let ip = get_string(context, "target")?;
            if !is_ip_literal(&ip) {
                return Err(command_error_key("commands.pardonip.invalid", vec![]));
            }
            writable(exec, AdminListKind::BannedIps)?;
            if !exec.state().admin.pardon_ip(&ip, crate::game::now_ms()) {
                return Err(command_error_key("commands.pardonip.failed", vec![]));
            }
            exec.success(
                TextComponent::translatable("commands.pardonip.success", vec![arg(ip)]),
                true,
            );
            Ok(1.into())
        });
    let node = literal("pardon-ip")
        .requires(Requirement::Level(LEVEL))
        .then(target);
    registry.register(node);
}
