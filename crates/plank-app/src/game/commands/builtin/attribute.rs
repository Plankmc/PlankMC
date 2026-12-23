//! `/attribute <target> <attribute> ...` (level 2; vanilla `AttributeCommand`, M10 design D21,
//! D43), a test lever over the target's attribute map (a player, a stored mob or a stored
//! armor stand):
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
//! arguments. Setting a mob's or armor stand's `minecraft:scale` refreshes its box at once
//! (`LivingEntity.onAttributeUpdated`); a stand's changed map is saved in its compound. The
//! modifier-id suggestions of `remove` and `value get` are announced as server-side and
//! answer nothing (the providers cannot read the target's map).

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
        // Vanilla's feedback display name (the entity hover for a mob, the
        // tell-click name for a player), not the plain name.
        self.target.display_name().clone().into()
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

/// Which entity's box a scale change refreshes.
#[derive(Clone, Copy)]
enum ScaleRefresh {
    /// A stored mob (`mob::refresh_dimensions_world`).
    Mob,
    /// A stored armor stand (`armor_stand::refresh_dimensions_world`).
    Static,
}

/// The target's map, or `commands.attribute.failed.no_attribute` when its supplier lacks the
/// attribute (`getEntityWithAttribute`, `getAttributeInstance`). A stored mob's or armor
/// stand's map is reached in its level; a scale change refreshes its box at once
/// (`LivingEntity.onAttributeUpdated`). With `persist`, a changed map is written back to the
/// stand's compound: it is the stand's saved attribute list, whose equipment modifiers are
/// transient and reapplied from the equipment.
fn with_map<R>(
    exec: &mut Exec<'_>,
    target: &Target,
    persist: bool,
    act: impl FnOnce(&mut AttributeMap) -> R,
) -> Result<R, CommandSyntaxError> {
    match &target.target {
        SelectorTarget::Player(player) => {
            let connection = player.connection;
            let outcome = {
                let map = exec
                    .state()
                    .players
                    .get_mut(&connection)
                    .map(|player| &mut player.living_mut().attributes)
                    .filter(|map| map.has_attribute(&target.attribute));
                match map {
                    Some(map) => {
                        let before = map.value(&target.attribute);
                        let result = act(map);
                        (
                            result,
                            map.value(&target.attribute).to_bits() != before.to_bits(),
                        )
                    }
                    None => return Err(no_attribute(target)),
                }
            };
            // `LivingEntity.onAttributeUpdated` for the transmit range:
            // track or untrack the player's waypoint at once.
            if outcome.1 && target.attribute == "minecraft:waypoint_transmit_range" {
                let state = exec.state();
                state
                    .tracking
                    .refresh_waypoint(connection, &mut state.players);
            }
            Ok(outcome.0)
        }
        SelectorTarget::Entity(entity) => {
            let (id, level) = (entity.id, entity.level);
            with_level(exec, level, |exec| {
                let (result, refresh) = {
                    let Some(record) = exec.state().block_changes.context.entities.get_mut(id)
                    else {
                        return Err(no_attribute(target));
                    };
                    let type_id = record.base.type_id;
                    match &mut record.kind {
                        plank_game::entity::EntityKind::Mob(mob) => {
                            let map = &mut mob.living.attributes;
                            if !map.has_attribute(&target.attribute) {
                                return Err(no_attribute(target));
                            }
                            let result = act(map);
                            let refresh = scale_refresh(target).then_some(ScaleRefresh::Mob);
                            (result, refresh)
                        }
                        plank_game::entity::EntityKind::Static(stored)
                            if stored.kind()
                                == Some(
                                    plank_game::entity::static_entity::StaticKind::ArmorStand,
                                ) =>
                        {
                            let Some(mut map) = stored.attributes(type_id) else {
                                return Err(no_attribute(target));
                            };
                            if !map.has_attribute(&target.attribute) {
                                return Err(no_attribute(target));
                            }
                            let before = map.clone();
                            let result = act(&mut map);
                            if persist && map != before {
                                map.write_nbt(&mut stored.raw);
                            }
                            let refresh = scale_refresh(target).then_some(ScaleRefresh::Static);
                            (result, refresh)
                        }
                        _ => return Err(no_attribute(target)),
                    }
                };
                if let Some(refresh) = refresh {
                    let mut world = exec.state().level_blocks();
                    match refresh {
                        ScaleRefresh::Mob => {
                            plank_game::entity::mob::refresh_dimensions_world(&mut world, id);
                        }
                        ScaleRefresh::Static => {
                            plank_game::entity::static_entity::armor_stand::refresh_dimensions_world(
                                &mut world,
                                id,
                            );
                        }
                    }
                }
                Ok(result)
            })
        }
    }
}

