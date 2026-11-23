//! `/kill [<targets>]` (level 2; vanilla `KillCommand`, M10 design D43): living targets through
//! `generic_kill`, others removed.
//!
//! Without targets the source's entity is killed (`permissions.requires.entity` otherwise).
//! Players take `generic_kill` with `Float.MAX_VALUE` through the damage pipeline
//! (`LivingEntity.kill`: it bypasses invulnerability, so creative players die and totems do not
//! save, S21); every other entity is removed as killed (`Entity.kill`; game event
//! `entity_die`). `commands.kill.success.single` (the target) or `.multiple` (the count) is
//! broadcast to ops; the result is the number of targets.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::entity::{RemovalReason, remove_entity};
use plank_game::living::damage::DamageSource;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::damage::hurt_target;
use crate::game::commands::arguments::{CommandWorld, EntityArgument, EntitySelector};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandRegistry, CommandResult, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let targets =
        argument("targets", EntityArgument::entities()).runs(registry, |context, exec| {
            let targets = targets(context, exec)?;
            Ok(kill(exec, &targets))
        });
    let node = literal("kill")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let target = source_entity(exec)?;
            Ok(kill(exec, &[target]))
        })
        .then(targets);
    registry.register(node);
}

/// `EntityArgument.getEntities` over the level's players and entities.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.selector_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

/// `getEntityOrException`.
fn source_entity(exec: &mut Exec<'_>) -> Result<SelectorTarget, CommandSyntaxError> {
    let entity = exec.source().entity;
    entity
        .and_then(|connection| StateWorld::new(exec.state()).player(connection))
        .map(SelectorTarget::Player)
        .ok_or_else(|| command_error_key("permissions.requires.entity", vec![]))
}

/// `kill(source, targets)`.
fn kill(exec: &mut Exec<'_>, targets: &[SelectorTarget]) -> CommandResult {
    for target in targets {
        let state = exec.state();
        match target {
            SelectorTarget::Player(_) => {
                hurt_target(state, target, &DamageSource::generic_kill(), f32::MAX);
            }
            SelectorTarget::Entity(entity) => {
                {
                    let mut world = state.level_blocks();
                    remove_entity(&mut world, entity.id, RemovalReason::Killed);
                }
                state.drain_entity_events();
            }
        }
    }
    let message = match targets {
        [only] => TextComponent::translatable(
            "commands.kill.success.single",
            vec![only.display_name().clone()],
        ),
        _ => TextComponent::translatable_with(
            "commands.kill.success.multiple",
            vec![TranslationArg::Int(
                i32::try_from(targets.len()).unwrap_or(i32::MAX),
            )],
        ),
    };
    exec.success(message, true);
    i32::try_from(targets.len()).unwrap_or(i32::MAX).into()
}

#[cfg(test)]
pub(super) mod tests;
