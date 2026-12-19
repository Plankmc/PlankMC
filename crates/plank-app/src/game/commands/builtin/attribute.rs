//! `/attribute <target> <attribute> ...` (level 2; vanilla `AttributeCommand`, M10 design D21,
//! D43), a test lever over the target's attribute map (a player or a stored mob):
//!
//! * `get [<scale>]`: `commands.attribute.value.get.success` (attribute, name, value); result
//!   `(int) (value × scale)`.
//! * `base get [<scale>]`: `commands.attribute.base_value.get.success`, same result rule.
//! * `base set <value>`: `commands.attribute.base_value.set.success` (attribute, name, value);
//!   result 1.
//! * `base reset`: the supplier's base, `commands.attribute.base_value.reset.success`
//!   (attribute, name, base); result 1.
//! * `modifier add <id> <value> add_value|add_multiplied_base|add_multiplied_total`: a
//!   permanent modifier; `commands.attribute.failed.modifier_already_present` (id, attribute,
//!   name) when the id is taken, else `commands.attribute.modifier.add.success` (id,
//!   attribute, name); result 1.
//! * `modifier remove <id>`: `commands.attribute.failed.no_modifier` (attribute, name, id)
//!   or `commands.attribute.modifier.remove.success` (id, attribute, name); result 1.
//! * `modifier value get <id> [<scale>]`: `commands.attribute.modifier.value.get.success`
//!   (id, attribute, name, amount); result `(int) (amount × scale)`.
//!
//! Feedback goes to the source only. An attribute the entity's supplier lacks fails with
//! `commands.attribute.failed.no_attribute` (name, attribute). The attribute is the
//! translatable description; the name is the plain entity name; numbers are numeric
//! arguments. Setting a mob's `minecraft:scale` refreshes its box at once
//! (`LivingEntity.onAttributeUpdated`). The modifier-id suggestions of `remove` and
//! `value get` are announced as server-side and answer nothing (the providers cannot
//! read the target's map).

use plank_brigadier::arguments::{double_arg, get_double};
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::attribute::map::AttributeMap;
use plank_game::attribute::{AttributeModifier, Operation};
use plank_types::text::TranslationArg;
use plank_types::{Identifier, TextComponent};

use crate::game::commands::arguments::{
    EntityArgument, EntitySelector, IdentifierArgument, ResourceArgument, ResourceRef,
};
use crate::game::commands::level_change::with_level;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let get = literal("get")
        .runs(registry, |context, exec| {
            get_value(context, exec, 1.0, false)
        })
        .then(
            argument("scale", double_arg()).runs(registry, |context, exec| {
                let scale = get_double(context, "scale")?;
                get_value(context, exec, scale, false)
            }),
        );
    let base = literal("base")
        .then(literal("set").then(argument("value", double_arg()).runs(registry, set_base)))
        .then(
            literal("get")
                .runs(registry, |context, exec| {
                    get_value(context, exec, 1.0, true)
                })
                .then(
                    argument("scale", double_arg()).runs(registry, |context, exec| {
                        let scale = get_double(context, "scale")?;
                        get_value(context, exec, scale, true)
                    }),
                ),
        )
        .then(literal("reset").runs(registry, reset_base));
    let mut value = argument("value", double_arg());
    for operation in Operation::ALL {
        value = value.then(
            literal(operation.name()).runs(registry, move |context, exec| {
                add_modifier(context, exec, operation)
            }),
        );
    }
    let modifier = literal("modifier")
        .then(literal("add").then(argument("id", IdentifierArgument).then(value)))
        .then(
            literal("remove").then(
                argument("id", IdentifierArgument)
                    .suggests(|_, builder| Ok(builder.build()))
                    .runs(registry, remove_modifier),
            ),
        )
        .then(
            literal("value").then(
                literal("get").then(
                    argument("id", IdentifierArgument)
                        .suggests(|_, builder| Ok(builder.build()))
                        .runs(registry, |context, exec| modifier_value(context, exec, 1.0))
                        .then(
                            argument("scale", double_arg()).runs(registry, |context, exec| {
                                let scale = get_double(context, "scale")?;
                                modifier_value(context, exec, scale)
                            }),
                        ),
                ),
            ),
        );
    let attribute = argument(
        "attribute",
        ResourceArgument::new(
            Identifier::minecraft("attribute")
                .unwrap_or_else(|_| unreachable!("a valid registry id")),
        ),
    )
    .then(get)
    .then(base)
    .then(modifier);
    let node = literal("attribute")
        .requires(Requirement::Level(LEVEL))
        .then(argument("target", EntityArgument::entity()).then(attribute));
    registry.register(node);
}

