//! `/save-off` (level 4; vanilla `SaveOffCommand`): turns chunk autosave off (vanilla's
//! `ServerLevel.noSave`); already off → `commands.save.alreadyOff`, else
//! `commands.save.disabled` is broadcast.
//!
//! While off, autosave skips chunks; player saves, the level data autosave, `/save-all` and
//! the shutdown save still run, as in vanilla. Vanilla also pauses chunk unloads while
//! `noSave` is set; Plank keeps unloading (and saving) chunks that no player needs (a known
//! difference).

use plank_brigadier::{Requirement, literal};

use super::admin_common::tr;
use crate::game::commands::{BuilderExt, CommandRegistry, MAX_PERMISSION_LEVEL, command_error_key};

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("save-off")
        .requires(Requirement::Level(MAX_PERMISSION_LEVEL))
        .runs(registry, |_, exec| {
            if !exec.state().world.chunks.set_autosave(false) {
                return Err(command_error_key("commands.save.alreadyOff", vec![]));
            }
            exec.success(tr("commands.save.disabled"), true);
            Ok(1.into())
        });
    registry.register(node);
}
