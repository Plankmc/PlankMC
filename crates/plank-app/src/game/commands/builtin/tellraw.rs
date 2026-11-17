//! `/tellraw <targets> <message>` (level 2; vanilla `TellRawCommand`).
//!
//! Each target gets the component as a system message, its selectors resolved against the
//! source (the entity override only changes the default scoreboard entity, and Plank has no
//! scoreboard yet). No feedback; the result is the number of targets.

use plank_brigadier::{Requirement, argument, literal};

use super::admin_common::players;
use crate::game::commands::arguments::{ComponentArgument, EntityArgument, ParsedComponent};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{BuilderExt, CommandRegistry};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let message = argument("message", ComponentArgument).runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        let component = context.argument::<ParsedComponent>("message")?.clone();
        let mut count = 0;
        for target in targets {
            let source = exec.source().clone();
            let resolved = component.resolve(&source, &StateWorld::new(exec.state()))?;
            exec.system(target.connection, resolved);
            count += 1;
        }
        Ok(count.into())
    });
    let node = literal("tellraw")
        .requires(Requirement::Level(LEVEL))
        .then(argument("targets", EntityArgument::players()).then(message));
    registry.register(node);
}
