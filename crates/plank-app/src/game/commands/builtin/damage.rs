//! `/damage <target> <amount> [<damageType> [at <location> | by <entity> [from <cause>]]]` (level
//! 2; vanilla `DamageCommand`, M10 design D43).
//!
//! The amount is a float of at least 0; the type defaults to `minecraft:generic`. `at` gives
//! the source a position, `by` a direct and causing entity, `from` a separate causing entity.
//! The target's `hurtServer` decides: a hurt that went through broadcasts
//! `commands.damage.success` (amount, target) to ops and returns 1; a refused one fails with
//! `commands.damage.invulnerable` and sends nothing else (S9, S21). Players go through the
//! damage pipeline with its packets ([`hurt_target`]); other entities through the store's
//! hurt rules (items and orbs lose health, the rest refuses).

use plank_brigadier::arguments::{float_min, get_float};
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::entity::EntityRef;
use plank_game::living::damage::{DamageSource, hurt};
use plank_types::{Identifier, TextComponent};

use crate::game::ServerState;
use crate::game::commands::arguments::{
    Coordinates, EntityArgument, EntitySelector, ResourceArgument, ResourceRef, Vec3Argument,
};
use crate::game::commands::level_change::{target_level, with_level};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// How the source's entities and position are given.
#[derive(Clone, Copy)]
enum Form {
    /// The type alone (or `generic` without it).
    Plain,
    /// `at <location>`.
    At,
    /// `by <entity>`.
    By,
    /// `by <entity> from <cause>`.
    ByFrom,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let Ok(damage_types) = Identifier::minecraft("damage_type") else {
        return;
    };
    let at = literal("at").then(
        argument("location", Vec3Argument::vec3()).runs(registry, |context, exec| {
            damage(context, exec, true, Form::At)
        }),
    );
    let by = literal("by").then(
        argument("entity", EntityArgument::entity())
            .runs(registry, |context, exec| {
                damage(context, exec, true, Form::By)
            })
            .then(literal("from").then(
                argument("cause", EntityArgument::entity()).runs(registry, |context, exec| {
                    damage(context, exec, true, Form::ByFrom)
                }),
            )),
    );
    let damage_type = argument("damageType", ResourceArgument::new(damage_types))
        .runs(registry, |context, exec| {
            damage(context, exec, true, Form::Plain)
        })
        .then(at)
        .then(by);
    let amount = argument("amount", float_min(0.0))
        .runs(registry, |context, exec| {
            damage(context, exec, false, Form::Plain)
        })
        .then(damage_type);
    let node = literal("damage")
        .requires(Requirement::Level(LEVEL))
        .then(argument("target", EntityArgument::entity()).then(amount));
    registry.register(node);
}

/// `EntityArgument.getEntity` over the level's players and entities.
fn single(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<SelectorTarget, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.target(&source, &StateWorld::new(state), &entities)
}

/// The [`EntityRef`] of a target.
fn entity_ref(state: &ServerState, target: &SelectorTarget) -> Option<EntityRef> {
    match target {
        SelectorTarget::Player(player) => state
            .players
            .get(&player.connection)
            .map(|p| EntityRef::Player(p.entity_id())),
        SelectorTarget::Entity(entity) => Some(EntityRef::Stored(entity.id)),
    }
}

/// `damage(source, target, amount, damageSource)`.
fn damage(context: &Context, exec: &mut Exec<'_>, typed: bool, form: Form) -> CommandOutcome {
    let target = single(context, exec, "target")?;
    let amount = get_float(context, "amount")?;
    let kind = if typed {
        context
            .argument::<ResourceRef>("damageType")?
            .id
            .to_string()
    } else {
        "minecraft:generic".to_owned()
    };
    let mut source = DamageSource::of(&kind);
    match form {
        Form::Plain => {}
        Form::At => {
            let coordinates = *context.argument::<Coordinates>("location")?;
            let origin = exec.source().clone();
            source.position = Some(coordinates.position(&origin, &StateWorld::new(exec.state())));
        }
        Form::By | Form::ByFrom => {
            let entity = single(context, exec, "entity")?;
            let direct = entity_ref(exec.state(), &entity);
            source.direct = direct;
            source.causing = direct;
            if matches!(form, Form::ByFrom) {
                let cause = single(context, exec, "cause")?;
                source.causing = entity_ref(exec.state(), &cause);
            }
        }
    }
    let hurt = with_level(exec, target_level(&target), |exec| {
        hurt_target(exec.state(), &target, &source, amount)
    });
    if !hurt {
        return Err(command_error_key("commands.damage.invulnerable", vec![]));
    }
    exec.success(
        TextComponent::translatable_with(
            "commands.damage.success",
            vec![amount.into(), target.display_name().clone().into()],
        ),
        true,
    );
    Ok(1.into())
}

/// `target.hurtServer(level, source, amount)`: a player through the damage pipeline (its
/// packets sent where vanilla does, a death included), another entity through the store's
/// hurt rules. Returns whether the hurt went through.
pub(super) fn hurt_target(
    state: &mut ServerState,
    target: &SelectorTarget,
    source: &DamageSource,
    amount: f32,
) -> bool {
    match target {
        SelectorTarget::Player(player) => {
            let facts = state.player_facts();
            let Some((outcome, events)) =
                state.with_player_living(player.connection, &facts, |living, _, ctx| {
                    hurt(living, ctx, source, amount)
                })
            else {
                return false;
            };
            state.apply_living_events(player.connection, events);
            state.drain_entity_events();
            outcome.hurt
        }
        SelectorTarget::Entity(entity) => {
            let hurt = {
                let mut world = state.level_blocks();
                plank_game::entity::physics::inside::hurt_stored(
                    &mut world, entity.id, source, amount,
                )
            };
            state.drain_entity_events();
            hurt
        }
    }
}

#[cfg(test)]
mod tests;