/// The parsed target and attribute.
struct Target {
    target: SelectorTarget,
    attribute: String,
}

impl Target {
    fn name(&self) -> TranslationArg {
        let name = match &self.target {
            SelectorTarget::Player(player) => player.name.clone(),
            SelectorTarget::Entity(entity) => entity.name.clone(),
        };
        TextComponent::text(name).into()
    }

    /// `getAttributeDescription`: the attribute's translatable name.
    fn description(&self) -> TranslationArg {
        let key = plank_data::attributes::attribute_named(&self.attribute)
            .map_or_else(|| self.attribute.clone(), |a| a.translation_key.to_owned());
        TextComponent::translatable(key, vec![]).into()
    }
}

fn target(context: &Context, exec: &mut Exec<'_>) -> Result<Target, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("target")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    let target = selector.target(&source, &StateWorld::new(state), &entities)?;
    let attribute = context.argument::<ResourceRef>("attribute")?.id.to_string();
    Ok(Target { target, attribute })
}

/// The target's map, or `commands.attribute.failed.no_attribute` when its supplier lacks the
/// attribute (`getEntityWithAttribute`, `getAttributeInstance`). A stored mob's map is
/// reached in its level; a scale change refreshes its box at once.
fn with_map<R>(
    exec: &mut Exec<'_>,
    target: &Target,
    act: impl FnOnce(&mut AttributeMap) -> R,
) -> Result<R, CommandSyntaxError> {
    match &target.target {
        SelectorTarget::Player(player) => {
            let map = exec
                .state()
                .players
                .get_mut(&player.connection)
                .map(|player| &mut player.living_mut().attributes)
                .filter(|map| map.has_attribute(&target.attribute));
            match map {
                Some(map) => Ok(act(map)),
                None => Err(no_attribute(target)),
            }
        }
        SelectorTarget::Entity(entity) => {
            let (id, level) = (entity.id, entity.level);
            with_level(exec, level, |exec| {
                let state = exec.state();
                let map = state
                    .block_changes
                    .context
                    .entities
                    .get_mut(id)
                    .and_then(|record| match &mut record.kind {
                        plank_game::entity::EntityKind::Mob(mob) => {
                            Some(&mut mob.living.attributes)
                        }
                        _ => None,
                    })
                    .filter(|map| map.has_attribute(&target.attribute));
                match map {
                    Some(map) => {
                        let result = act(map);
                        if target.attribute == plank_game::attribute::definitions::names::SCALE {
                            let mut world = exec.state().level_blocks();
                            plank_game::entity::mob::refresh_dimensions_world(&mut world, id);
                        }
                        Ok(result)
                    }
                    None => Err(no_attribute(target)),
                }
            })
        }
    }
}

fn no_attribute(target: &Target) -> CommandSyntaxError {
    command_error_key_with(
        "commands.attribute.failed.no_attribute",
        vec![target.name(), target.description()],
    )
}

/// Java's `(int) (value × scale)`: saturating, NaN is 0.
#[allow(clippy::cast_possible_truncation)]
fn scaled(value: f64, scale: f64) -> i32 {
    (value * scale) as i32
}

