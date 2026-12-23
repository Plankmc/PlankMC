//! `/team ...` (level 2; vanilla `TeamCommand`).
//!
//! Creates and removes teams, moves players between them and changes their options. Every
//! change is sent to all players as the `set_player_team` packet vanilla sends, and the
//! feedback uses vanilla's translation keys.

use plank_brigadier::arguments::{bool_arg, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_game::scoreboard::{CollisionRule, Scoreboard, Team, TeamColor, Visibility};
use plank_protocol::packets::play::TeamMode;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::commands::arguments::{
    ComponentArgument, ParsedComponent, ScoreHolderArgument, ScoreHolderName, TeamArgument,
    TeamColorArgument, score_holder_names, score_holder_suggestions,
};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::scoreboard::{
    format_list, formatted_team_name, team_join, team_leave, team_packet, team_remove,
};

/// A member's feedback display at message time (`ScoreHolder.getFeedbackDisplayName`
/// after the join or leave): an online player's current display name (team-formatted
/// now that the change happened) with the plain-name hover; a name-only holder's literal.
fn feedback_member(exec: &mut Exec<'_>, member: &ScoreHolderName) -> TextComponent {
    use crate::game::commands::arguments::world::CommandWorld as _;
    let state = exec.state();
    match StateWorld::new(state).player_by_name(&member.name) {
        Some(view) => view
            .display_name
            .clone()
            .hover(plank_types::text::HoverEvent::ShowText(Box::new(
                TextComponent::text(member.name.clone()),
            ))),
        None => member.display.clone(),
    }
}

/// The source's own holder (`TeamCommand`'s `getEntityOrException` for a memberless join):
/// the executing player, or the executing entity by its UUID string; a source without an
/// entity (the console) fails with `permissions.requires.entity`.
fn source_holder(
    exec: &mut Exec<'_>,
) -> Result<ScoreHolderName, plank_brigadier::CommandSyntaxError> {
    use crate::game::commands::arguments::world::CommandWorld as _;
    let source = exec.source().clone();
    let state = exec.state();
    if let Some(connection) = source.entity
        && let Some(player) = StateWorld::new(state).player(connection)
    {
        return Ok(ScoreHolderName::from(&player));
    }
    if let Some(id) = source.store_entity
        && let Some(entity) = state
            .command_entities()
            .into_iter()
            .find(|entity| entity.id == id)
    {
        return Ok(ScoreHolderName::from(&entity));
    }
    Err(command_error_key_with(
        "permissions.requires.entity",
        Vec::new(),
    ))
}

/// The formatted display name of team `name` (`PlayerTeam.getFormattedDisplayName`),
/// as every success message shows it.
fn team_display(exec: &Exec<'_>, name: &str) -> TextComponent {
    display_team(&exec.state_ref().scoreboard.board, name)
}

/// [`team_display`] on a board: the formatted display name, or the plain name when the
/// team is gone. The official command path shows the `team.notFound` argument error
/// before any message, so a missing team has no formatted name; its null-team path
/// (`PlayerTeam.formatNameForTeam`) leaves the name unchanged.
fn display_team(board: &Scoreboard, name: &str) -> TextComponent {
    board
        .team(name)
        .map_or_else(|| TextComponent::text(name.to_owned()), formatted_team_name)
}

/// The members of `members` (`ScoreHolderArgument.getNames` with the tracked wildcard).
fn members_of(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<ScoreHolderName>, plank_brigadier::CommandSyntaxError> {
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    score_holder_names(
        context,
        &source,
        &StateWorld::new(state),
        &entities,
        "members",
        true,
    )
}

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let add = literal("add").then(
        argument("team", word())
            .runs(registry, |context, exec| {
                let name = context.argument::<String>("team")?.clone();
                team_add_with(exec, &name, None)
            })
            .then(
                argument("displayName", ComponentArgument).runs(registry, |context, exec| {
                    let name = context.argument::<String>("team")?.clone();
                    let display = resolve(context, exec, "displayName")?;
                    team_add_with(exec, &name, Some(display))
                }),
            ),
    );
    let remove = literal("remove").then(argument("team", TeamArgument).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            team_remove_command(exec, &name)
        },
    ));
    let empty = literal("empty").then(argument("team", TeamArgument).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            team_empty(exec, &name)
        },
    ));
    let join = literal("join").then(
        argument("team", TeamArgument)
            .runs(registry, |context, exec| {
                let name = context.argument::<String>("team")?.clone();
                let member = source_holder(exec)?;
                team_join_command(exec, &name, &[member])
            })
            .then(
                argument("members", ScoreHolderArgument::multiple())
                    .suggests_shared(score_holder_suggestions())
                    .runs(registry, |context, exec| {
                        let name = context.argument::<String>("team")?.clone();
                        let members = members_of(context, exec)?;
                        team_join_command(exec, &name, &members)
                    }),
            ),
    );
    let leave = literal("leave").then(
        argument("members", ScoreHolderArgument::multiple())
            .suggests_shared(score_holder_suggestions())
            .runs(registry, |context, exec| {
                let members = members_of(context, exec)?;
                team_leave_command(exec, &members)
            }),
    );
    let modify = {
        let mut team_node = argument("team", TeamArgument);
        for option in modify_options(registry) {
            team_node = team_node.then(option);
        }
        literal("modify").then(team_node)
    };
    let list = literal("list")
        .runs(registry, |_, exec| team_list(exec, None))
        .then(
            argument("team", TeamArgument).runs(registry, |context, exec| {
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

fn modify_options(registry: &mut CommandRegistry) -> Vec<Builder> {
    let color = literal("color")
        .then(
            argument("value", TeamColorArgument).runs(registry, |context, exec| {
                let name = context.argument::<String>("team")?.clone();
                let color = *context.argument::<TeamColor>("value")?;
                team_set_color(exec, &name, color)
            }),
        )
        .then(literal("reset").runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            team_set_color_reset(exec, &name)
        }));
    let friendly_fire = literal("friendlyFire").then(argument("allowed", bool_arg()).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let allowed = *context.argument::<bool>("allowed")?;
            team_set_friendly_fire(exec, &name, allowed)
        },
    ));
    let see_friendly_invisibles = literal("seeFriendlyInvisibles").then(
        argument("allowed", bool_arg()).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let allowed = *context.argument::<bool>("allowed")?;
            team_set_see_friendly_invisibles(exec, &name, allowed)
        }),
    );
    let mut nametag_visibility = literal("nametagVisibility");
    for branch in visibility_branches(registry, team_set_nametag_visibility) {
        nametag_visibility = nametag_visibility.then(branch);
    }
    let mut death_message_visibility = literal("deathMessageVisibility");
    for branch in visibility_branches(registry, team_set_death_message_visibility) {
        death_message_visibility = death_message_visibility.then(branch);
    }
    let mut collision_rule = literal("collisionRule");
    for branch in collision_branches(registry) {
        collision_rule = collision_rule.then(branch);
    }
    let prefix = literal("prefix").then(argument("prefix", ComponentArgument).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let prefix = resolve(context, exec, "prefix")?;
            team_set_prefix(exec, &name, prefix)
        },
    ));
    let suffix = literal("suffix").then(argument("suffix", ComponentArgument).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let suffix = resolve(context, exec, "suffix")?;
            team_set_suffix(exec, &name, suffix)
        },
    ));
    let display_name = literal("displayName").then(
        argument("displayName", ComponentArgument).runs(registry, |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            let display = resolve(context, exec, "displayName")?;
            team_set_display_name(exec, &name, display)
        }),
    );
    vec![
        color,
        friendly_fire,
        see_friendly_invisibles,
        nametag_visibility,
        death_message_visibility,
        collision_rule,
        prefix,
        suffix,
        display_name,
    ]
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
        vec![TranslationArg::Component(TextComponent::text(
            name.to_owned(),
        ))],
    )
}

