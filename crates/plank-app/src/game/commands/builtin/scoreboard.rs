//! `/scoreboard (objectives|players) ...` (level 2; vanilla `ScoreboardCommand`).
//!
//! Objectives live in the board and are shown by display slots; scores belong to a holder
//! (here: a player name) and an objective. Every change is broadcast as the packet vanilla
//! sends, and the feedback uses vanilla's translation keys. Only `dummy` and `trigger`
//! objectives are writable; the read-only criteria wait for their statistic readers.

use plank_brigadier::arguments::{integer, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_game::scoreboard::{
    DisplaySlot, NumberFormat, Objective, RenderType,
};
use plank_protocol::packets::play::{ResetScore, SetDisplayObjective, SetScore};
use plank_protocol::types::VarInt;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common::players;
use crate::game::ServerState;
use crate::game::commands::arguments::{
    ComponentArgument, EntityArgument, ParsedComponent, StyleArgument,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::scoreboard::{
    set_objective_add, set_objective_change, set_objective_remove,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let objectives = objectives(registry);
    let players = players_tree(registry);
    registry.register(
        literal("scoreboard")
            .requires(Requirement::Level(LEVEL))
            .then(objectives)
            .then(players),
    );
}

// =============================================================================================
// objectives
// =============================================================================================

fn objectives(registry: &mut CommandRegistry) -> plank_brigadier::ArgumentBuilder<crate::game::commands::CommandSource> {
    let add = argument("objective", word()).then(
        argument("criteria", word())
            .runs(registry, |context, exec| {
                let name = context.argument::<String>("objective")?.clone();
                let criteria = context.argument::<String>("criteria")?.clone();
                objective_add(exec, &name, &criteria, TextComponent::text(name.clone()))
            })
            .then(argument("displayName", ComponentArgument).runs(
                registry,
                |context, exec| {
                    let name = context.argument::<String>("objective")?.clone();
                    let criteria = context.argument::<String>("criteria")?.clone();
                    let display = context.argument::<ParsedComponent>("displayName")?.clone();
                    let source = exec.source().clone();
                    let resolved = display.resolve(&source, &StateWorld::new(exec.state()))?;
                    objective_add(exec, &name, &criteria, resolved)
                },
            )),
    );

    let remove = argument("objective", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        objective_remove(exec, &name)
    });

    let displayname = argument("displayName", ComponentArgument).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        let display = context.argument::<ParsedComponent>("displayName")?.clone();
        let source = exec.source().clone();
        let resolved = display.resolve(&source, &StateWorld::new(exec.state()))?;
        objective_set_display_name(exec, &name, resolved)
    });
    let rendertype = argument("renderType", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        let kind = context.argument::<String>("renderType")?.clone();
        let Some(render_type) = RenderType::parse(&kind) else {
            return Err(command_error_key_with(
                "argument.render_type.invalid",
                vec![TranslationArg::Component(TextComponent::text(kind))],
            ));
        };
        objective_set_render_type(exec, &name, render_type)
    });
    let numberformat = numberformat(registry);
    let modify = literal("modify")
        .then(argument("objective", word()).then(displayname).then(rendertype).then(numberformat));

    let setdisplay = literal("setdisplay").then(
        argument("slot", word())
            .runs(registry, |context, exec| {
                let slot = context.argument::<String>("slot")?.clone();
                display_set(exec, &slot, None)
            })
            .then(argument("objective", word()).runs(registry, |context, exec| {
                let slot = context.argument::<String>("slot")?.clone();
                let objective = context.argument::<String>("objective")?.clone();
                display_set(exec, &slot, Some(&objective))
            })),
    );

    let list = literal("list").runs(registry, |_, exec| objective_list(exec));

    literal("objectives")
        .then(literal("add").then(add))
        .then(literal("remove").then(remove))
        .then(literal("modify").then(modify))
        .then(literal("setdisplay").then(setdisplay))
        .then(literal("list").then(list))
}