fn get_value(context: &Context, exec: &mut Exec<'_>, scale: f64, base: bool) -> CommandOutcome {
    let target = target(context, exec)?;
    let value = with_map(exec, &target, |map| {
        if base {
            map.base(&target.attribute)
        } else {
            map.value(&target.attribute)
        }
    })?;
    let key = if base {
        "commands.attribute.base_value.get.success"
    } else {
        "commands.attribute.value.get.success"
    };
    exec.success(
        TextComponent::translatable_with(
            key,
            vec![target.description(), target.name(), value.into()],
        ),
        false,
    );
    Ok(scaled(value, scale).into())
}

fn set_base(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let target = target(context, exec)?;
    let value = get_double(context, "value")?;
    with_map(exec, &target, |map| map.set_base(&target.attribute, value))?;
    exec.success(
        TextComponent::translatable_with(
            "commands.attribute.base_value.set.success",
            vec![target.description(), target.name(), value.into()],
        ),
        false,
    );
    Ok(1.into())
}

fn reset_base(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let target = target(context, exec)?;
    let base = with_map(exec, &target, |map| map.reset_base(&target.attribute))?
        .unwrap_or_else(|| plank_game::attribute::definitions::default_value(&target.attribute));
    exec.success(
        TextComponent::translatable_with(
            "commands.attribute.base_value.reset.success",
            vec![target.description(), target.name(), base.into()],
        ),
        false,
    );
    Ok(1.into())
}

fn modifier_id(context: &Context) -> Result<String, CommandSyntaxError> {
    Ok(context.argument::<Identifier>("id")?.to_string())
}

fn add_modifier(context: &Context, exec: &mut Exec<'_>, operation: Operation) -> CommandOutcome {
    let target = target(context, exec)?;
    let id = modifier_id(context)?;
    let amount = get_double(context, "value")?;
    let added = with_map(exec, &target, |map| {
        if map.has_modifier(&target.attribute, &id) {
            return false;
        }
        map.add_modifier(
            &target.attribute,
            AttributeModifier::new(id.clone(), amount, operation),
            true,
        );
        true
    })?;
    if !added {
        return Err(command_error_key_with(
            "commands.attribute.failed.modifier_already_present",
            vec![id.as_str().into(), target.description(), target.name()],
        ));
    }
    exec.success(
        TextComponent::translatable_with(
            "commands.attribute.modifier.add.success",
            vec![id.as_str().into(), target.description(), target.name()],
        ),
        false,
    );
    Ok(1.into())
}

fn remove_modifier(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let target = target(context, exec)?;
    let id = modifier_id(context)?;
    let removed = with_map(exec, &target, |map| {
        map.remove_modifier(&target.attribute, &id)
    })?;
    if !removed {
        return Err(no_modifier(&target, &id));
    }
    exec.success(
        TextComponent::translatable_with(
            "commands.attribute.modifier.remove.success",
            vec![id.as_str().into(), target.description(), target.name()],
        ),
        false,
    );
    Ok(1.into())
}

fn modifier_value(context: &Context, exec: &mut Exec<'_>, scale: f64) -> CommandOutcome {
    let target = target(context, exec)?;
    let id = modifier_id(context)?;
    let amount = with_map(exec, &target, |map| {
        map.touch(&target.attribute);
        map.modifier(&target.attribute, &id).map(|m| m.amount)
    })?
    .ok_or_else(|| no_modifier(&target, &id))?;
    exec.success(
        TextComponent::translatable_with(
            "commands.attribute.modifier.value.get.success",
            vec![
                id.as_str().into(),
                target.description(),
                target.name(),
                amount.into(),
            ],
        ),
        false,
    );
    Ok(scaled(amount, scale).into())
}

fn no_modifier(target: &Target, id: &str) -> CommandSyntaxError {
    command_error_key_with(
        "commands.attribute.failed.no_modifier",
        vec![target.description(), target.name(), id.into()],
    )
}