fn team_add_with(
    exec: &mut Exec<'_>,
    name: &str,
    display_name: Option<TextComponent>,
) -> CommandOutcome {
    if exec.state().scoreboard.board.team(name).is_some() {
        return Err(command_error_key_with(
            "commands.team.add.duplicate",
            Vec::new(),
        ));
    }
    let mut team = Team::new(name);
    if let Some(display_name) = display_name {
        team.display_name = display_name;
    }
    exec.state().scoreboard_change().add_team(team.clone());
    exec.state()
        .broadcast_scoreboard(&team_packet(&team, TeamMode::Add));
    exec.success(
        TextComponent::translatable("commands.team.add.success", vec![team_display(exec, name)]),
        true,
    );
    Ok(1.into())
}

fn team_remove_command(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    let display = team_display(exec, name);
    let members: Vec<String> = exec
        .state()
        .scoreboard
        .board
        .team(name)
        .map_or_else(Vec::new, |team| team.players.iter().cloned().collect());
    if exec.state().scoreboard_change().remove_team(name).is_none() {
        return Err(team_not_found(name));
    }
    exec.state().broadcast_scoreboard(&team_remove(name));
    for member in &members {
        exec.state().refresh_waypoint_for_name(member);
    }
    exec.success(
        TextComponent::translatable("commands.team.remove.success", vec![display]),
        true,
    );
    Ok(1.into())
}