fn numberformat(registry: &mut CommandRegistry) -> plank_brigadier::ArgumentBuilder<crate::game::commands::CommandSource> {
    let blank = literal("blank").runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        objective_set_number_format(exec, &name, NumberFormat::Blank)
    });
    let fixed = argument("format", ComponentArgument).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        let format = context.argument::<ParsedComponent>("format")?.clone();
        let source = exec.source().clone();
        let resolved = format.resolve(&source, &StateWorld::new(exec.state()))?;
        objective_set_number_format(exec, &name, NumberFormat::Fixed(resolved))
    });
    let styled = argument("style", StyleArgument).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        let style = context
            .argument::<plank_types::text::Style>("style")?
            .clone();
        objective_set_number_format(exec, &name, NumberFormat::Styled(style))
    });
    literal("numberformat")
        .then(blank)
        .then(literal("fixed").then(fixed))
        .then(literal("styled").then(styled))
}

fn objective_add(
    exec: &mut Exec<'_>,
    name: &str,
    criteria: &str,
    display_name: TextComponent,
) -> CommandOutcome {
    if !exec.state().scoreboard.criteria.contains(criteria) {
        return Err(command_error_key_with(
            "argument.criteria.invalid",
            vec![TranslationArg::Component(TextComponent::text(criteria))],
        ));
    }
    if exec.state().scoreboard.board.objective(name).is_some() {
        return Err(command_error_key_with(
            "commands.scoreboard.objectives.add.duplicate",
            Vec::new(),
        ));
    }
    let objective = Objective {
        name: name.to_owned(),
        criteria: criteria.to_owned(),
        display_name,
        render_type: RenderType::Integer,
        number_format: None,
    };
    exec.state()
        .scoreboard_change()
        .add_objective(objective.clone());
    exec.state()
        .broadcast_scoreboard(&set_objective_add(&objective));
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.add.success",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}

fn objective_remove(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    if exec.state().scoreboard.board.remove_objective(name).is_none() {
        return Err(command_error_key_with(
            "arguments.objective.notFound",
            vec![TranslationArg::Component(TextComponent::text(name.to_owned()))],
        ));
    }
    exec.state()
        .broadcast_scoreboard(&set_objective_remove(name));
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.remove.success",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}

fn objective_set_display_name(
    exec: &mut Exec<'_>,
    name: &str,
    display_name: TextComponent,
) -> CommandOutcome {
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.display_name = display_name;
        objective.clone()
    };
    exec.state()
        .broadcast_scoreboard(&set_objective_change(&objective));
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.modify.displayname",
            vec![
                TextComponent::text(name.to_owned()),
                objective.display_name.clone(),
            ],
        ),
        true,
    );
    Ok(1.into())
}

fn objective_set_render_type(
    exec: &mut Exec<'_>,
    name: &str,
    render_type: RenderType,
) -> CommandOutcome {
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.render_type = render_type;
        objective.clone()
    };
    exec.state()
        .broadcast_scoreboard(&set_objective_change(&objective));
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.modify.rendertype",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}

fn objective_set_number_format(
    exec: &mut Exec<'_>,
    name: &str,
    format: NumberFormat,
) -> CommandOutcome {
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.number_format = Some(format);
        objective.clone()
    };
    exec.state()
        .broadcast_scoreboard(&set_objective_change(&objective));
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.modify.objectiveFormat.set",
            vec![TextComponent::text(name.to_owned())],
        ),
        true,
    );
    Ok(1.into())
}

