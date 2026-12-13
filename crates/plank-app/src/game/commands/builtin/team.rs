//! `/team ...` (level 2; vanilla `TeamCommand`).
//!
//! Creates and removes teams, moves players between them and changes their options. Every
//! change is sent to all players as the `set_player_team` packet vanilla sends, and the
//! feedback uses vanilla's translation keys.

use plank_brigadier::arguments::{bool_arg, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_game::scoreboard::{CollisionRule, Team, TeamColor, Visibility};
use plank_protocol::packets::play::TeamMode;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common::players;
use crate::game::commands::arguments::{ComponentArgument, EntityArgument, ParsedComponent};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::scoreboard::{team_join, team_leave, team_packet, team_remove};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let add = literal("add").then(argument("team", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("team")?.clone();
        team_add(exec, &name)
    }));
    let remove = literal("remove").then(argument("team", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("team")?.clone();
        team_remove_command(exec, &name)
    }));
    let empty = literal("empty").then(argument("team", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("team")?.clone();
        team_empty(exec, &name)
    }));
    let join = literal("join").then(
        argument("team", word()).then(
            argument("members", EntityArgument::players()).runs(registry, |context, exec| {
                let name = context.argument::<String>("team")?.clone();
                let members = players(context, exec, "members")?;
                team_join_command(exec, &name, &members)
            }),
        ),
    );
    let leave = literal("leave").then(
        argument("members", EntityArgument::players()).runs(registry, |context, exec| {
            let members = players(context, exec, "members")?;
            team_leave_command(exec, &members)
        }),
    );
    let modify = literal("modify").then(argument("team", word()).then(modify_options(registry)));
    let list = literal("list")
        .runs(registry, |_, exec| team_list(exec, None))
        .then(
            argument("team", word()).runs(registry, |context, exec| {
                let name = context.argument::<String>("team")?.clone();
                team_list(exec, Some(&name))
            }),
        );

    registry.register(
        literal("team")
            .requires(Requirement::Level(LEVEL))
            .then(add)
            .then(remove)
            .then(empty)
            .then(join)
            .then(leave)
            .then(modify)
            .then(list),
    );
}

fn modify_options(
    registry: &mut CommandRegistry,
) -> plank_brigadier::ArgumentBuilder<crate::game::commands::CommandSource> {
    let color = literal("color").then(argument("color", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("team")?.clone();
        let color = context.argument::<String>("color")?.clone();
        let Some(color) = TeamColor::parse(&color) else {
            return Err(command_error_key_with(
                "argument.color.invalid",
                vec![TranslationArg::Component(TextComponent::text(color))],
            ));
        };
        team_set_color(exec, &name, color)
    }));
    let friendly_fire = literal("friendlyFire").then(
        argument("allowed", bool_arg()).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let allowed = *context.argument::<bool>("allowed")?;
            team_set_friendly_fire(exec, &name, allowed)
        }),
    );
    let see_friendly_invisibles = literal("seeFriendlyInvisibles").then(
        argument("allowed", bool_arg()).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let allowed = *context.argument::<bool>("allowed")?;
            team_set_see_friendly_invisibles(exec, &name, allowed)
        }),
    );
    let nametag_visibility = literal("nametagVisibility").then(
        argument("visibility", word()).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let visibility = context.argument::<String>("visibility")?.clone();
            let Some(visibility) = Visibility::parse(&visibility) else {
                return Err(command_error_key_with(
                    "argument.visibility.invalid",
                    vec![TranslationArg::Component(TextComponent::text(visibility))],
                ));
            };
            team_set_nametag_visibility(exec, &name, visibility)
        }),
    );
    let death_message_visibility = literal("deathMessageVisibility").then(
        argument("visibility", word()).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let visibility = context.argument::<String>("visibility")?.clone();
            let Some(visibility) = Visibility::parse(&visibility) else {
                return Err(command_error_key_with(
                    "argument.visibility.invalid",
                    vec![TranslationArg::Component(TextComponent::text(visibility))],
                ));
            };
            team_set_death_message_visibility(exec, &name, visibility)
        }),
    );
    let collision_rule = literal("collisionRule").then(
        argument("rule", word()).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let rule = context.argument::<String>("rule")?.clone();
            let Some(rule) = CollisionRule::parse(&rule) else {
                return Err(command_error_key_with(
                    "argument.collisionRule.invalid",
                    vec![TranslationArg::Component(TextComponent::text(rule))],
                ));
            };
            team_set_collision_rule(exec, &name, rule)
        }),
    );
    let prefix = literal("prefix").then(
        argument("prefix", ComponentArgument).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let prefix = resolve(context, exec, "prefix")?;
            team_set_prefix(exec, &name, prefix)
        }),
    );
    let suffix = literal("suffix").then(
        argument("suffix", ComponentArgument).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let suffix = resolve(context, exec, "suffix")?;
            team_set_suffix(exec, &name, suffix)
        }),
    );
    let display_name = literal("displayName").then(
        argument("displayName", ComponentArgument).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let display = resolve(context, exec, "displayName")?;
            team_set_display_name(exec, &name, display)
        }),
    );
    color
        .then(friendly_fire)
        .then(see_friendly_invisibles)
        .then(nametag_visibility)
        .then(death_message_visibility)
        .then(collision_rule)
        .then(prefix)
        .then(suffix)
        .then(display_name)
}

