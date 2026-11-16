//! `/save-on` (level 4; vanilla `SaveOnCommand`): turns chunk autosave back on
//! (`MinecraftServer.setAutoSave(true)`); already on → `commands.save.alreadyOn`, else
//! `commands.save.enabled` is broadcast.

use plank_brigadier::{Requirement, literal};

use super::admin_common::tr;
use crate::game::commands::{BuilderExt, CommandRegistry, MAX_PERMISSION_LEVEL, command_error_key};

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("save-on")
        .requires(Requirement::Level(MAX_PERMISSION_LEVEL))
        .runs(registry, |_, exec| {
            if !exec.state().world.chunks.set_autosave(true) {
                return Err(command_error_key("commands.save.alreadyOn", vec![]));
            }
            exec.success(tr("commands.save.enabled"), true);
            Ok(1.into())
        });
    registry.register(node);
}