fn display_set(exec: &mut Exec<'_>, slot: &str, objective: Option<&str>) -> CommandOutcome {
    let Some(slot) = DisplaySlot::parse(slot) else {
        return Err(command_error_key_with(
            "argument.scoreboardDisplaySlot.invalid",
            vec![TranslationArg::Component(TextComponent::text(slot.to_owned()))],
        ));
    };
    if let Some(objective) = objective
        && exec.state().scoreboard.board.objective(objective).is_none()
    {
        return Err(objective_not_found(objective));
    }
    let previous = exec
        .state()
        .scoreboard_change()
        .set_display(slot, objective.map(str::to_owned));
    if previous.as_deref() == objective {
        let key = if objective.is_some() {
            "commands.scoreboard.objectives.display.alreadySet"
        } else {
            "commands.scoreboard.objectives.display.alreadyEmpty"
        };
        return Err(command_error_key_with(key, Vec::new()));
    }
    if let Some(objective) = objective {
        exec.state().broadcast_scoreboard(&SetDisplayObjective {
            slot: packet_slot(slot),
            objective: objective.to_owned(),
        });
        exec.success(
            TextComponent::translatable(
                "commands.scoreboard.objectives.display.set",
                vec![
                    TextComponent::text(slot.name()),
                    TextComponent::text(objective.to_owned()),
                ],
            ),
            true,
        );
    } else {
        exec.success(
            TextComponent::translatable(
                "commands.scoreboard.objectives.display.cleared",
                vec![TextComponent::text(slot.name())],
            ),
            true,
        );
    }
    Ok(1.into())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn objective_list(exec: &mut Exec<'_>) -> CommandOutcome {
    let names: Vec<TextComponent> = {
        let board = &exec.state().scoreboard.board;
        board
            .objective_names()
            .filter_map(|name| board.objective(name))
            .map(|objective| objective.display_name.clone())
            .collect()
    };
    if names.is_empty() {
        exec.success(
            TextComponent::translatable("commands.scoreboard.objectives.list.empty", Vec::new()),
            false,
        );
        return Ok(0.into());
    }
    let count = i32::try_from(names.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with(
            "commands.scoreboard.objectives.list.success",
            vec![count.into(), join(names).into()],
        ),
        false,
    );
    Ok(count.into())
}

// =============================================================================================
// players
// =============================================================================================

#[allow(
    clippy::too_many_lines,
    reason = "the whole /scoreboard players tree in one builder"
)]
fn players_tree(
    registry: &mut CommandRegistry,
) -> plank_brigadier::ArgumentBuilder<crate::game::commands::CommandSource> {
    let set = score_command(registry, "set", |score, value| score.value = value);
    let add = score_command(registry, "add", |score, value| {
        score.value = score.value.saturating_add(value);
    });
    let remove = score_command(registry, "remove", |score, value| {
        score.value = score.value.saturating_sub(value);
    });
    let get = literal("get").then(
        argument("targets", EntityArgument::players())
            .then(argument("objective", word()).runs(registry, |context, exec| {
                let targets = players(context, exec, "targets")?;
                let objective = context.argument::<String>("objective")?.clone();
                require_objective(exec.state(), &objective)?;
                for target in &targets {
                    let score = exec
                        .state()
                        .scoreboard
                        .board
                        .score(&objective, &target.name)
                        .map_or(0, |score| score.value);
                    exec.success(
                        TextComponent::translatable_with(
                            "commands.scoreboard.players.get.success",
                            vec![
                                target.display_name.clone().into(),
                                score.into(),
                                TextComponent::text(objective.clone()).into(),
                            ],
                        ),
                        false,
                    );
                }
                Ok(i32::try_from(targets.len()).unwrap_or(i32::MAX).into())
            })),
    );
    let reset = literal("reset").then(
        argument("targets", EntityArgument::players())
            .runs(registry, |context, exec| reset_scores(context, exec, None))
            .then(
                argument("objective", word())
                    .runs(registry, |context, exec| {
                        let objective = context.argument::<String>("objective")?.clone();
                        reset_scores(context, exec, Some(&objective))
                    }),
            ),
    );
    let enable = literal("enable").then(
        argument("targets", EntityArgument::players()).then(
            argument("objective", word()).runs(registry, |context, exec| {
                let targets = players(context, exec, "targets")?;
                let objective = context.argument::<String>("objective")?.clone();
                require_objective(exec.state(), &objective)?;
                if exec
                    .state()
                    .scoreboard
                    .board
                    .objective(&objective)
                    .is_none_or(|o| o.criteria != "trigger")
                {
                    return Err(command_error_key_with(
                        "commands.scoreboard.players.enable.invalid",
                        Vec::new(),
                    ));
                }
                for target in &targets {
                    exec.state()
                        .scoreboard
                        .enabled_triggers
                        .insert((target.name.clone(), objective.clone()));
                }
                let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
                let message = match targets.as_slice() {
                    [only] => TextComponent::translatable(
                        "commands.scoreboard.players.enable.success.single",
                        vec![TextComponent::text(objective), only.display_name.clone()],
                    ),
                    _ => TextComponent::translatable_with(
                        "commands.scoreboard.players.enable.success.multiple",
                        vec![
                            TextComponent::text(objective).into(),
                            count.into(),
                        ],
                    ),
                };
                exec.success(message, true);
                Ok(count.into())
            }),
        ),
    );
    let operation = literal("operation").then(
        argument("targets", EntityArgument::players())
            .then(
                argument("objective", word())
                    .then(
                        argument("operation", word())
                            .then(
                                argument("sourceTargets", EntityArgument::players())
                                    .then(
                                        argument("sourceObjective", word())
                                            .runs(registry, operation_run),
                                    ),
                            ),
                    ),
            ),
    );
    let list = literal("list").then(
        argument("targets", EntityArgument::players())
            .runs(registry, |context, exec| {
                let targets = players(context, exec, "targets")?;
                list_scores(exec, &targets)
            }),
    );

    literal("players")
        .then(set)
        .then(get)
        .then(add)
        .then(remove)
        .then(operation)
        .then(reset)
        .then(enable)
        .then(list)
}

