//! `/kill [<targets>]` (level 2; vanilla `KillCommand`, M10 design D43): every target through
//! `Entity.kill(ServerLevel)` and its class overrides.
//!
//! Without targets the source's entity is killed (`permissions.requires.entity` otherwise).
//! A player or a living entity takes `generic_kill` with `Float.MAX_VALUE` through the damage
//! pipeline (`LivingEntity.kill`: it bypasses invulnerability, so creative players die and
//! totems do not save, S21); the experience rule of a mob's death is the normal one (only when
//! a player hurt it shortly before). The ender dragon is removed and its fight told, an end
//! crystal tells the fight before it is removed, a block-attached entity (a frame with its
//! framed map, a painting, a leash knot) is removed through its own kill rule and anything
//! else is removed as killed with the `entity_die` game event (`Entity.kill`).
//! `commands.kill.success.single` (the target) or `.multiple` (the count) is broadcast to
//! ops; the result is the number of targets.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::entity::mob::species::Species;
use plank_game::entity::static_entity::{StaticKind, hanging};
use plank_game::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use plank_game::living::damage::DamageSource;
use plank_game::world::EndFightEvent;
use plank_game::world::game_event::{GameEvent, GameEventContext};
use plank_types::TextComponent;
use plank_types::text::TranslationArg;
use uuid::Uuid;

use super::damage::hurt_target;
use crate::game::ServerState;
use crate::game::commands::arguments::{EntityArgument, EntitySelector};
use crate::game::commands::level_change::{source_target, target_level, with_level};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{BuilderExt, CommandRegistry, CommandResult, Context, Exec};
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
            let target = source_target(exec)?;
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
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

/// The class override of `Entity.kill(ServerLevel)` a stored entity takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KillClass {
    /// A living entity that is not the dragon (a mob, an armor stand):
    /// `LivingEntity.kill`, the hurt with `generic_kill` and the maximum amount.
    Living,
    /// `EnderDragon.kill`: removed, then its fight told.
    Dragon,
    /// `EndCrystal.kill`: its fight told first, then removed.
    Crystal,
    /// `BlockAttachedEntity.kill`: its own removal (a frame's map aside).
    BlockAttached,
    /// `Entity.kill`: removed, then the `entity_die` game event.
    Plain,
}

/// The [`KillClass`] of the stored entity `id`.
fn class_of(state: &ServerState, id: i32) -> KillClass {
    let Some(entity) = state.block_changes.context.entities.get(id) else {
        return KillClass::Plain;
    };
    match &entity.kind {
        EntityKind::Mob(mob) => {
            if matches!(mob.species, Species::EnderDragon(_)) {
                KillClass::Dragon
            } else {
                KillClass::Living
            }
        }
        EntityKind::Static(stored) => match stored.kind() {
            // An armor stand is a LivingEntity: its hurtServer kills it on generic_kill.
            Some(StaticKind::ArmorStand) => KillClass::Living,
            Some(StaticKind::EndCrystal) => KillClass::Crystal,
            Some(kind) if kind.is_block_attached() => KillClass::BlockAttached,
            _ => KillClass::Plain,
        },
        _ => KillClass::Plain,
    }
}

/// `kill(source, targets)`. Each target dies in its own level.
fn kill(exec: &mut Exec<'_>, targets: &[SelectorTarget]) -> CommandResult {
    for target in targets {
        with_level(exec, target_level(target), |exec| {
            kill_target(exec.state(), target);
        });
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

/// `entity.kill(level)` of one target.
fn kill_target(state: &mut ServerState, target: &SelectorTarget) {
    let SelectorTarget::Entity(entity) = target else {
        hurt_target(state, target, &DamageSource::generic_kill(), f32::MAX);
        return;
    };
    let id = entity.id;
    let id = state
        .block_changes
        .context
        .entities
        .resolve(id)
        .unwrap_or(id);
    let class = class_of(state, id);
    let Some(record) = state.block_changes.context.entities.get(id) else {
        return;
    };
    let (uuid, pos) = (record.base.uuid, record.base.pos);
    match class {
        // LivingEntity.kill: generic_kill with the maximum amount.
        KillClass::Living => {
            hurt_target(state, target, &DamageSource::generic_kill(), f32::MAX);
        }
        KillClass::Dragon => {
            {
                let mut world = state.level_blocks();
                remove_entity(&mut world, id, RemovalReason::Killed);
                tell_died(&mut world, id, pos);
            }
            state
                .block_changes
                .context
                .end_fight_events
                .push(EndFightEvent::DragonKilled { id, uuid });
            state.apply_dragon_kills();
        }
        KillClass::Crystal => {
            // `EndCrystal.kill`: `onDestroyedBy` first, then `Entity.kill`.
            state.on_end_crystal_destroyed(id, pos, Uuid::from_u128(uuid), None);
            let mut world = state.level_blocks();
            remove_entity(&mut world, id, RemovalReason::Killed);
            tell_died(&mut world, id, pos);
        }
        KillClass::BlockAttached => {
            // `hanging::kill` removes the entity; the application's removal handler takes a
            // frame's map marker away (`ItemFrame.onKilled` / 26.4's `kill(level)`).
            let mut world = state.level_blocks();
            hanging::kill(&mut world, id, None);
        }
        KillClass::Plain => {
            let mut world = state.level_blocks();
            remove_entity(&mut world, id, RemovalReason::Killed);
            tell_died(&mut world, id, pos);
        }
    }
    state.drain_entity_events();
}

/// `Entity.kill`'s `gameEvent(GameEvent.ENTITY_DIE)`: the dead entity as the event's source.
fn tell_died(world: &mut dyn plank_game::world::BlockWorld, id: i32, pos: plank_types::Vec3) {
    world.post_game_event(
        GameEvent::ENTITY_DIE,
        pos,
        &GameEventContext::of(EntityRef::Stored(id)),
    );
}

#[cfg(test)]
pub(super) mod tests;
