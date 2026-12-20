//! `/scoreboard (objectives|players) ...` (level 2; vanilla `ScoreboardCommand`).
//!
//! Objectives live in the board and are shown by display slots; scores belong to a holder
//! (here: a player name) and an objective. Every change is broadcast as the packet vanilla
//! sends, and the feedback uses vanilla's translation keys. Only `dummy` and `trigger`
//! objectives are writable; a statistic's criteria (`minecraft.custom:...` and the other
//! stat types) is accepted and mirrors its awards, the other read-only criteria
//! (`health`, `food`, ...) wait for their readers.

use plank_brigadier::arguments::{bool_arg, integer, integer_min, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_game::scoreboard::{DisplaySlot, NumberFormat, Objective, RenderType};
use plank_protocol::packets::play::{ResetScore, SetDisplayObjective, SetScore};
use plank_protocol::types::VarInt;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common;
use crate::game::ServerState;
use crate::game::commands::arguments::{
    ComponentArgument, ObjectiveArgument, ObjectiveCriteriaArgument, OperationArgument,
    ParsedComponent, ScoreHolderArgument, ScoreHolderName, ScoreboardSlotArgument, StyleArgument,
    score_holder_names, score_holder_suggestions,
};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::scoreboard::{
    format_list, formatted_objective_name, set_objective_add, set_objective_change,
    set_objective_remove,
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

fn objectives(registry: &mut CommandRegistry) -> Builder {
    let add = argument("objective", word()).then(
        argument("criteria", ObjectiveCriteriaArgument)
            .runs(registry, |context, exec| {
                let name = context.argument::<String>("objective")?.clone();
                let criteria = context.argument::<String>("criteria")?.clone();
                objective_add(exec, &name, &criteria, TextComponent::text(name.clone()))
            })
            .then(
                argument("displayName", ComponentArgument).runs(registry, |context, exec| {
                    let name = context.argument::<String>("objective")?.clone();
                    let criteria = context.argument::<String>("criteria")?.clone();
                    let display = context.argument::<ParsedComponent>("displayName")?.clone();
                    let source = exec.source().clone();
                    let resolved = display.resolve(&source, &StateWorld::new(exec.state()))?;
                    objective_add(exec, &name, &criteria, resolved)
                }),
            ),
    );

    let remove = argument("objective", ObjectiveArgument).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        objective_remove(exec, &name)
    });

    let displayname = literal("displayname").then(argument("displayName", ComponentArgument).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("objective")?.clone();
            let display = context.argument::<ParsedComponent>("displayName")?.clone();
            let source = exec.source().clone();
            let resolved = display.resolve(&source, &StateWorld::new(exec.state()))?;
            objective_set_display_name(exec, &name, resolved)
        },
    ));
    let rendertype = literal("rendertype")
        .then(literal("hearts").runs(registry, |context, exec| {
            let name = context.argument::<String>("objective")?.clone();
            objective_set_render_type(exec, &name, RenderType::Hearts)
        }))
        .then(literal("integer").runs(registry, |context, exec| {
            let name = context.argument::<String>("objective")?.clone();
            objective_set_render_type(exec, &name, RenderType::Integer)
        }));
    let displayautoupdate = literal("displayautoupdate").then(argument("value", bool_arg()).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("objective")?.clone();
            let value = *context.argument::<bool>("value")?;
            objective_set_display_auto_update(exec, &name, value)
        },
    ));
    let numberformat = numberformat(registry);
    let modify = literal("modify").then(
        argument("objective", ObjectiveArgument)
            .then(displayname)
            .then(rendertype)
            .then(displayautoupdate)
            .then(numberformat),
    );

    let setdisplay = literal("setdisplay").then(
        argument("slot", ScoreboardSlotArgument)
            .runs(registry, |context, exec| {
                let slot = context.argument::<String>("slot")?.clone();
                display_set(exec, &slot, None)
            })
            .then(
                argument("objective", ObjectiveArgument).runs(registry, |context, exec| {
                    let slot = context.argument::<String>("slot")?.clone();
                    let objective = context.argument::<String>("objective")?.clone();
                    display_set(exec, &slot, Some(&objective))
                }),
            ),
    );

    let list = literal("list").runs(registry, |_, exec| objective_list(exec));

    literal("objectives")
        .then(literal("add").then(add))
        .then(literal("remove").then(remove))
        .then(modify)
        .then(setdisplay)
        .then(list)
}

fn numberformat(registry: &mut CommandRegistry) -> Builder {
    let blank = literal("blank").runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        objective_set_number_format(exec, &name, Some(NumberFormat::Blank))
    });
    let fixed = argument("contents", ComponentArgument).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        let format = context.argument::<ParsedComponent>("contents")?.clone();
        let source = exec.source().clone();
        let resolved = format.resolve(&source, &StateWorld::new(exec.state()))?;
        objective_set_number_format(exec, &name, Some(NumberFormat::Fixed(resolved)))
    });
    let styled = argument("style", StyleArgument).runs(registry, |context, exec| {
        let name = context.argument::<String>("objective")?.clone();
        let style = context
            .argument::<plank_types::text::Style>("style")?
            .clone();
        objective_set_number_format(exec, &name, Some(NumberFormat::Styled(style)))
    });
    literal("numberformat")
        .runs(registry, |context, exec| {
            let name = context.argument::<String>("objective")?.clone();
            objective_set_number_format(exec, &name, None)
        })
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
    if !exec.state().scoreboard.criteria.contains(criteria)
        && plank_game::stat::StatKey::from_criteria_name(criteria).is_none()
    {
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
        display_auto_update: false,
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
            vec![formatted_objective_name(&objective)],
        ),
        true,
    );
    Ok(1.into())
}