fn resolve(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<TextComponent, plank_brigadier::CommandSyntaxError> {
    let parsed = context.argument::<ParsedComponent>(name)?.clone();
    let source = exec.source().clone();
    parsed.resolve(&source, &StateWorld::new(exec.state()))
}

fn team_not_found(name: &str) -> plank_brigadier::CommandSyntaxError {
    command_error_key_with(
        "argument.team.notFound",
        vec![TranslationArg::Component(TextComponent::text(name.to_owned()))],
    )
}

fn team_add(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    if exec.state().scoreboard.board.team(name).is_some() {
        return Err(command_error_key_with("commands.team.add.duplicate", Vec::new()));
    }
    let team = Team::new(name);
    exec.state().scoreboard_change().add_team(team.clone());
    exec.state()
        .broadcast_scoreboard(&team_packet(&team, TeamMode::Add));
    exec.success(
        TextComponent::translatable(
            "commands.team.add.success",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}

fn team_remove_command(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    if exec.state().scoreboard_change().remove_team(name).is_none() {
        return Err(team_not_found(name));
    }
    exec.state().broadcast_scoreboard(&team_remove(name));
    exec.success(
        TextComponent::translatable(
            "commands.team.remove.success",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}

fn team_empty(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
        return Err(team_not_found(name));
    };
    if team.players.is_empty() {
        return Err(command_error_key_with(
            "commands.team.empty.unchanged",
            Vec::new(),
        ));
    }
    let removed = std::mem::take(&mut team.players);
    let count = i32::try_from(removed.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with(
            "commands.team.empty.success",
            vec![count.into(), TextComponent::text(name.to_owned()).into()],
        ),
        true,
    );
    Ok(count.into())
}

fn team_join_command(
    exec: &mut Exec<'_>,
    name: &str,
    members: &[crate::game::commands::arguments::world::PlayerView],
) -> CommandOutcome {
    if exec.state().scoreboard.board.team(name).is_none() {
        return Err(team_not_found(name));
    }
    let names: Vec<String> = members.iter().map(|member| member.name.clone()).collect();
    for member in &names {
        exec.state().scoreboard_change().join_team(member, name);
    }
    exec.state()
        .broadcast_scoreboard(&team_join(name, &names));
    let count = i32::try_from(names.len()).unwrap_or(i32::MAX);
    let message = match members {
        [only] => TextComponent::translatable(
            "commands.team.join.success.single",
            vec![
                only.display_name.clone(),
                TextComponent::text(name.to_owned()),
            ],
        ),
        _ => TextComponent::translatable_with(
            "commands.team.join.success.multiple",
            vec![count.into(), TextComponent::text(name.to_owned()).into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn team_leave_command(
    exec: &mut Exec<'_>,
    members: &[crate::game::commands::arguments::world::PlayerView],
) -> CommandOutcome {
    let mut by_team: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for member in members {
        if let Some(team) = exec.state().scoreboard.board.player_team(&member.name) {
            by_team
                .entry(team.name.clone())
                .or_default()
                .push(member.name.clone());
        }
    }
    for (team, names) in &by_team {
        for name in names {
            exec.state().scoreboard_change().leave_team(name, team);
        }
        exec.state()
            .broadcast_scoreboard(&team_leave(team, names));
    }
    let count = i32::try_from(members.len()).unwrap_or(i32::MAX);
    let message = match members {
        [only] => TextComponent::translatable(
            "commands.team.leave.success.single",
            vec![only.display_name.clone()],
        ),
        _ => TextComponent::translatable_with(
            "commands.team.leave.success.multiple",
            vec![count.into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

fn team_list(exec: &mut Exec<'_>, name: Option<&str>) -> CommandOutcome {
    if let Some(name) = name {
        let (empty, members, count) = {
            let Some(team) = exec.state().scoreboard.board.team(name) else {
                return Err(team_not_found(name));
            };
            (
                team.players.is_empty(),
                team.players.iter().cloned().collect::<Vec<_>>(),
                team.players.len(),
            )
        };
        if empty {
            exec.success(
                TextComponent::translatable(
                    "commands.team.list.members.empty",
                    vec![TextComponent::text(name.to_owned())],
                ),
                false,
            );
        } else {
            exec.success(
                TextComponent::translatable_with(
                    "commands.team.list.members.success",
                    vec![
                        TextComponent::text(name.to_owned()).into(),
                        i32::try_from(count).unwrap_or(i32::MAX).into(),
                        names(members.iter()),
                    ],
                ),
                false,
            );
        }
        return Ok(1.into());
    }
    let teams: Vec<String> = exec
        .state()
        .scoreboard
        .board
        .team_names()
        .map(str::to_owned)
        .collect();
    if teams.is_empty() {
        exec.success(
            TextComponent::translatable("commands.team.list.teams.empty", Vec::new()),
            false,
        );
        return Ok(0.into());
    }
    let count = i32::try_from(teams.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with(
            "commands.team.list.teams.success",
            vec![count.into(), names(teams.iter())],
        ),
        false,
    );
    Ok(count.into())
}

/// The names joined with `, ` as one component.
fn names<'a>(names: impl Iterator<Item = &'a String>) -> TranslationArg {
    let mut joined = TextComponent::default();
    for (index, name) in names.enumerate() {
        if index > 0 {
            joined.extra.push(TextComponent::text(", "));
        }
        joined.extra.push(TextComponent::text(name.clone()));
    }
    joined.into()
}

// --- options --------------------------------------------------------------------------------

fn team_set_color(exec: &mut Exec<'_>, name: &str, color: TeamColor) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.color == color {
            return Err(command_error_key_with(
                "commands.team.option.color.unchanged",
                Vec::new(),
            ));
        }
        team.color = color;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.color.success",
            vec![
                TextComponent::text(name.to_owned()),
                TextComponent::text(color.name()),
            ],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_friendly_fire(exec: &mut Exec<'_>, name: &str, allowed: bool) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.friendly_fire == allowed {
            let key = if allowed {
                "commands.team.option.friendlyfire.alreadyEnabled"
            } else {
                "commands.team.option.friendlyfire.alreadyDisabled"
            };
            return Err(command_error_key_with(key, Vec::new()));
        }
        team.friendly_fire = allowed;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    let key = if allowed {
        "commands.team.option.friendlyfire.enabled"
    } else {
        "commands.team.option.friendlyfire.disabled"
    };
    exec.success(
        TextComponent::translatable(key, vec![TextComponent::text(name.to_owned())]),
        true,
    );
    Ok(1.into())
}

fn team_set_see_friendly_invisibles(
    exec: &mut Exec<'_>,
    name: &str,
    allowed: bool,
) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.see_friendly_invisibles == allowed {
            let key = if allowed {
                "commands.team.option.seeFriendlyInvisibles.alreadyEnabled"
            } else {
                "commands.team.option.seeFriendlyInvisibles.alreadyDisabled"
            };
            return Err(command_error_key_with(key, Vec::new()));
        }
        team.see_friendly_invisibles = allowed;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    let key = if allowed {
        "commands.team.option.seeFriendlyInvisibles.enabled"
    } else {
        "commands.team.option.seeFriendlyInvisibles.disabled"
    };
    exec.success(
        TextComponent::translatable(key, vec![TextComponent::text(name.to_owned())]),
        true,
    );
    Ok(1.into())
}

fn team_set_nametag_visibility(
    exec: &mut Exec<'_>,
    name: &str,
    visibility: Visibility,
) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.nametag_visibility == visibility {
            return Err(command_error_key_with(
                "commands.team.option.nametagVisibility.unchanged",
                Vec::new(),
            ));
        }
        team.nametag_visibility = visibility;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.nametagVisibility.success",
            vec![
                TextComponent::text(name.to_owned()),
                TextComponent::text(visibility.name()),
            ],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_death_message_visibility(
    exec: &mut Exec<'_>,
    name: &str,
    visibility: Visibility,
) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.death_message_visibility == visibility {
            return Err(command_error_key_with(
                "commands.team.option.deathMessageVisibility.unchanged",
                Vec::new(),
            ));
        }
        team.death_message_visibility = visibility;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.deathMessageVisibility.success",
            vec![
                TextComponent::text(name.to_owned()),
                TextComponent::text(visibility.name()),
            ],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_collision_rule(
    exec: &mut Exec<'_>,
    name: &str,
    rule: CollisionRule,
) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.collision_rule == rule {
            return Err(command_error_key_with(
                "commands.team.option.collisionRule.unchanged",
                Vec::new(),
            ));
        }
        team.collision_rule = rule;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.collisionRule.success",
            vec![
                TextComponent::text(name.to_owned()),
                TextComponent::text(rule.name()),
            ],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_prefix(exec: &mut Exec<'_>, name: &str, prefix: TextComponent) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        team.prefix = prefix.clone();
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.prefix.success",
            vec![prefix],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_suffix(exec: &mut Exec<'_>, name: &str, suffix: TextComponent) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        team.suffix = suffix.clone();
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.suffix.success",
            vec![suffix],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_display_name(
    exec: &mut Exec<'_>,
    name: &str,
    display_name: TextComponent,
) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        team.display_name = display_name;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.name.success",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}