fn score_command(
    registry: &mut CommandRegistry,
    name: &'static str,
    apply: fn(&mut plank_game::scoreboard::Score, i32),
) -> plank_brigadier::ArgumentBuilder<crate::game::commands::CommandSource> {
    literal(name).then(
        argument("targets", EntityArgument::players())
            .then(
                argument("objective", word())
                    .then(
                        argument("score", integer())
                            .runs(registry, move |context, exec| {
                                let targets = players(context, exec, "targets")?;
                                let objective = context.argument::<String>("objective")?.clone();
                                let value = *context.argument::<i32>("score")?;
                                require_objective(exec.state(), &objective)?;
                                for target in &targets {
                                    let Some(score) = exec
                                        .state()
                                        .scoreboard_change()
                                        .score_mut(&objective, &target.name)
                                    else {
                                        continue;
                                    };
                                    apply(score, value);
                                    let score = score.clone();
                                    exec.state().broadcast_scoreboard(&SetScore {
                                        owner: target.name.clone(),
                                        objective: objective.clone(),
                                        value: VarInt(score.value),
                                        display_name: score.display_name,
                                        number_format: None,
                                    });
                                }
                                let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
                                let message = match targets.as_slice() {
                                    [only] => TextComponent::translatable_with(
                                        format!("commands.scoreboard.players.{name}.success.single"),
                                        vec![
                                            value.into(),
                                            TextComponent::text(objective.clone()).into(),
                                            only.display_name.clone().into(),
                                            exec.state()
                                                .scoreboard
                                                .board
                                                .score(&objective, &only.name)
                                                .map_or(0, |s| s.value)
                                                .into(),
                                        ],
                                    ),
                                    _ => TextComponent::translatable_with(
                                        format!("commands.scoreboard.players.{name}.success.multiple"),
                                        vec![
                                            value.into(),
                                            TextComponent::text(objective.clone()).into(),
                                            count.into(),
                                        ],
                                    ),
                                };
                                exec.success(message, true);
                                Ok(count.into())
                            }),
                    ),
            ),
    )
}