fn objective_remove(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    let objective = exec.state().scoreboard.board.objective(name).cloned();
    if exec
        .state()
        .scoreboard
        .board
        .remove_objective(name)
        .is_none()
    {
        return Err(command_error_key_with(
            "arguments.objective.notFound",
            vec![TranslationArg::Component(TextComponent::text(
                name.to_owned(),
            ))],
        ));
    }
    exec.state()
        .broadcast_scoreboard(&set_objective_remove(name));
    let display = objective.map_or_else(
        || TextComponent::text(name.to_owned()),
        |objective| formatted_objective_name(&objective),
    );
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.remove.success",
            vec![display],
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
                formatted_objective_name(&objective),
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
            vec![formatted_objective_name(&objective)],
        ),
        true,
    );
    Ok(1.into())
}

fn objective_set_number_format(
    exec: &mut Exec<'_>,
    name: &str,
    format: Option<NumberFormat>,
) -> CommandOutcome {
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.number_format = format;
        objective.clone()
    };
    exec.state()
        .broadcast_scoreboard(&set_objective_change(&objective));
    let key = if objective.number_format.is_some() {
        "commands.scoreboard.objectives.modify.objectiveFormat.set"
    } else {
        "commands.scoreboard.objectives.modify.objectiveFormat.clear"
    };
    exec.success(
        TextComponent::translatable(key, vec![TextComponent::text(name.to_owned())]),
        true,
    );
    Ok(1.into())
}

fn objective_set_display_auto_update(
    exec: &mut Exec<'_>,
    name: &str,
    value: bool,
) -> CommandOutcome {
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        if objective.display_auto_update == value {
            // `setDisplayAutoUpdate` prints nothing when the value does not change.
            return Ok(0.into());
        }
        objective.display_auto_update = value;
        objective.clone()
    };
    exec.state()
        .broadcast_scoreboard(&set_objective_change(&objective));
    let key = if value {
        "commands.scoreboard.objectives.modify.displayAutoUpdate.enable"
    } else {
        "commands.scoreboard.objectives.modify.displayAutoUpdate.disable"
    };
    exec.success(
        TextComponent::translatable(
            key,
            vec![
                TextComponent::text(name.to_owned()),
                formatted_objective_name(&objective),
            ],
        ),
        true,
    );
    Ok(0.into())
}