/// Whether the command targets `minecraft:scale`.
fn scale_refresh(target: &Target) -> bool {
    target.attribute == plank_game::attribute::definitions::names::SCALE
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
    let value = with_map(exec, &target, false, |map| {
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
    with_map(exec, &target, true, |map| {
        map.set_base(&target.attribute, value);
    })?;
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
    let base = with_map(exec, &target, true, |map| map.reset_base(&target.attribute))?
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
    let added = with_map(exec, &target, true, |map| {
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
    let removed = with_map(exec, &target, true, |map| {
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
    // `AttributeMap.hasModifier` creates no instance.
    let amount = with_map(exec, &target, false, |map| {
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

#[cfg(test)]
mod tests {
    use plank_game::entity::{EntityKind, static_entity::StaticKind};
    use plank_game::world::BlockWorld;

    use super::super::setblock::test_support::{Server, key, server};

    /// The first armor stand's (width, height) and stored compound.
    fn stand(server: &mut Server) -> (f32, f32, plank_nbt::Compound) {
        let world = server.state.level_blocks();
        let entity = world
            .context_ref()
            .entities
            .iter()
            .find(|e| matches!(&e.kind, EntityKind::Static(s) if s.kind() == Some(StaticKind::ArmorStand)))
            .expect("a stand");
        let EntityKind::Static(stored) = &entity.kind else {
            unreachable!()
        };
        (entity.base.width, entity.base.height, stored.raw.clone())
    }

    /// A stand is a living entity with the official attribute map: `/attribute` reads and
    /// changes its `minecraft:scale`, the change is saved in its compound and its box follows
    /// at once (normal, small and marker).
    #[test]
    fn attribute_reads_and_sets_a_stands_scale_and_its_box_follows() {
        let mut server = server();
        server.run("summon minecraft:armor_stand 0 -60 0");
        assert_eq!(server.only_key(), "commands.summon.success");
        server.run("attribute @e[type=armor_stand,limit=1] minecraft:scale get");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.attribute.value.get.success");
        // The scale attribute a living entity always has.
        server.run("attribute @e[type=armor_stand,limit=1] minecraft:scale base set 2");
        assert_eq!(
            server.only_key(),
            "commands.attribute.base_value.set.success"
        );
        let (width, height, raw) = stand(&mut server);
        assert_eq!((width, height), (1.0, 3.95));
        // Saved on the stand, not only in the live map.
        let saved = raw.list("attributes").expect("saved attributes");
        assert!(
            saved.iter().any(|entry| {
                entry.as_compound().is_some_and(|c| {
                    c.string("id") == Some("minecraft:scale") && c.double("base") == Some(2.0)
                })
            }),
            "{saved:?}"
        );
        // An attribute the stand's supplier lacks answers no_attribute (follow_range is
        // not an armor stand attribute).
        server.run("attribute @e[type=armor_stand,limit=1] minecraft:follow_range get");
        assert_eq!(server.only_key(), "commands.attribute.failed.no_attribute");
    }

    /// The small and marker stands keep the official box: half of the type's box, nothing.
    #[test]
    fn small_and_marker_stands_follow_their_scale() {
        let mut server = server();
        server.run("summon minecraft:armor_stand 0 -60 0 {Small:1b}");
        assert_eq!(server.only_key(), "commands.summon.success");
        server.run("attribute @e[type=armor_stand,limit=1] minecraft:scale base set 2");
        let (width, height, _) = stand(&mut server);
        assert_eq!((width, height), (0.5, 1.975));
        server.run("summon minecraft:armor_stand 3 -60 0 {Marker:1b,Tags:[\"m\"]}");
        server.run("attribute @e[tag=m,limit=1] minecraft:scale base set 3");
        let world = server.state.level_blocks();
        let marker = world
            .context_ref()
            .entities
            .iter()
            .find(|e| matches!(&e.kind, EntityKind::Static(s) if s.kind() == Some(StaticKind::ArmorStand) && s.raw.boolean("Marker").unwrap_or(false)))
            .expect("a marker");
        assert_eq!((marker.base.width, marker.base.height), (0.0, 0.0));
    }
}