fn reset_scores(
    context: &Context,
    exec: &mut Exec<'_>,
    objective: Option<&str>,
) -> CommandOutcome {
    let targets = players(context, exec, "targets")?;
    if let Some(objective) = objective {
        require_objective(exec.state(), objective)?;
    }
    for target in &targets {
        let reset = match objective {
            Some(objective) => match exec
                .state()
                .scoreboard_change()
                .remove_score(objective, &target.name)
            {
                Some(_) => vec![objective.to_owned()],
                None => Vec::new(),
            },
            None => exec.state().scoreboard_change().reset_scores(&target.name),
        };
        for objective in reset {
            exec.state().broadcast_scoreboard(&ResetScore {
                owner: target.name.clone(),
                objective: Some(objective),
            });
        }
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let key = match objective {
        Some(_) => "commands.scoreboard.players.reset.specific",
        None => "commands.scoreboard.players.reset.all",
    };
    let message = match targets.as_slice() {
        [only] => TextComponent::translatable(
            format!("{key}.single"),
            vec![only.display_name.clone()],
        ),
        _ => TextComponent::translatable_with(
            format!("{key}.multiple"),
            vec![count.into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

#[allow(
    clippy::too_many_lines,
    reason = "the whole /scoreboard players operation in one executor"
)]
fn operation_run(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let targets = players(context, exec, "targets")?;
    let objective = context.argument::<String>("objective")?.clone();
    let operation = context.argument::<String>("operation")?.clone();
    let source_targets = players(context, exec, "sourceTargets")?;
    let source_objective = context.argument::<String>("sourceObjective")?.clone();
    require_objective(exec.state(), &objective)?;
    require_objective(exec.state(), &source_objective)?;
    let Some(source_holder) = source_targets.first() else {
        return Ok(0.into());
    };
    let source = exec
        .state()
        .scoreboard
        .board
        .score(&source_objective, &source_holder.name)
        .map_or(0, |score| score.value);
    for target in &targets {
        let Some(score) = exec
            .state()
            .scoreboard_change()
            .score_mut(&objective, &target.name)
        else {
            continue;
        };
        let previous = score.value;
        score.value = match operation.as_str() {
            "=" | "><" => source,
            "+=" => score.value.saturating_add(source),
            "-=" => score.value.saturating_sub(source),
            "*=" => score.value.saturating_mul(source),
            "/=" => {
                if source == 0 {
                    return Err(command_error_key_with(
                        "commands.scoreboard.players.operation.divisionByZero",
                        Vec::new(),
                    ));
                }
                score.value / source
            }
            "%=" => {
                if source == 0 {
                    return Err(command_error_key_with(
                        "commands.scoreboard.players.operation.divisionByZero",
                        Vec::new(),
                    ));
                }
                score.value % source
            }
            "<" => score.value.min(source),
            ">" => score.value.max(source),
            _ => {
                return Err(command_error_key_with(
                    "argument.operation.invalid",
                    vec![TranslationArg::Component(TextComponent::text(operation))],
                ));
            }
        };
        let value = score.value;
        exec.state().broadcast_scoreboard(&SetScore {
            owner: target.name.clone(),
            objective: objective.clone(),
            value: VarInt(value),
            display_name: None,
            number_format: None,
        });
        // `><` swaps: the source takes the target's old value.
        if operation == "><"
            && let Some(source_score) = exec
                .state()
                .scoreboard_change()
                .score_mut(&source_objective, &source_holder.name)
        {
            let old = std::mem::replace(&mut source_score.value, previous);
            exec.state().broadcast_scoreboard(&SetScore {
                owner: source_holder.name.clone(),
                objective: source_objective.clone(),
                value: VarInt(old),
                display_name: None,
                number_format: None,
            });
        }
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets.as_slice() {
        [only] => TextComponent::translatable_with(
            "commands.scoreboard.players.operation.success.single",
            vec![
                TextComponent::text(objective.clone()).into(),
                only.display_name.clone().into(),
                exec.state()
                    .scoreboard
                    .board
                    .score(&objective, &only.name)
                    .map_or(0, |s| s.value)
                    .into(),
            ],
        ),
        _ => TextComponent::translatable_with(
            "commands.scoreboard.players.operation.success.multiple",
            vec![TextComponent::text(objective).into(), count.into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn list_scores(exec: &mut Exec<'_>, targets: &[crate::game::commands::arguments::world::PlayerView]) -> CommandOutcome {
    let holders: Vec<String> = if targets.is_empty() {
        let mut holders: Vec<String> = {
            let board = &exec.state().scoreboard.board;
            board
                .objective_names()
                .flat_map(|objective| {
                    board.score_holders(objective).map(str::to_owned).collect::<Vec<_>>()
                })
                .collect()
        };
        holders.sort();
        holders.dedup();
        holders
    } else {
        targets.iter().map(|target| target.name.clone()).collect()
    };
    if holders.is_empty() {
        exec.success(
            TextComponent::translatable("commands.scoreboard.players.list.empty", Vec::new()),
            false,
        );
        return Ok(0.into());
    }
    if targets.is_empty() {
        let names = join(holders.iter().map(|h| TextComponent::text(h.clone())).collect());
        exec.success(
            TextComponent::translatable_with(
                "commands.scoreboard.players.list.success",
                vec![
                    i32::try_from(holders.len()).unwrap_or(i32::MAX).into(),
                    names.into(),
                ],
            ),
            false,
        );
        return Ok(i32::try_from(holders.len()).unwrap_or(i32::MAX).into());
    }
    for holder in &holders {
        let mut entries = Vec::new();
        let objectives: Vec<String> = exec
            .state()
            .scoreboard
            .board
            .objective_names()
            .map(str::to_owned)
            .collect();
        for objective in objectives {
            if let Some(score) = exec.state().scoreboard.board.score(&objective, holder) {
                entries.push(TextComponent::translatable_with(
                    "commands.scoreboard.players.list.entity.entry",
                    vec![
                        TextComponent::text(objective.clone()).into(),
                        score.value.into(),
                    ],
                ));
            }
        }
        if entries.is_empty() {
            exec.success(
                TextComponent::translatable(
                    "commands.scoreboard.players.list.entity.empty",
                    vec![TextComponent::text(holder.clone())],
                ),
                false,
            );
        } else {
            exec.success(
                TextComponent::translatable_with(
                    "commands.scoreboard.players.list.entity.success",
                    vec![
                        TextComponent::text(holder.clone()).into(),
                        i32::try_from(entries.len()).unwrap_or(i32::MAX).into(),
                    ],
                ),
                false,
            );
            for entry in entries {
                exec.success(entry, false);
            }
        }
    }
    Ok(i32::try_from(holders.len()).unwrap_or(i32::MAX).into())
}

// =============================================================================================
// Helpers
// =============================================================================================

fn objective_not_found(name: &str) -> plank_brigadier::CommandSyntaxError {
    command_error_key_with(
        "arguments.objective.notFound",
        vec![TranslationArg::Component(TextComponent::text(name.to_owned()))],
    )
}

fn require_objective(state: &ServerState, name: &str) -> Result<(), plank_brigadier::CommandSyntaxError> {
    if state.scoreboard.board.objective(name).is_some() {
        Ok(())
    } else {
        Err(objective_not_found(name))
    }
}

/// Joins components with vanilla's list separator (`, `).
fn join(components: Vec<TextComponent>) -> TextComponent {
    let mut joined = TextComponent::default();
    for (index, component) in components.into_iter().enumerate() {
        if index > 0 {
            joined.extra.push(TextComponent::text(", "));
        }
        joined.extra.push(component);
    }
    joined
}

fn packet_slot(slot: DisplaySlot) -> plank_protocol::packets::play::DisplaySlot {
    match slot {
        DisplaySlot::List => plank_protocol::packets::play::DisplaySlot::List,
        DisplaySlot::Sidebar => plank_protocol::packets::play::DisplaySlot::Sidebar,
        DisplaySlot::BelowName => plank_protocol::packets::play::DisplaySlot::BelowName,
        DisplaySlot::Team(color) => plank_protocol::packets::play::DisplaySlot::Team(
            plank_protocol::packets::play::SidebarTeam::ALL[usize::from(color.ordinal())],
        ),
    }
}