fn display_set(exec: &mut Exec<'_>, slot: &str, objective: Option<&str>) -> CommandOutcome {
    let Some(slot) = DisplaySlot::parse(slot) else {
        return Err(command_error_key_with(
            "argument.scoreboardDisplaySlot.invalid",
            vec![TranslationArg::Component(TextComponent::text(
                slot.to_owned(),
            ))],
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
        // The official message prints the objective's display name, not its name.
        let display = exec
            .state()
            .scoreboard
            .board
            .objective(objective)
            .map_or_else(
                || TextComponent::text(objective.to_owned()),
                |objective| objective.display_name.clone(),
            );
        exec.success(
            TextComponent::translatable(
                "commands.scoreboard.objectives.display.set",
                vec![TextComponent::text(slot.name()), display],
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
            .map(formatted_objective_name)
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
            vec![count.into(), format_list(names).into()],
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
fn players_tree(registry: &mut CommandRegistry) -> Builder {
    let suggest_holders = score_holder_suggestions();

    let set = set_score_command(registry);
    let add = score_command(
        registry,
        "add",
        |score, value| {
            score.value = score.value.wrapping_add(value);
        },
        true,
    );
    let remove = score_command(
        registry,
        "remove",
        |score, value| {
            score.value = score.value.wrapping_sub(value);
        },
        true,
    );
    let get = literal("get").then(
        argument("target", ScoreHolderArgument::single())
            .suggests_shared(suggest_holders.clone())
            .then(
                argument("objective", ObjectiveArgument).runs(registry, |context, exec| {
                    let holders = holders(context, exec, "target")?;
                    let objective = context.argument::<String>("objective")?.clone();
                    require_objective(exec.state(), &objective)?;
                    let formatted = exec
                        .state()
                        .scoreboard
                        .board
                        .objective(&objective)
                        .map_or_else(
                            || TextComponent::text(objective.clone()),
                            formatted_objective_name,
                        );
                    let Some(holder) = holders.first() else {
                        return Ok(0.into());
                    };
                    let Some(score) = exec
                        .state()
                        .scoreboard
                        .board
                        .score(&objective, &holder.name)
                        .map(|score| score.value)
                    else {
                        return Err(command_error_key_with(
                            "commands.scoreboard.players.get.null",
                            vec![
                                TextComponent::text(objective.clone()).into(),
                                holder.display.clone().into(),
                            ],
                        ));
                    };
                    exec.success(
                        TextComponent::translatable_with(
                            "commands.scoreboard.players.get.success",
                            vec![
                                holder.display.clone().into(),
                                score.into(),
                                formatted.clone().into(),
                            ],
                        ),
                        false,
                    );
                    Ok(score.into())
                }),
            ),
    );
    let reset = literal("reset").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(suggest_holders.clone())
            .runs(registry, |context, exec| reset_scores(context, exec, None))
            .then(
                argument("objective", ObjectiveArgument).runs(registry, |context, exec| {
                    let objective = context.argument::<String>("objective")?.clone();
                    reset_scores(context, exec, Some(&objective))
                }),
            ),
    );
    let enable = literal("enable").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(suggest_holders.clone())
            .then(
                argument("objective", ObjectiveArgument)
                    .suggests_shared(admin_common::suggest_from(|data| data.objectives.clone()))
                    .runs(registry, |context, exec| {
                        let holders = holders(context, exec, "targets")?;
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
                        let formatted = formatted(exec, &objective);
                        let mut tracker: ResponseTracker<ScoreHolderName> = ResponseTracker::new();
                        for holder in &holders {
                            // `getOrCreatePlayerScore` creates the (locked) score;
                            // only a locked one is unlocked and tracked.
                            let _ = exec
                                .state()
                                .scoreboard_change()
                                .score_mut(&objective, &holder.name);
                            let unlocked = exec
                                .state()
                                .scoreboard
                                .enabled_triggers
                                .insert((holder.name.clone(), objective.clone()));
                            tracker.track_changed(holder.clone(), unlocked);
                        }
                        if tracker.changed() == 0 {
                            return Err(command_error_key_with(
                                "commands.scoreboard.players.enable.failed",
                                Vec::new(),
                            ));
                        }
                        let message = if let Some(only) = tracker.only_changed() {
                            TextComponent::translatable_with(
                                "commands.scoreboard.players.enable.success.single",
                                vec![formatted.into(), only.display.clone().into()],
                            )
                        } else {
                            TextComponent::translatable_with(
                                "commands.scoreboard.players.enable.success.multiple",
                                vec![
                                    formatted.into(),
                                    i32::try_from(tracker.changed()).unwrap_or(i32::MAX).into(),
                                ],
                            )
                        };
                        exec.success(message, true);
                        Ok(tracker.total().into())
                    }),
            ),
    );
    let operation = literal("operation").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(suggest_holders.clone())
            .then(
                argument("targetObjective", ObjectiveArgument).then(
                    argument("operation", OperationArgument).then(
                        argument("source", ScoreHolderArgument::multiple())
                            .suggests_shared(suggest_holders.clone())
                            .then(
                                argument("sourceObjective", ObjectiveArgument)
                                    .runs(registry, operation_run),
                            ),
                    ),
                ),
            ),
    );
    let list = literal("list")
        .runs(registry, |_, exec| list_scores(exec, &[]))
        .then(
            argument("target", ScoreHolderArgument::single())
                .suggests_shared(suggest_holders.clone())
                .runs(registry, |context, exec| {
                    let holders = holders(context, exec, "target")?;
                    list_scores(exec, &holders)
                }),
        );

    let display_name = literal("name").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(suggest_holders.clone())
            .then(
                argument("objective", ObjectiveArgument)
                    .runs(registry, |context, exec| {
                        set_score_display(context, exec, None)
                    })
                    .then(
                        argument("name", ComponentArgument).runs(registry, |context, exec| {
                            let display = resolve_component(context, exec, "name")?;
                            set_score_display(context, exec, Some(&display))
                        }),
                    ),
            ),
    );
    let display_numberformat = literal("numberformat").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(suggest_holders)
            .then(
                argument("objective", ObjectiveArgument)
                    .runs(registry, |context, exec| {
                        set_score_number_format(context, exec, None)
                    })
                    .then(literal("blank").runs(registry, |context, exec| {
                        set_score_number_format(context, exec, Some(&NumberFormat::Blank))
                    }))
                    .then(
                        literal("fixed").then(argument("contents", ComponentArgument).runs(
                            registry,
                            |context, exec| {
                                let display = resolve_component(context, exec, "contents")?;
                                set_score_number_format(
                                    context,
                                    exec,
                                    Some(&NumberFormat::Fixed(display)),
                                )
                            },
                        )),
                    )
                    .then(
                        literal("styled").then(argument("style", StyleArgument).runs(
                            registry,
                            |context, exec| {
                                let style = context
                                    .argument::<plank_types::text::Style>("style")?
                                    .clone();
                                set_score_number_format(
                                    context,
                                    exec,
                                    Some(&NumberFormat::Styled(style)),
                                )
                            },
                        )),
                    ),
            ),
    );
    let display = literal("display")
        .then(display_name)
        .then(display_numberformat);

    literal("players")
        .then(set)
        .then(get)
        .then(add)
        .then(remove)
        .then(operation)
        .then(reset)
        .then(enable)
        .then(list)
        .then(display)
}

/// The score holders of `score_holder` argument `name` (`ScoreHolderArgument.getNames` with
/// the tracked players as the wildcard).
fn holders(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Vec<ScoreHolderName>, plank_brigadier::CommandSyntaxError> {
    let source = exec.source().clone();
    let state = exec.state();
    score_holder_names(context, &source, &StateWorld::new(state), name, true)
}

/// A component argument resolved against the source and the world.
fn resolve_component(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<TextComponent, plank_brigadier::CommandSyntaxError> {
    let display = context.argument::<ParsedComponent>(name)?.clone();
    let source = exec.source().clone();
    display.resolve(&source, &StateWorld::new(exec.state()))
}

/// `players set`: each holder tracks the set value, so the result is the value times
/// the holders and the dispatch is on the non-zero holders (a set to 0 prints the
/// multiple form with 0 holders, as vanilla's tracker does).
fn set_score_command(registry: &mut CommandRegistry) -> Builder {
    literal("set").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(score_holder_suggestions())
            .then(argument("objective", ObjectiveArgument).then(
                argument("score", integer()).runs(registry, |context, exec| {
                    let holders = holders(context, exec, "targets")?;
                    let objective = context.argument::<String>("objective")?.clone();
                    let value = *context.argument::<i32>("score")?;
                    require_objective(exec.state(), &objective)?;
                    let formatted = formatted(exec, &objective);
                    let mut tracker: ResponseTracker<ScoreHolderName> = ResponseTracker::new();
                    for holder in &holders {
                        if let Some(score) = exec
                            .state()
                            .scoreboard_change()
                            .score_mut(&objective, &holder.name)
                        {
                            score.value = value;
                            let score = score.clone();
                            exec.state().broadcast_scoreboard(&SetScore {
                                owner: holder.name.clone(),
                                objective: objective.clone(),
                                value: VarInt(score.value),
                                display_name: score.display_name,
                                number_format: None,
                            });
                        }
                        tracker.track(holder.clone(), value);
                    }
                    let message = if let Some(only) = tracker.only_changed() {
                        TextComponent::translatable_with(
                            "commands.scoreboard.players.set.success.single",
                            vec![formatted.into(), only.display.clone().into(), value.into()],
                        )
                    } else {
                        TextComponent::translatable_with(
                            "commands.scoreboard.players.set.success.multiple",
                            vec![
                                formatted.into(),
                                i32::try_from(tracker.changed()).unwrap_or(i32::MAX).into(),
                                value.into(),
                            ],
                        )
                    };
                    exec.success(message, true);
                    Ok(tracker.total().into())
                }),
            )),
    )
}

/// `players add` / `remove`: each holder tracks its resulting score, so the result is
/// the sum of those scores and the dispatch is on all holders.
fn score_command(
    registry: &mut CommandRegistry,
    name: &'static str,
    apply: fn(&mut plank_game::scoreboard::Score, i32),
    positive: bool,
) -> Builder {
    let score = if positive { integer_min(0) } else { integer() };
    literal(name).then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(score_holder_suggestions())
            .then(
                argument("objective", ObjectiveArgument).then(argument("score", score).runs(
                    registry,
                    move |context, exec| {
                        let holders = holders(context, exec, "targets")?;
                        let objective = context.argument::<String>("objective")?.clone();
                        let value = *context.argument::<i32>("score")?;
                        require_objective(exec.state(), &objective)?;
                        let formatted = formatted(exec, &objective);
                        let mut tracker: ResponseTracker<ScoreHolderName> = ResponseTracker::new();
                        for holder in &holders {
                            let Some(score) = exec
                                .state()
                                .scoreboard_change()
                                .score_mut(&objective, &holder.name)
                            else {
                                tracker.track(holder.clone(), 0);
                                continue;
                            };
                            apply(score, value);
                            let resulting = score.value;
                            let score = score.clone();
                            exec.state().broadcast_scoreboard(&SetScore {
                                owner: holder.name.clone(),
                                objective: objective.clone(),
                                value: VarInt(score.value),
                                display_name: score.display_name,
                                number_format: None,
                            });
                            tracker.track(holder.clone(), resulting);
                        }
                        let message = if let Some(only) = tracker.only() {
                            TextComponent::translatable_with(
                                format!("commands.scoreboard.players.{name}.success.single"),
                                vec![
                                    value.into(),
                                    formatted.into(),
                                    only.display.clone().into(),
                                    tracker.total().into(),
                                ],
                            )
                        } else {
                            TextComponent::translatable_with(
                                format!("commands.scoreboard.players.{name}.success.multiple"),
                                vec![
                                    value.into(),
                                    formatted.into(),
                                    i32::try_from(tracker.count()).unwrap_or(i32::MAX).into(),
                                ],
                            )
                        };
                        exec.success(message, true);
                        Ok(tracker.total().into())
                    },
                )),
            ),
    )
}

fn reset_scores(context: &Context, exec: &mut Exec<'_>, objective: Option<&str>) -> CommandOutcome {
    let targets = holders(context, exec, "targets")?;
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
        // A reset score is gone, so a trigger score is locked again: the holder
        // leaves the enabled set the reset applies to.
        exec.state()
            .scoreboard
            .enabled_triggers
            .retain(|(name, enabled_objective)| {
                name != &target.name && objective.is_some_and(|o| o != enabled_objective)
            });
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let key = match objective {
        Some(_) => "commands.scoreboard.players.reset.specific",
        None => "commands.scoreboard.players.reset.all",
    };
    let message = if let [only] = targets.as_slice() {
        // The specific form prints the objective before the holder.
        let mut args = Vec::new();
        if let Some(objective) = objective {
            args.push(formatted(exec, objective).into());
        }
        args.push(only.display.clone().into());
        TextComponent::translatable_with(format!("{key}.single"), args)
    } else {
        let mut args = Vec::new();
        if let Some(objective) = objective {
            args.push(formatted(exec, objective).into());
        }
        args.push(count.into());
        TextComponent::translatable_with(format!("{key}.multiple"), args)
    };
    exec.success(message, true);
    Ok(count.into())
}

#[allow(
    clippy::too_many_lines,
    reason = "the whole /scoreboard players operation in one executor"
)]
fn operation_run(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let targets = holders(context, exec, "targets")?;
    let objective = context.argument::<String>("targetObjective")?.clone();
    let operation = context.argument::<String>("operation")?.clone();
    let source_targets = holders(context, exec, "source")?;
    let source_objective = context.argument::<String>("sourceObjective")?.clone();
    require_objective(exec.state(), &objective)?;
    require_objective(exec.state(), &source_objective)?;
    if !matches!(
        operation.as_str(),
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<" | ">" | "><"
    ) {
        return Err(command_error_key_with(
            "arguments.operation.invalid",
            vec![TranslationArg::Component(TextComponent::text(operation))],
        ));
    }
    // `ScoreboardCommand.performOperation`: for every target, the operation runs once
    // per source (both scores created at 0 when missing); `/=` and `%=` use the
    // official floor division and positive modulo, and every arithmetic wraps. Each
    // target then tracks its resulting score, so the result is their sum.
    let formatted = formatted(exec, &objective);
    let mut tracker: ResponseTracker<ScoreHolderName> = ResponseTracker::new();
    for target in &targets {
        for source_holder in &source_targets {
            let source = exec
                .state()
                .scoreboard_change()
                .score_mut(&source_objective, &source_holder.name)
                .map_or(0, |score| score.value);
            let existed = exec
                .state()
                .scoreboard
                .board
                .score(&objective, &target.name)
                .is_some();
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
                "+=" => score.value.wrapping_add(source),
                "-=" => score.value.wrapping_sub(source),
                "*=" => score.value.wrapping_mul(source),
                "/=" => {
                    if source == 0 {
                        return Err(command_error_key_with(
                            "arguments.operation.div0",
                            Vec::new(),
                        ));
                    }
                    floor_div(score.value, source)
                }
                "%=" => {
                    if source == 0 {
                        return Err(command_error_key_with(
                            "arguments.operation.div0",
                            Vec::new(),
                        ));
                    }
                    positive_modulo(score.value, source)
                }
                "<" => score.value.min(source),
                ">" => score.value.max(source),
                _ => unreachable!("the operation was checked above"),
            };
            let value = score.value;
            if !existed || value != previous {
                exec.state().broadcast_scoreboard(&SetScore {
                    owner: target.name.clone(),
                    objective: objective.clone(),
                    value: VarInt(value),
                    display_name: None,
                    number_format: None,
                });
            }
            // `><` swaps: the source takes the target's old value.
            if operation == "><" {
                let source_existed = exec
                    .state()
                    .scoreboard
                    .board
                    .score(&source_objective, &source_holder.name)
                    .is_some();
                if let Some(source_score) = exec
                    .state()
                    .scoreboard_change()
                    .score_mut(&source_objective, &source_holder.name)
                {
                    let old = std::mem::replace(&mut source_score.value, previous);
                    if !source_existed || old != previous {
                        exec.state().broadcast_scoreboard(&SetScore {
                            owner: source_holder.name.clone(),
                            objective: source_objective.clone(),
                            value: VarInt(old),
                            display_name: None,
                            number_format: None,
                        });
                    }
                }
            }
        }
        let resulting = exec
            .state()
            .scoreboard
            .board
            .score(&objective, &target.name)
            .map_or(0, |s| s.value);
        tracker.track(target.clone(), resulting);
    }
    let message = if let Some(only) = tracker.only() {
        TextComponent::translatable_with(
            "commands.scoreboard.players.operation.success.single",
            vec![
                formatted.into(),
                only.display.clone().into(),
                tracker.total().into(),
            ],
        )
    } else {
        TextComponent::translatable_with(
            "commands.scoreboard.players.operation.success.multiple",
            vec![
                formatted.into(),
                i32::try_from(tracker.count()).unwrap_or(i32::MAX).into(),
            ],
        )
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// `Mth.floorDiv(int, int)`: the quotient rounded toward negative infinity, wrapping at
/// `i32::MIN / -1` like Java.
fn floor_div(a: i32, b: i32) -> i32 {
    let quotient = a.wrapping_div(b);
    if (a ^ b) < 0 && quotient.wrapping_mul(b) != a {
        quotient.wrapping_sub(1)
    } else {
        quotient
    }
}

/// `Mth.positiveModulo(int, int)`: the remainder with the divisor's sign, 0 at
/// `i32::MIN % -1` like Java.
fn positive_modulo(a: i32, b: i32) -> i32 {
    let remainder = a.wrapping_rem(b);
    if (remainder < 0 && b > 0) || (remainder > 0 && b < 0) {
        remainder.wrapping_add(b)
    } else {
        remainder
    }
}

/// `scoreboard players display name`: sets (or clears) the display name of the holders'
/// scores and reports like vanilla.
fn set_score_display(
    context: &Context,
    exec: &mut Exec<'_>,
    display: Option<&TextComponent>,
) -> CommandOutcome {
    let holders = holders(context, exec, "targets")?;
    let objective = context.argument::<String>("objective")?.clone();
    require_objective(exec.state(), &objective)?;
    let mut count = 0;
    for holder in &holders {
        let Some(score) = exec
            .state()
            .scoreboard_change()
            .score_mut(&objective, &holder.name)
        else {
            continue;
        };
        score.display_name = display.cloned();
        let score = score.clone();
        exec.state().broadcast_scoreboard(&SetScore {
            owner: holder.name.clone(),
            objective: objective.clone(),
            value: VarInt(score.value),
            display_name: score.display_name,
            number_format: score
                .number_format
                .as_ref()
                .map(crate::game::scoreboard::packet_format),
        });
        count += 1;
    }
    let verb = if display.is_some() { "set" } else { "clear" };
    let formatted = formatted(exec, &objective);
    let message = match holders.as_slice() {
        [only] => {
            let mut args = Vec::new();
            if let Some(display) = display {
                args.push(display.clone().into());
            }
            args.push(only.display.clone().into());
            args.push(formatted.into());
            TextComponent::translatable_with(
                format!("commands.scoreboard.players.display.name.{verb}.success.single"),
                args,
            )
        }
        _ => TextComponent::translatable_with(
            format!("commands.scoreboard.players.display.name.{verb}.success.multiple"),
            vec![count.into(), formatted.into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

/// `scoreboard players display numberformat`: sets (or clears) the number format of the
/// holders' scores.
fn set_score_number_format(
    context: &Context,
    exec: &mut Exec<'_>,
    format: Option<&NumberFormat>,
) -> CommandOutcome {
    let holders = holders(context, exec, "targets")?;
    let objective = context.argument::<String>("objective")?.clone();
    require_objective(exec.state(), &objective)?;
    let mut count = 0;
    for holder in &holders {
        let Some(score) = exec
            .state()
            .scoreboard_change()
            .score_mut(&objective, &holder.name)
        else {
            continue;
        };
        score.number_format = format.cloned();
        let score = score.clone();
        exec.state().broadcast_scoreboard(&SetScore {
            owner: holder.name.clone(),
            objective: objective.clone(),
            value: VarInt(score.value),
            display_name: score.display_name,
            number_format: score
                .number_format
                .as_ref()
                .map(crate::game::scoreboard::packet_format),
        });
        count += 1;
    }
    let verb = if format.is_some() { "set" } else { "clear" };
    let formatted = formatted(exec, &objective);
    let message = match holders.as_slice() {
        [only] => TextComponent::translatable_with(
            format!("commands.scoreboard.players.display.numberFormat.{verb}.success.single"),
            vec![only.display.clone().into(), formatted.into()],
        ),
        _ => TextComponent::translatable_with(
            format!("commands.scoreboard.players.display.numberFormat.{verb}.success.multiple"),
            vec![count.into(), formatted.into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn list_scores(exec: &mut Exec<'_>, targets: &[ScoreHolderName]) -> CommandOutcome {
    // The holders to list with their feedback display: a tracked name is a name-only
    // holder (`ScoreHolder.forNameOnly`, a plain literal); a resolved target keeps the
    // display its argument gave it.
    let holders: Vec<(String, TextComponent)> = if targets.is_empty() {
        let mut holders: Vec<String> = {
            let board = &exec.state().scoreboard.board;
            board
                .objective_names()
                .flat_map(|objective| {
                    board
                        .score_holders(objective)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        holders.sort();
        holders.dedup();
        holders
            .into_iter()
            .map(|name| {
                let display = TextComponent::text(name.clone());
                (name, display)
            })
            .collect()
    } else {
        targets
            .iter()
            .map(|target| (target.name.clone(), target.display.clone()))
            .collect()
    };
    if holders.is_empty() {
        exec.success(
            TextComponent::translatable("commands.scoreboard.players.list.empty", Vec::new()),
            false,
        );
        return Ok(0.into());
    }
    if targets.is_empty() {
        let names = format_list(holders.iter().map(|(_, display)| display.clone()).collect());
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
    let mut listed = 0;
    for (holder, display) in &holders {
        let mut entries = Vec::new();
        let objectives: Vec<String> = exec
            .state()
            .scoreboard
            .board
            .objective_names()
            .map(str::to_owned)
            .collect();
        for objective in objectives {
            let display = formatted(exec, &objective);
            if let Some(score) = exec.state().scoreboard.board.score(&objective, holder) {
                entries.push(TextComponent::translatable_with(
                    "commands.scoreboard.players.list.entity.entry",
                    vec![display.into(), score.value.into()],
                ));
            }
        }
        listed = i32::try_from(entries.len()).unwrap_or(i32::MAX);
        if entries.is_empty() {
            exec.success(
                TextComponent::translatable(
                    "commands.scoreboard.players.list.entity.empty",
                    vec![display.clone()],
                ),
                false,
            );
        } else {
            exec.success(
                TextComponent::translatable_with(
                    "commands.scoreboard.players.list.entity.success",
                    vec![
                        display.clone().into(),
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
    Ok(listed.into())
}

// =============================================================================================
// Helpers
// =============================================================================================

fn objective_not_found(name: &str) -> plank_brigadier::CommandSyntaxError {
    command_error_key_with(
        "arguments.objective.notFound",
        vec![TranslationArg::Component(TextComponent::text(
            name.to_owned(),
        ))],
    )
}

/// The objective's formatted display name (`getFormattedDisplayName`), as vanilla's
/// feedback prints it.
fn formatted(exec: &mut Exec<'_>, name: &str) -> TextComponent {
    exec.state().scoreboard.board.objective(name).map_or_else(
        || TextComponent::text(name.to_owned()),
        formatted_objective_name,
    )
}

fn require_objective(
    state: &ServerState,
    name: &str,
) -> Result<(), plank_brigadier::CommandSyntaxError> {
    if state.scoreboard.board.objective(name).is_some() {
        Ok(())
    } else {
        Err(objective_not_found(name))
    }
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

#[cfg(test)]
mod tests {
    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{Server, args, key};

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

    /// Asserts that argument `index` is the online player `name`'s feedback display
    /// name: its display name with the `show_text` hover
    /// (`ScoreHolder.getFeedbackDisplayName`), never the `show_entity` hover of
    /// `Entity.getDisplayName`.
    fn assert_feedback_holder(
        component: &plank_types::TextComponent,
        index: usize,
        name: &str,
        version: plank_data::GameVersion,
    ) {
        use plank_types::text::HoverEvent;
        let holder = component_arg(component, index);
        assert_eq!(holder.to_plain_string(), name, "{version}: {component:?}");
        match &holder.style.hover_event {
            Some(HoverEvent::ShowText(text)) => {
                assert_eq!(text.to_plain_string(), name, "{version}");
            }
            other => panic!("{version}: holder hover is {other:?}, not show_text"),
        }
    }

    /// Every scoreboard message that names a holder shows the feedback display name
    /// (with the `show_text` hover), for a literal online name as for a selector:
    /// `players set`, `get`, `reset`, `enable`, `list`, `display name` and `display
    /// numberformat`, in both versions.
    #[test]
    fn holder_feedback_uses_the_show_text_hover() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                server.run("scoreboard objectives add points dummy");
                server.run("scoreboard objectives add trig trigger");
                server.chats();
                // set: (formatted objective, holder, value).
                server.run("scoreboard players set Alex points 7");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 1, "Alex", version);
                // get: (holder, score, formatted objective).
                server.run("scoreboard players get Alex points");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 0, "Alex", version);
                // reset: (formatted objective, holder).
                server.run("scoreboard players reset Alex points");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 1, "Alex", version);
                // enable: (formatted objective, holder).
                server.run("scoreboard players enable Alex trig");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 1, "Alex", version);
                // list: the holder's summary is (holder, count).
                server.run("scoreboard players set Alex trig 3");
                server.chats();
                server.run("scoreboard players list Alex");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 0, "Alex", version);
                // display name clear: (holder, formatted objective).
                server.run("scoreboard players display name Alex points");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 0, "Alex", version);
                // display numberformat clear: (holder, formatted objective).
                server.run("scoreboard players display numberformat Alex points");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 0, "Alex", version);
                // A selector resolves through the same feedback name.
                server.run("scoreboard players set @a[limit=1] points 2");
                let chats = server.chats();
                assert_feedback_holder(&chats[0], 1, "Alex", version);
            });
        }
    }

    /// Asserts that argument `index` is the formatted display name of objective `id`
    /// (`Objective.getFormattedDisplayName`): `display` in square brackets with the
    /// objective's name as `show_text` hover.
    fn assert_formatted_objective(
        component: &plank_types::TextComponent,
        index: usize,
        display: &str,
        id: &str,
        version: plank_data::GameVersion,
    ) {
        use plank_types::text::{Content, HoverEvent, TranslationArg};
        let formatted = component_arg(component, index);
        let Content::Translatable { key, args, .. } = &formatted.content else {
            panic!("{version}: not a bracketed objective: {formatted:?}");
        };
        assert_eq!(key, "chat.square_brackets", "{version}");
        match &args[0] {
            TranslationArg::Component(inner) => {
                assert_eq!(inner.to_plain_string(), display, "{version}");
                match &inner.style.hover_event {
                    Some(HoverEvent::ShowText(text)) => {
                        assert_eq!(text.to_plain_string(), id, "{version}");
                    }
                    other => panic!("{version}: objective hover is {other:?}, not show_text"),
                }
            }
            other => panic!("{version}: the objective name is not a component: {other:?}"),
        }
    }

    /// The objectives messages print display names, never the bare id: add, remove,
    /// modify (displayname, rendertype, displayautoupdate) and list use the formatted
    /// display name, setdisplay the raw display name, and the players display
    /// name/numberformat the formatted objective, in both versions.
    #[test]
    fn objective_messages_show_display_names() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                server.run("scoreboard objectives add points dummy");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.add.success",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 0, "points", "points", version);
                // A rename changes the display name, not the id.
                server.run("scoreboard objectives modify points displayname Gold");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.modify.displayname",
                    "{version}"
                );
                assert_eq!(args(&chats[0])[0], "points", "{version}");
                assert_formatted_objective(&chats[0], 1, "Gold", "points", version);
                // Rendertype and displayautoupdate print the formatted name too.
                server.run("scoreboard objectives modify points rendertype hearts");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.modify.rendertype",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 0, "Gold", "points", version);
                server.run("scoreboard objectives modify points displayautoupdate true");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.modify.displayAutoUpdate.enable",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 1, "Gold", "points", version);
                // The same value again prints nothing.
                server.run("scoreboard objectives modify points displayautoupdate true");
                assert!(server.chats().is_empty(), "{version}");
                server.run("scoreboard objectives modify points displayautoupdate false");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.modify.displayAutoUpdate.disable",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 1, "Gold", "points", version);
                // setdisplay prints the raw display name (no brackets).
                server.run("scoreboard objectives setdisplay sidebar points");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.display.set",
                    "{version}"
                );
                assert_eq!(args(&chats[0])[1], "Gold", "{version}");
                // The list holds the formatted names.
                server.run("scoreboard objectives list");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.list.success",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 1, "Gold", "points", version);
                // players display name set: (display, holder, formatted objective).
                server.run("scoreboard players display name Alex points Blue");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.display.name.set.success.single",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 2, "Gold", "points", version);
                // players display numberformat clear: (holder, formatted objective).
                server.run("scoreboard players display numberformat Alex points");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.display.numberFormat.clear.success.single",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 1, "Gold", "points", version);
                // Remove prints the formatted name of the removed objective.
                server.run("scoreboard objectives remove points");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.objectives.remove.success",
                    "{version}"
                );
                assert_formatted_objective(&chats[0], 0, "Gold", "points", version);
            });
        }
    }

    /// The result counters of the players subcommands, through `execute store`, in
    /// both versions: set tracks the set value per holder, add/remove/operation track
    /// each resulting score, enable tracks only the newly unlocked, reset prints the
    /// objective, get returns the score (and fails without one), list returns the
    /// holder's entry count.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one sequential run over every players subcommand"
    )]
    fn players_counters_follow_the_tracker() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                let stored = |server: &Server, objective: &str, holder: &str| {
                    server
                        .state
                        .scoreboard
                        .board
                        .score(objective, holder)
                        .map(|score| score.value)
                };
                server.run("scoreboard objectives add points dummy");
                server.run("scoreboard objectives add trig trigger");
                server.run("scoreboard objectives add other dummy");
                server.chats();

                // set @a 5: result 5 per holder, multiple prints both holders.
                server.run(
                    "execute store result score #res points run scoreboard players set @a points 5",
                );
                assert_eq!(stored(&server, "points", "#res"), Some(10), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.set.success.multiple",
                    "{version}"
                );
                assert_eq!(args(&chats[0])[1], "2", "{version}: {chats:?}");
                assert_eq!(args(&chats[0])[2], "5", "{version}");
                // set @a 0: the non-zero dispatch prints 0 holders and returns 0.
                server.run(
                    "execute store result score #res points run scoreboard players set @a points 0",
                );
                assert_eq!(stored(&server, "points", "#res"), Some(0), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.set.success.multiple",
                    "{version}"
                );
                assert_eq!(args(&chats[0])[1], "0", "{version}: {chats:?}");
                assert_eq!(args(&chats[0])[2], "0", "{version}");
                // set one holder to 7: single form (objective, holder, value), result 7.
                server.run("execute store result score #res points run scoreboard players set Alex points 7");
                assert_eq!(stored(&server, "points", "#res"), Some(7), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.set.success.single",
                    "{version}"
                );
                assert_eq!(args(&chats[0]).len(), 3, "{version}: {chats:?}");
                assert_eq!(args(&chats[0])[1], "Alex", "{version}");
                assert_eq!(args(&chats[0])[2], "7", "{version}");
                // add @a 1: Alex 8, Bravo 1, result is the sum of the resulting scores.
                server.run(
                    "execute store result score #res points run scoreboard players add @a points 1",
                );
                assert_eq!(stored(&server, "points", "#res"), Some(9), "{version}");
                server.chats();
                // add Alex 5: result is Alex's resulting 13, printed in the single form.
                server.run("execute store result score #res points run scoreboard players add Alex points 5");
                assert_eq!(stored(&server, "points", "#res"), Some(13), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.add.success.single",
                    "{version}"
                );
                assert_eq!(args(&chats[0])[0], "5", "{version}");
                assert_eq!(args(&chats[0])[2], "Alex", "{version}");
                assert_eq!(args(&chats[0])[3], "13", "{version}: {chats:?}");
                // remove @a 2: Alex 11, Bravo -1, result 10.
                server.run("execute store result score #res points run scoreboard players remove @a points 2");
                assert_eq!(stored(&server, "points", "#res"), Some(10), "{version}");
                server.chats();
                // operation @a += #b (10): Alex 21, Bravo 9, result 30.
                server.run("scoreboard players set #b points 10");
                server.run("execute store result score #res points run scoreboard players operation @a points += #b points");
                assert_eq!(stored(&server, "points", "#res"), Some(30), "{version}");
                server.chats();
                // reset one objective: the message prints objective and holder.
                server.run("execute store result score #res points run scoreboard players reset Alex points");
                assert_eq!(stored(&server, "points", "#res"), Some(1), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.reset.specific.single",
                    "{version}"
                );
                assert_eq!(args(&chats[0]).len(), 2, "{version}: {chats:?}");
                assert_eq!(args(&chats[0])[1], "Alex", "{version}");
                // enable: the first unlock counts, the second fails, unlocking @a
                // counts only the still-locked Bravo.
                server.run(
                    "execute store result score #res trig run scoreboard players enable Alex trig",
                );
                assert_eq!(stored(&server, "trig", "#res"), Some(1), "{version}");
                server.chats();
                server.run(
                    "execute store success score #res trig run scoreboard players enable Alex trig",
                );
                assert_eq!(stored(&server, "trig", "#res"), Some(0), "{version}");
                assert_eq!(
                    server.only_key(),
                    "commands.scoreboard.players.enable.failed",
                    "{version}"
                );
                server.run(
                    "execute store result score #res trig run scoreboard players enable @a trig",
                );
                assert_eq!(stored(&server, "trig", "#res"), Some(1), "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.scoreboard.players.enable.success.single",
                    "{version}"
                );
                assert_eq!(args(&chats[0])[1], "Bravo", "{version}: {chats:?}");
                // get returns the score; without a score it is the get.null error.
                server.run("scoreboard players set Alex points 5");
                server.chats();
                server.run(
                    "execute store result score #res points run scoreboard players get Alex points",
                );
                assert_eq!(stored(&server, "points", "#res"), Some(5), "{version}");
                server.chats();
                server.run("execute store success score #res points run scoreboard players get Bravo other");
                assert_eq!(stored(&server, "points", "#res"), Some(0), "{version}");
                assert_eq!(
                    server.only_key(),
                    "commands.scoreboard.players.get.null",
                    "{version}"
                );
                // list for one holder returns its entry count (points and trig here).
                server
                    .run("execute store result score #res points run scoreboard players list Alex");
                assert_eq!(stored(&server, "points", "#res"), Some(2), "{version}");
                server.chats();
            });
        }
    }
}
