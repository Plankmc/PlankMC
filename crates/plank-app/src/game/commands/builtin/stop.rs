//! `/stop` (level 4; vanilla `StopCommand`): `commands.stop.stopping`, broadcast to ops, then
//! the server halts (the composition root runs the same stop as a console `stop`).

use plank_brigadier::{Requirement, literal};
use plank_types::TextComponent;

use crate::game::commands::{BuilderExt, CommandRegistry, MAX_PERMISSION_LEVEL};

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("stop")
        .requires(Requirement::Level(MAX_PERMISSION_LEVEL))
        .runs(registry, |_, exec| {
            exec.success(
                TextComponent::translatable("commands.stop.stopping", vec![]),
                true,
            );
            exec.request_stop();
            Ok(1.into())
        });
    registry.register(node);
}