fn team_empty(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    let Some(team) = exec.state().scoreboard.board.team(name) else {
        return Err(team_not_found(name));
    };
    if team.players.is_empty() {
        return Err(command_error_key_with(
            "commands.team.empty.unchanged",
            Vec::new(),
        ));
    }
    let removed: Vec<String> = team.players.iter().cloned().collect();
    // Official empties through `Scoreboard.removePlayerFromTeam(member, team)` once per
    // member: the server's team member list drops it and every client gets that member's
    // team-leave packet, then the member's waypoint is updated.
    for member in &removed {
        exec.state().scoreboard_change().leave_team(member, name);
        exec.state()
            .broadcast_scoreboard(&team_leave(name, std::slice::from_ref(member)));
        exec.state().refresh_waypoint_for_name(member);
    }
    let count = i32::try_from(removed.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with(
            "commands.team.empty.success",
            vec![count.into(), team_display(exec, name).into()],
        ),
        true,
    );
    Ok(count.into())
}

fn team_join_command(
    exec: &mut Exec<'_>,
    name: &str,
    members: &[ScoreHolderName],
) -> CommandOutcome {
    if exec.state().scoreboard.board.team(name).is_none() {
        return Err(team_not_found(name));
    }
    let names: Vec<String> = members.iter().map(|member| member.name.clone()).collect();
    let mut tracker: ResponseTracker<ScoreHolderName> = ResponseTracker::new();
    for member in members {
        let previous = exec
            .state()
            .scoreboard_change()
            .join_team(&member.name, name);
        // `Scoreboard.addPlayerToTeam` returns whether the player was new to the
        // team: joining the team it is already on changes nothing.
        tracker.track_changed(member.clone(), previous.as_deref() != Some(name));
    }
    exec.state().broadcast_scoreboard(&team_join(name, &names));
    for member in &names {
        exec.state().refresh_waypoint_for_name(member);
    }
    let message = if let Some(only) = tracker.only_changed() {
        TextComponent::translatable(
            "commands.team.join.success.single",
            vec![feedback_member(exec, only), team_display(exec, name)],
        )
    } else {
        TextComponent::translatable_with(
            "commands.team.join.success.multiple",
            vec![
                i32::try_from(tracker.changed()).unwrap_or(i32::MAX).into(),
                team_display(exec, name).into(),
            ],
        )
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn team_leave_command(exec: &mut Exec<'_>, members: &[ScoreHolderName]) -> CommandOutcome {
    let mut by_team: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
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
        exec.state().broadcast_scoreboard(&team_leave(team, names));
        for member in names {
            exec.state().refresh_waypoint_for_name(member);
        }
    }
    // Only the members that were on a team are tracked as changed; when none
    // changed, the multiple form prints 0 (there is no zero failure).
    let mut tracker: ResponseTracker<ScoreHolderName> = ResponseTracker::new();
    for member in members {
        let changed = by_team
            .values()
            .any(|names| names.iter().any(|name| name == &member.name));
        tracker.track_changed(member.clone(), changed);
    }
    let message = if let Some(only) = tracker.only_changed() {
        TextComponent::translatable(
            "commands.team.leave.success.single",
            vec![feedback_member(exec, only)],
        )
    } else {
        TextComponent::translatable_with(
            "commands.team.leave.success.multiple",
            vec![i32::try_from(tracker.changed()).unwrap_or(i32::MAX).into()],
        )
    };
    exec.success(message, true);
    Ok(tracker.total().into())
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
                    vec![team_display(exec, name)],
                ),
                false,
            );
        } else {
            exec.success(
                TextComponent::translatable_with(
                    "commands.team.list.members.success",
                    vec![
                        team_display(exec, name).into(),
                        i32::try_from(count).unwrap_or(i32::MAX).into(),
                        member_list(&members).into(),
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
    let displays: Vec<TextComponent> = {
        let board = &exec.state().scoreboard.board;
        teams
            .iter()
            .filter_map(|name| board.team(name))
            .map(formatted_team_name)
            .collect()
    };
    exec.success(
        TextComponent::translatable_with(
            "commands.team.list.teams.success",
            vec![count.into(), format_list(displays).into()],
        ),
        false,
    );
    Ok(count.into())
}

/// `ComponentUtils.formatList(Collection<String>)`: the names sorted, each green,
/// joined with the gray separator (a single name is the green literal itself).
fn member_list(members: &[String]) -> TextComponent {
    use plank_types::text::{NamedColor, TextColor};
    let mut members = members.to_vec();
    members.sort();
    let names: Vec<TextComponent> = members
        .into_iter()
        .map(|name| TextComponent::text(name).color(TextColor::Named(NamedColor::Green)))
        .collect();
    format_list(names)
}

// --- options --------------------------------------------------------------------------------

fn team_set_color(exec: &mut Exec<'_>, name: &str, color: TeamColor) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.color == Some(color) {
            return Err(command_error_key_with(
                "commands.team.option.color.unchanged",
                Vec::new(),
            ));
        }
        team.color = Some(color);
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.color.success",
            vec![team_display(exec, name), TextComponent::text(color.name())],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_color_reset(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    let packet = {
        let Some(team) = exec.state().scoreboard_change().team_mut(name) else {
            return Err(team_not_found(name));
        };
        if team.color.is_none() {
            return Err(command_error_key_with(
                "commands.team.option.color.unchanged",
                Vec::new(),
            ));
        }
        team.color = None;
        team_packet(team, TeamMode::Change)
    };
    exec.state().broadcast_scoreboard(&packet);
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.color.clear.success",
            vec![team_display(exec, name)],
        ),
        true,
    );
    Ok(1.into())
}

/// The four `Visibility` literals of `nametagVisibility` / `deathMessageVisibility`.
fn visibility_branches(
    registry: &mut CommandRegistry,
    set: fn(&mut Exec<'_>, &str, Visibility) -> CommandOutcome,
) -> Vec<Builder> {
    let mut branches = vec![literal("never").runs(registry, move |context, exec| {
        let name = context.argument::<String>("team")?.clone();
        set(exec, &name, Visibility::Never)
    })];
    for (literal_name, visibility) in [
        ("hideForOtherTeams", Visibility::HideForOtherTeams),
        ("hideForOwnTeam", Visibility::HideForOwnTeam),
        ("always", Visibility::Always),
    ] {
        branches.push(literal(literal_name).runs(registry, move |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            set(exec, &name, visibility)
        }));
    }
    branches
}

/// The four `CollisionRule` literals of `collisionRule`.
fn collision_branches(registry: &mut CommandRegistry) -> Vec<Builder> {
    let mut branches = vec![literal("always").runs(registry, |context, exec| {
        let name = context.argument::<String>("team")?.clone();
        team_set_collision_rule(exec, &name, CollisionRule::Always)
    })];
    for (literal_name, rule) in [
        ("never", CollisionRule::Never),
        ("pushOtherTeams", CollisionRule::PushOtherTeams),
        ("pushOwnTeam", CollisionRule::PushOwnTeam),
    ] {
        branches.push(literal(literal_name).runs(registry, move |context, exec| {
            let name = context.argument::<String>("team")?.clone();
            team_set_collision_rule(exec, &name, rule)
        }));
    }
    branches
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
    exec.state().refresh_team_waypoints(name);
    let key = if allowed {
        "commands.team.option.friendlyfire.enabled"
    } else {
        "commands.team.option.friendlyfire.disabled"
    };
    exec.success(
        TextComponent::translatable(key, vec![team_display(exec, name)]),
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
    exec.state().refresh_team_waypoints(name);
    let key = if allowed {
        "commands.team.option.seeFriendlyInvisibles.enabled"
    } else {
        "commands.team.option.seeFriendlyInvisibles.disabled"
    };
    exec.success(
        TextComponent::translatable(key, vec![team_display(exec, name)]),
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
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.nametagVisibility.success",
            vec![
                team_display(exec, name),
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
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.deathMessageVisibility.success",
            vec![
                team_display(exec, name),
                TextComponent::text(visibility.name()),
            ],
        ),
        true,
    );
    Ok(1.into())
}

fn team_set_collision_rule(exec: &mut Exec<'_>, name: &str, rule: CollisionRule) -> CommandOutcome {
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
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.collisionRule.success",
            vec![team_display(exec, name), TextComponent::text(rule.name())],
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
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable("commands.team.option.prefix.success", vec![prefix]),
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
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable("commands.team.option.suffix.success", vec![suffix]),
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
    exec.state().refresh_team_waypoints(name);
    exec.success(
        TextComponent::translatable(
            "commands.team.option.name.success",
            vec![team_display(exec, name)],
        ),
        true,
    );
    Ok(1.into())
}

#[cfg(test)]
mod tests {
    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{Server, args, key};
    use plank_protocol::packets::play::SetPlayerTeam;

    /// The team packets `recorder` saw, decoded.
    fn team_packets(recorder: &crate::game::tests::Recorder) -> Vec<SetPlayerTeam> {
        use plank_protocol::Decode;
        use plank_protocol::ids::play::clientbound as cb;
        use plank_protocol::types::VarInt;

        recorder
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                plank_ports::Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == cb::SET_PLAYER_TEAM)
                        .then(|| SetPlayerTeam::decode(&mut body).ok())
                        .flatten()
                }
                _ => None,
            })
            .collect()
    }

    /// Death, join and quit lines show the team's prefix, suffix and colour
    /// (`Player.getDisplayName`); a kicked player's quit line has the plain name (Paper).
    #[test]
    fn death_join_and_quit_lines_show_the_team_format() {
        use plank_protocol::packets::play::SystemChat;
        use plank_types::TextComponent;
        use plank_types::text::{Content, NamedColor, TextColor, TranslationArg};

        use super::super::kill::tests::{clear, decoded};
        use super::super::setblock::test_support::join;

        /// The arguments of the only `key` line in `recorder`, which is then cleared.
        fn line(recorder: &crate::game::tests::Recorder, key: &str) -> Vec<TextComponent> {
            let mut lines: Vec<Vec<TextComponent>> = decoded::<SystemChat>(recorder)
                .into_iter()
                .filter_map(|chat| match chat.content.content {
                    Content::Translatable { key: k, args, .. } if k == key => Some(
                        args.iter()
                            .filter_map(TranslationArg::as_component)
                            .cloned()
                            .collect(),
                    ),
                    _ => None,
                })
                .collect();
            clear(recorder);
            assert_eq!(lines.len(), 1, "{key}: {lines:?}");
            lines.remove(0)
        }

        /// Whether `name` is the team's format around `inner`, red.
        fn formatted(name: &TextComponent, inner: &Content) {
            assert_eq!(name.content, Content::Text(String::new()), "{name:?}");
            assert_eq!(name.style.color, Some(TextColor::Named(NamedColor::Red)));
            assert_eq!(name.extra.len(), 3, "{name:?}");
            assert_eq!(name.extra[0], TextComponent::text("[R] "));
            assert_eq!(&name.extra[1].content, inner);
            assert_eq!(name.extra[2], TextComponent::text(" *"));
            assert!(name.style.insertion.is_some() && name.style.hover_event.is_some());
        }

        let (mut server, _bravo) = two();
        for command in [
            "team add red",
            "team modify red color red",
            "team modify red prefix \"[R] \"",
            "team modify red suffix \" *\"",
            "team join red Alex",
            "team join red Charlie",
            "summon minecraft:zombie 2 -60 2 {NoAI:1b}",
            "team join red @e[type=minecraft:zombie]",
        ] {
            server.run(command);
        }
        clear(&server.alex);
        let charlie = Content::Text("Charlie".to_owned());

        join(
            &mut server.state,
            &server.storage,
            &server.channel,
            3,
            "Charlie",
        );
        formatted(
            &line(&server.alex, "multiplayer.player.joined")[0],
            &charlie,
        );

        server.state.handle(
            crate::game::Inbound::Leave { connection: 3 },
            std::time::Instant::now(),
        );
        formatted(&line(&server.alex, "multiplayer.player.left")[0], &charlie);

        join(
            &mut server.state,
            &server.storage,
            &server.channel,
            4,
            "Charlie",
        );
        clear(&server.alex);
        server.run("kick Charlie");
        server.state.tick(std::time::Instant::now());
        let kicked = line(&server.alex, "multiplayer.player.left");
        assert_eq!(kicked, [TextComponent::text("Charlie")]);

        server.run("damage Alex 100 minecraft:mob_attack by @e[type=minecraft:zombie,limit=1]");
        let death = line(&server.alex, "death.attack.mob");
        formatted(&death[0], &Content::Text("Alex".to_owned()));
        formatted(
            &death[1],
            &Content::Translatable {
                key: "entity.minecraft.zombie".to_owned(),
                args: Vec::new(),
                fallback: None,
            },
        );
    }

    /// The join line comes from Paper's join event, so its name holds no empty part for a
    /// prefix or suffix the team does not have; a styled empty one stays. `/list` sends no
    /// event and keeps the empty parts (`PlayerTeam.formatNameForTeam`).
    #[test]
    fn event_lines_drop_only_the_altogether_empty_team_parts() {
        use plank_protocol::packets::play::SystemChat;
        use plank_types::TextComponent;
        use plank_types::text::{Content, NamedColor, TextColor, TranslationArg};

        use super::super::kill::tests::{clear, decoded};
        use super::super::setblock::test_support::join;

        let styled_empty = TextComponent::text("").color(TextColor::Named(NamedColor::Red));
        let name = || TextComponent::text("Charlie");
        let text = TextComponent::text;
        let cases: [(&str, &str, &str, Vec<TextComponent>); 5] = [
            ("\"\"", "\"\"", "reset", vec![name()]),
            ("\"\"", "\"\"", "blue", vec![name()]),
            ("\"[P] \"", "\"\"", "reset", vec![text("[P] "), name()]),
            ("\"\"", "\" *\"", "blue", vec![name(), text(" *")]),
            (
                "{text:\"\",color:\"red\"}",
                "\" *\"",
                "reset",
                vec![styled_empty, name(), text(" *")],
            ),
        ];

        let (mut server, _bravo) = two();
        server.run("team add red");
        server.run("team join red Charlie");
        for (connection, (prefix, suffix, color, expected)) in (3..).zip(cases) {
            server.run(&format!("team modify red prefix {prefix}"));
            server.run(&format!("team modify red suffix {suffix}"));
            server.run(&format!("team modify red color {color}"));
            clear(&server.alex);
            join(
                &mut server.state,
                &server.storage,
                &server.channel,
                connection,
                "Charlie",
            );
            let names: Vec<TextComponent> = decoded::<SystemChat>(&server.alex)
                .into_iter()
                .filter_map(|chat| match chat.content.content {
                    Content::Translatable { key, args, .. }
                        if key == "multiplayer.player.joined" =>
                    {
                        args.first().and_then(TranslationArg::as_component).cloned()
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(names.len(), 1);
            assert_eq!(names[0].extra, expected, "{prefix} {suffix} {color}");
            server.state.handle(
                crate::game::Inbound::Leave { connection },
                std::time::Instant::now(),
            );
        }
    }

    /// A line a plugin hook replaced is handed back through the same event, so it loses its
    /// empty parts too.
    #[test]
    fn lines_replaced_by_a_hook_drop_the_empty_parts() {
        use std::sync::Arc;

        use plank_game::hooks::recording::{Answer, RecordingHooks};
        use plank_game::hooks::{DeathChange, HookId};
        use plank_protocol::packets::play::SystemChat;
        use plank_types::TextComponent;

        use super::super::kill::tests::{clear, decoded};
        use super::super::setblock::test_support::join;

        let line = |text: &str| {
            TextComponent::text(text)
                .append(TextComponent::text(""))
                .append(TextComponent::text("!"))
        };
        let expected = |text: &str| TextComponent::text(text).append(TextComponent::text("!"));
        let seen = |server: &super::super::setblock::test_support::Server| {
            let lines: Vec<TextComponent> = decoded::<SystemChat>(&server.alex)
                .into_iter()
                .map(|chat| chat.content)
                .collect();
            clear(&server.alex);
            lines
        };

        let (mut server, _bravo) = two();
        let hooks = Arc::new(RecordingHooks::new());
        server.state.ports.hooks = hooks.clone();
        server.state.block_changes.context.hooks = hooks.clone();
        hooks.answer(HookId::Join, Answer::Message(Some(line("in"))));
        hooks.answer(HookId::Quit, Answer::Message(Some(line("out"))));
        hooks.answer(
            HookId::Death,
            Answer::Death(DeathChange {
                message: Some(line("dead")),
                keep_inventory: false,
                experience: 0,
            }),
        );
        clear(&server.alex);
        join(
            &mut server.state,
            &server.storage,
            &server.channel,
            3,
            "Charlie",
        );
        assert_eq!(seen(&server), [expected("in")]);
        server.state.handle(
            crate::game::Inbound::Leave { connection: 3 },
            std::time::Instant::now(),
        );
        assert_eq!(seen(&server), [expected("out")]);
        server.run("kill Bravo");
        assert!(seen(&server).contains(&expected("dead")));
    }

    /// `/random roll` announces with a system message, not through an event: the source's
    /// name keeps the team's empty parts.
    #[test]
    fn a_random_roll_keeps_the_empty_team_parts() {
        use plank_protocol::packets::play::SystemChat;
        use plank_types::text::{Content, TranslationArg};

        use super::super::kill::tests::{clear, decoded};

        let (mut server, _bravo) = two();
        server.run("team add red");
        server.run("team join red Alex");
        clear(&server.alex);
        server.run("execute as Alex run random roll 1..6");
        let parts = decoded::<SystemChat>(&server.alex)
            .into_iter()
            .find_map(|chat| match chat.content.content {
                Content::Translatable { key, args, .. } if key == "commands.random.roll" => args
                    .first()
                    .and_then(TranslationArg::as_component)
                    .map(|name| name.extra.len()),
                _ => None,
            });
        assert_eq!(parts, Some(3));
    }

    /// `/team empty` removes every member through the scoreboard, so each member gets its
    /// own team-leave packet (`ServerScoreboard.removePlayerFromTeam`), in both versions.
    #[test]
    fn emptying_a_team_sends_each_members_removal() {
        use plank_protocol::packets::play::TeamMode;

        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                server.run("team add red");
                server.run("team join red Alex");
                server.run("team join red Bravo");
                server.alex.0.lock().unwrap().clear();
                server.run("team empty red");
                let packets = team_packets(&server.alex);
                assert_eq!(packets.len(), 2, "{version}: {packets:?}");
                let mut removed: Vec<String> = Vec::new();
                for packet in packets {
                    assert_eq!(packet.mode, TeamMode::Leave, "{version}");
                    assert_eq!(packet.team, "red", "{version}");
                    removed.extend(packet.players.unwrap_or_default());
                }
                removed.sort();
                assert_eq!(removed, ["Alex", "Bravo"], "{version}");
                // The server's team is empty, so a second empty is unchanged.
                server.alex.0.lock().unwrap().clear();
                server.run("team empty red");
                assert_eq!(server.only_key(), "commands.team.empty.unchanged");
            });
        }
    }

    /// `team leave` tracks only the members that were on a team: with Alex in the
    /// team and Bravo out, leaving @a names Alex and returns 1; leaving again (nobody
    /// changed) is the multiple form with 0 and returns 0 — in both versions.
    #[test]
    fn leave_counts_only_members() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                let stored = |server: &Server| {
                    server
                        .state
                        .scoreboard
                        .board
                        .score("res", "#res")
                        .map(|score| score.value)
                };
                server.run("scoreboard objectives add res dummy");
                server.run("team add red");
                server.run("team join red Alex");
                server.chats();
                server.run("execute store result score #res res run team leave @a");
                assert_eq!(stored(&server), Some(1), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.leave.success.single",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0]), ["Alex"], "{version}");
                server.run("execute store result score #res res run team leave @a");
                assert_eq!(stored(&server), Some(0), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.leave.success.multiple",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0]), ["0"], "{version}");
            });
        }
    }

    /// Argument `index` of a translatable message, as a component.
    fn component_arg(
        component: &plank_types::TextComponent,
        index: usize,
    ) -> plank_types::TextComponent {
        use plank_types::text::{Content, TranslationArg};
        let Content::Translatable { args, .. } = &component.content else {
            panic!("not a translatable message: {component:?}");
        };
        match &args[index] {
            TranslationArg::Component(inner) => inner.clone(),
            other => panic!("argument {index} is not a component: {other:?}"),
        }
    }

    /// Asserts that `formatted` is a formatted team name
    /// (`PlayerTeam.getFormattedDisplayName`): `display` in square brackets with the
    /// team name as `show_text` hover and insertion.
    fn assert_team_display(
        formatted: &plank_types::TextComponent,
        display: &str,
        id: &str,
        version: plank_data::GameVersion,
    ) {
        use plank_types::text::{Content, HoverEvent, TranslationArg};
        let Content::Translatable { key, args, .. } = &formatted.content else {
            panic!("{version}: not a bracketed team: {formatted:?}");
        };
        assert_eq!(key, "chat.square_brackets", "{version}");
        match &args[0] {
            TranslationArg::Component(inner) => {
                assert_eq!(inner.to_plain_string(), display, "{version}");
                match &inner.style.hover_event {
                    Some(HoverEvent::ShowText(text)) => {
                        assert_eq!(text.to_plain_string(), id, "{version}");
                    }
                    other => panic!("{version}: team hover is {other:?}, not show_text"),
                }
                assert_eq!(inner.style.insertion.as_deref(), Some(id), "{version}");
            }
            other => panic!("{version}: the team name is not a component: {other:?}"),
        }
    }

    /// The team messages print display names, never the bare id: a colour reset uses
    /// the clear key with the formatted name, the member list is the sorted green
    /// names and the team list the formatted team names, in both versions.
    #[test]
    fn team_messages_show_display_names() {
        use plank_types::text::{NamedColor, TextColor};
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                server.run("team add red");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.team.add.success", "{version}");
                assert_team_display(&component_arg(&chats[0], 0), "red", "red", version);
                // A colour reset prints the clear message with the formatted name.
                server.run("team modify red color red");
                server.chats();
                server.run("team modify red color reset");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.option.color.clear.success",
                    "{version}"
                );
                assert_team_display(&component_arg(&chats[0], 0), "red", "red", version);
                // The member list is the sorted names, each green.
                server.run("team join red Bravo");
                server.run("team join red Alex");
                server.chats();
                server.run("team list red");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.list.members.success",
                    "{version}"
                );
                let list = component_arg(&chats[0], 2);
                assert_eq!(list.extra.len(), 3, "{version}: {list:?}");
                assert_eq!(list.extra[0].to_plain_string(), "Alex", "{version}");
                assert_eq!(
                    list.extra[0].style.color,
                    Some(TextColor::Named(NamedColor::Green)),
                    "{version}"
                );
                assert_eq!(list.extra[1].to_plain_string(), ", ", "{version}");
                assert_eq!(
                    list.extra[1].style.color,
                    Some(TextColor::Named(NamedColor::Gray)),
                    "{version}"
                );
                assert_eq!(list.extra[2].to_plain_string(), "Bravo", "{version}");
                // The team list holds the formatted team names.
                server.run("team add blue");
                server.chats();
                server.run("team list");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.list.teams.success",
                    "{version}"
                );
                let list = component_arg(&chats[0], 1);
                assert_eq!(list.extra.len(), 3, "{version}: {list:?}");
                assert_team_display(&list.extra[0], "blue", "blue", version);
                assert_team_display(&list.extra[2], "red", "red", version);
            });
        }
    }

    /// A removed team's display is the plain name, not a recursion: the official
    /// command path shows the `team.notFound` argument error and never formats a
    /// missing team.
    #[test]
    fn removed_team_display_is_the_plain_name() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                server.run("team add red");
                server.chats();
                server.run("team remove red");
                server.chats();
                assert_eq!(
                    super::display_team(&server.state.scoreboard.board, "red"),
                    plank_types::TextComponent::text("red"),
                    "{version}"
                );
                // An existing team keeps its bracketed formatted name.
                server.run("team add red");
                server.chats();
                let formatted = super::display_team(&server.state.scoreboard.board, "red");
                assert!(
                    matches!(
                        &formatted.content,
                        plank_types::text::Content::Translatable { key, .. }
                            if key == "chat.square_brackets"
                    ),
                    "{version}: {formatted:?}"
                );
            });
        }
    }

    /// `/team join` counts and prints only the members that changed
    /// (`TeamCommand.joinTeam` tracks `Scoreboard.addPlayerToTeam`): joining the team a
    /// player is already on prints the multiple form with 0 and returns 0, and one
    /// changed member among several prints the single form naming it, in both versions.
    #[test]
    fn join_counts_only_changed_members() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                let stored = |server: &Server| {
                    server
                        .state
                        .scoreboard
                        .board
                        .score("res", "#res")
                        .map(|score| score.value)
                };
                server.run("scoreboard objectives add res dummy");
                server.run("team add red");
                server.chats();
                // The first join changes Alex: the single form, result 1.
                server.run("execute store result score #res res run team join red Alex");
                assert_eq!(stored(&server), Some(1), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.join.success.single",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0])[0], "Alex", "{version}");
                assert_team_display(&component_arg(&chats[0], 1), "red", "red", version);
                // The same join changes nothing: the multiple form with 0.
                server.run("execute store result score #res res run team join red Alex");
                assert_eq!(stored(&server), Some(0), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.join.success.multiple",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0])[0], "0", "{version}");
                // One changed member among two prints the single form naming it.
                server.run("execute store result score #res res run team join red @a");
                assert_eq!(stored(&server), Some(1), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.join.success.single",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0])[0], "Bravo", "{version}");
                // Nothing changes any more.
                server.run("execute store result score #res res run team join red @a");
                assert_eq!(stored(&server), Some(0), "{version}");
                // Moving a member to another team changes it again.
                server.run("team add blue");
                server.chats();
                server.run("execute store result score #res res run team join blue Alex");
                assert_eq!(stored(&server), Some(1), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.team.join.success.single",
                    "{version}: {chats:?}"
                );
            });
        }
    }
}
