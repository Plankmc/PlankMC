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
use plank_protocol::packets::play::{ResetScore, SetDisplayObjective};
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common;
use crate::game::ServerState;
use crate::game::commands::arguments::{
    ComponentArgument, ObjectiveArgument, ObjectiveCriteriaArgument, OperationArgument,
    ParsedComponent, ScoreHolderArgument, ScoreHolderName, ScoreboardSlotArgument, StyleArgument,
    score_holder_names, score_holder_suggestions,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::scoreboard::{auto_update_score_display, formatted_objective_name, score_packet};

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
        // `ObjectiveCriteria.getDefaultRenderType`: health draws hearts.
        render_type: if criteria == "health" {
            RenderType::Hearts
        } else {
            RenderType::Integer
        },
        display_auto_update: false,
        number_format: None,
    };
    exec.state()
        .scoreboard_change()
        .add_objective(objective.clone());
    // `onObjectiveAdded` sends no packet; the objective's add packet goes out when a
    // display slot starts tracking it.
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.add.success",
            vec![formatted_objective_name(&objective)],
        ),
        true,
    );
    let count = i32::try_from(exec.state().scoreboard.board.objectives_count()).unwrap_or(i32::MAX);
    Ok(count.into())
}

fn objective_remove(exec: &mut Exec<'_>, name: &str) -> CommandOutcome {
    let was_tracked = exec.state().objective_is_tracked(name);
    let formatted = exec.state().scoreboard.board.objective(name).map_or_else(
        || TextComponent::text(name.to_owned()),
        formatted_objective_name,
    );
    if exec
        .state()
        .scoreboard_change()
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
    if was_tracked {
        exec.state().stop_tracking_objective(name);
    }
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.remove.success",
            vec![formatted],
        ),
        true,
    );
    let count = i32::try_from(exec.state().scoreboard.board.objectives_count()).unwrap_or(i32::MAX);
    Ok(count.into())
}

fn objective_set_display_name(
    exec: &mut Exec<'_>,
    name: &str,
    display_name: TextComponent,
) -> CommandOutcome {
    let Some(current) = exec
        .state()
        .scoreboard
        .board
        .objective(name)
        .map(|objective| objective.display_name.clone())
    else {
        return Err(objective_not_found(name));
    };
    if current == display_name {
        return Ok(0.into());
    }
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.display_name = display_name;
        objective.clone()
    };
    exec.state().broadcast_objective_change(&objective);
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
    Ok(0.into())
}

fn objective_set_render_type(
    exec: &mut Exec<'_>,
    name: &str,
    render_type: RenderType,
) -> CommandOutcome {
    let Some(current) = exec
        .state()
        .scoreboard
        .board
        .objective(name)
        .map(|objective| objective.render_type)
    else {
        return Err(objective_not_found(name));
    };
    if current == render_type {
        return Ok(0.into());
    }
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.render_type = render_type;
        objective.clone()
    };
    exec.state().broadcast_objective_change(&objective);
    exec.success(
        TextComponent::translatable(
            "commands.scoreboard.objectives.modify.rendertype",
            vec![formatted_objective_name(&objective)],
        ),
        true,
    );
    Ok(0.into())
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
    exec.state().broadcast_objective_change(&objective);
    let key = if objective.number_format.is_some() {
        "commands.scoreboard.objectives.modify.objectiveFormat.set"
    } else {
        "commands.scoreboard.objectives.modify.objectiveFormat.clear"
    };
    exec.success(
        TextComponent::translatable(key, vec![TextComponent::text(name.to_owned())]),
        true,
    );
    Ok(0.into())
}

fn objective_set_display_auto_update(
    exec: &mut Exec<'_>,
    name: &str,
    value: bool,
) -> CommandOutcome {
    let Some(current) = exec
        .state()
        .scoreboard
        .board
        .objective(name)
        .map(|objective| objective.display_auto_update)
    else {
        return Err(objective_not_found(name));
    };
    if current == value {
        return Ok(0.into());
    }
    let objective = {
        let Some(objective) = exec.state().scoreboard_change().objective_mut(name) else {
            return Err(objective_not_found(name));
        };
        objective.display_auto_update = value;
        objective.clone()
    };
    exec.state().broadcast_objective_change(&objective);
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
        .scoreboard
        .board
        .display(slot)
        .map(str::to_owned);
    if previous.as_deref() == objective {
        let key = if objective.is_some() {
            "commands.scoreboard.objectives.display.alreadySet"
        } else {
            "commands.scoreboard.objectives.display.alreadyEmpty"
        };
        return Err(command_error_key_with(key, Vec::new()));
    }
    // `ServerScoreboard.setDisplayObjective`'s tracking packets (the slot packet for the
    // old objective while it stays tracked, its stop-tracking packets when it leaves, and
    // the new objective's start-tracking packets when it was not tracked yet — the slot
    // packet again when it already was).
    let new_tracked = objective.is_some_and(|name| exec.state().objective_is_tracked(name));
    exec.state()
        .scoreboard_change()
        .set_display(slot, objective.map(str::to_owned));
    if let Some(old) = &previous {
        if exec.state().objective_is_tracked(old) {
            exec.state().broadcast_scoreboard(&SetDisplayObjective {
                slot: packet_slot(slot),
                objective: objective.unwrap_or_default().to_owned(),
            });
        } else {
            exec.state().stop_tracking_objective(old);
        }
    }
    if let Some(objective) = objective {
        if new_tracked {
            exec.state().broadcast_scoreboard(&SetDisplayObjective {
                slot: packet_slot(slot),
                objective: objective.to_owned(),
            });
        } else {
            exec.state().start_tracking_objective(objective);
        }
        let display_name = exec
            .state()
            .scoreboard
            .board
            .objective(objective)
            .map_or_else(
                || TextComponent::text(objective.to_owned()),
                |o| o.display_name.clone(),
            );
        exec.success(
            TextComponent::translatable(
                "commands.scoreboard.objectives.display.set",
                vec![TextComponent::text(slot.name()), display_name],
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
    Ok(0.into())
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
fn players_tree(registry: &mut CommandRegistry) -> Builder {
    let suggest_holders = score_holder_suggestions();

    let set = score_command(registry, "set", |score, value| score.value = value, false);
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
                    let holders = holders_with(context, exec, "target", false)?;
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
                    let mut result = 0;
                    for holder in &holders {
                        // Vanilla errors on a holder with no score (`getScore`).
                        let Some(score) = exec
                            .state()
                            .scoreboard
                            .board
                            .score(&objective, &holder.name)
                        else {
                            return Err(command_error_key_with(
                                "commands.scoreboard.players.get.null",
                                vec![
                                    TextComponent::text(objective.clone()).into(),
                                    holder.display.clone().into(),
                                ],
                            ));
                        };
                        let score = score.value;
                        result = score;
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
                    }
                    Ok(result.into())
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
                        // Unlocking creates the score when missing (a fresh score is
                        // locked), and only holders actually unlocked are tracked; nobody
                        // newly enabled is the `enable.failed` error. A score created
                        // here is sent to the objective's viewers when it unlocks
                        // (`ScoreAccess.setLocked` with `requiresSync`).
                        let mut tracker = Tracker::new();
                        let mut fresh = Vec::new();
                        for (index, holder) in holders.iter().enumerate() {
                            let existed = exec
                                .state()
                                .scoreboard
                                .board
                                .score(&objective, &holder.name)
                                .is_some();
                            let Some(score) = exec
                                .state()
                                .scoreboard_change()
                                .score_mut(&objective, &holder.name)
                            else {
                                continue;
                            };
                            if score.locked {
                                score.locked = false;
                                tracker.track(index, 1);
                                if !existed {
                                    fresh.push(crate::game::scoreboard::score_packet(
                                        &holder.name,
                                        &objective,
                                        score,
                                    ));
                                }
                            }
                        }
                        for packet in &fresh {
                            exec.state().broadcast_score(packet);
                        }
                        if tracker.display_count(false) == 0 {
                            return Err(command_error_key_with(
                                "commands.scoreboard.players.enable.failed",
                                Vec::new(),
                            ));
                        }
                        let formatted = formatted_objective(exec.state(), &objective);
                        let message = match tracker.single(false) {
                            Some(index) => TextComponent::translatable_with(
                                "commands.scoreboard.players.enable.success.single",
                                vec![formatted.into(), holders[index].display.clone().into()],
                            ),
                            None => TextComponent::translatable_with(
                                "commands.scoreboard.players.enable.success.multiple",
                                vec![formatted.into(), tracker.display_count(false).into()],
                            ),
                        };
                        exec.success(message, true);
                        Ok(tracker.total.into())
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
                    let holders = holders_with(context, exec, "target", false)?;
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
/// `Objective.getFormattedDisplayName` of the named objective (the plain name when the
/// objective is gone, which the callers have already refused).
fn formatted_objective(state: &crate::game::ServerState, objective: &str) -> TextComponent {
    state.scoreboard.board.objective(objective).map_or_else(
        || TextComponent::text(objective.to_owned()),
        formatted_objective_name,
    )
}

fn holders(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Vec<ScoreHolderName>, plank_brigadier::CommandSyntaxError> {
    holders_with(context, exec, name, true)
}

/// Like [`holders`] with the wildcard supplier vanilla's command uses: tracked players, or
/// the empty supplier of `get` and `list <target>` (where `*` is an error).
fn holders_with(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
    wildcard: bool,
) -> Result<Vec<ScoreHolderName>, plank_brigadier::CommandSyntaxError> {
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    score_holder_names(
        context,
        &source,
        &StateWorld::new(state),
        &entities,
        name,
        wildcard,
    )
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

/// Vanilla's `CommandResponseTracker`: the summed tracked values (the command result), the
/// single element in scope, and the counts its feedback dispatches report. `any` selects
/// between all elements (`ElementType.ANY`) and only the nonzero ones (`NON_ZERO`).
struct Tracker {
    total: i32,
    only: Option<usize>,
    count: i32,
    only_nonzero: Option<usize>,
    nonzero_count: i32,
}

impl Tracker {
    fn new() -> Self {
        Self {
            total: 0,
            only: None,
            count: 0,
            only_nonzero: None,
            nonzero_count: 0,
        }
    }

    fn track(&mut self, index: usize, value: i32) {
        self.total = self.total.wrapping_add(value);
        self.count += 1;
        self.only = (self.count == 1).then_some(index);
        if value != 0 {
            self.nonzero_count += 1;
            self.only_nonzero = (self.nonzero_count == 1).then_some(index);
        }
    }

    /// The holder index the single-element feedback names, when there is exactly one in
    /// scope.
    fn single(&self, any: bool) -> Option<usize> {
        if any { self.only } else { self.only_nonzero }
    }

    /// The count the multiple-element feedback reports.
    fn display_count(&self, any: bool) -> i32 {
        if any { self.count } else { self.nonzero_count }
    }
}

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
                        require_writable_objective(exec.state(), &objective)?;
                        // The tracker sums what vanilla tracks: the set value per holder for
                        // `set`, the new score per holder for `add` and `remove`; `set`
                        // dispatches on nonzero elements, the others on any.
                        let any = name != "set";
                        let auto_update = exec
                            .state()
                            .scoreboard
                            .board
                            .objective(&objective)
                            .is_some_and(|o| o.display_auto_update);
                        let mut tracker = Tracker::new();
                        for (index, holder) in holders.iter().enumerate() {
                            let Some(score) = exec
                                .state()
                                .scoreboard_change()
                                .score_mut(&objective, &holder.name)
                            else {
                                continue;
                            };
                            // `ScoreAccess.set`: the display auto-update comes first.
                            auto_update_score_display(
                                score,
                                auto_update,
                                holder.display_name.as_ref(),
                            );
                            apply(score, value);
                            let score = score.clone();
                            tracker.track(index, if name == "set" { value } else { score.value });
                            exec.state().broadcast_score(&score_packet(
                                &holder.name,
                                &objective,
                                &score,
                            ));
                        }
                        let formatted = formatted_objective(exec.state(), &objective);
                        let message = if let Some(index) = tracker.single(any) {
                            let only = &holders[index];
                            let args = if name == "set" {
                                vec![formatted.into(), only.display.clone().into(), value.into()]
                            } else {
                                vec![
                                    value.into(),
                                    formatted.into(),
                                    only.display.clone().into(),
                                    tracker.total.into(),
                                ]
                            };
                            TextComponent::translatable_with(
                                format!("commands.scoreboard.players.{name}.success.single"),
                                args,
                            )
                        } else {
                            let args = if name == "set" {
                                vec![
                                    formatted.into(),
                                    tracker.display_count(any).into(),
                                    value.into(),
                                ]
                            } else {
                                vec![
                                    value.into(),
                                    formatted.into(),
                                    tracker.display_count(any).into(),
                                ]
                            };
                            TextComponent::translatable_with(
                                format!("commands.scoreboard.players.{name}.success.multiple"),
                                args,
                            )
                        };
                        exec.success(message, true);
                        Ok(tracker.total.into())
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
        if let Some(objective) = objective {
            // `onPlayerScoreRemoved`: the reset packet only for a tracked objective.
            let removed = exec
                .state()
                .scoreboard_change()
                .remove_score(objective, &target.name)
                .is_some();
            if removed && exec.state().objective_is_tracked(objective) {
                exec.state().broadcast_scoreboard(&ResetScore {
                    owner: target.name.clone(),
                    objective: Some(objective.to_owned()),
                });
            }
        } else {
            // `onPlayerRemoved`: one whole-holder reset packet when anything is tracked.
            let reset = exec.state().scoreboard_change().reset_scores(&target.name);
            if !reset.is_empty() && exec.state().any_objective_tracked() {
                exec.state().broadcast_scoreboard(&ResetScore {
                    owner: target.name.clone(),
                    objective: None,
                });
            }
        }
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match objective {
        Some(objective) => {
            let formatted = formatted_objective(exec.state(), objective);
            match targets.as_slice() {
                [only] => TextComponent::translatable_with(
                    "commands.scoreboard.players.reset.specific.single",
                    vec![formatted.into(), only.display.clone().into()],
                ),
                _ => TextComponent::translatable_with(
                    "commands.scoreboard.players.reset.specific.multiple",
                    vec![count.into(), formatted.into()],
                ),
            }
        }
        None => match targets.as_slice() {
            [only] => TextComponent::translatable(
                "commands.scoreboard.players.reset.all.single",
                vec![only.display.clone()],
            ),
            _ => TextComponent::translatable_with(
                "commands.scoreboard.players.reset.all.multiple",
                vec![count.into()],
            ),
        },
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
    require_writable_objective(exec.state(), &objective)?;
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
    // official floor division and positive modulo, and every arithmetic wraps. The
    // tracker sums each target's final score.
    let target_auto_update = exec
        .state()
        .scoreboard
        .board
        .objective(&objective)
        .is_some_and(|o| o.display_auto_update);
    let source_auto_update = exec
        .state()
        .scoreboard
        .board
        .objective(&source_objective)
        .is_some_and(|o| o.display_auto_update);
    let mut total = 0i32;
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
            // `ScoreAccess.set`: the display auto-update comes first.
            let display_changed =
                auto_update_score_display(score, target_auto_update, target.display_name.as_ref());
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
            if !existed || value != previous || display_changed {
                let snapshot = score.clone();
                exec.state()
                    .broadcast_score(&score_packet(&target.name, &objective, &snapshot));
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
                    let source_display_changed = auto_update_score_display(
                        source_score,
                        source_auto_update,
                        source_holder.display_name.as_ref(),
                    );
                    let old = std::mem::replace(&mut source_score.value, previous);
                    if !source_existed || old != previous || source_display_changed {
                        let packet =
                            score_packet(&source_holder.name, &source_objective, source_score);
                        exec.state().broadcast_score(&packet);
                    }
                }
            }
        }
        let final_value = exec
            .state()
            .scoreboard
            .board
            .score(&objective, &target.name)
            .map_or(0, |score| score.value);
        total = total.wrapping_add(final_value);
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let formatted = formatted_objective(exec.state(), &objective);
    let message = match targets.as_slice() {
        [only] => TextComponent::translatable_with(
            "commands.scoreboard.players.operation.success.single",
            vec![formatted.into(), only.display.clone().into(), total.into()],
        ),
        _ => TextComponent::translatable_with(
            "commands.scoreboard.players.operation.success.multiple",
            vec![formatted.into(), count.into()],
        ),
    };
    exec.success(message, true);
    Ok(total.into())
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
        exec.state()
            .broadcast_score(&score_packet(&holder.name, &objective, &score));
        count += 1;
    }
    let formatted = formatted_objective(exec.state(), &objective);
    let message = match (display, holders.as_slice()) {
        (Some(display), [only]) => TextComponent::translatable_with(
            "commands.scoreboard.players.display.name.set.success.single",
            vec![
                display.clone().into(),
                only.display.clone().into(),
                formatted.into(),
            ],
        ),
        (Some(display), _) => TextComponent::translatable_with(
            "commands.scoreboard.players.display.name.set.success.multiple",
            vec![display.clone().into(), count.into(), formatted.into()],
        ),
        (None, [only]) => TextComponent::translatable_with(
            "commands.scoreboard.players.display.name.clear.success.single",
            vec![only.display.clone().into(), formatted.into()],
        ),
        (None, _) => TextComponent::translatable_with(
            "commands.scoreboard.players.display.name.clear.success.multiple",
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
        exec.state()
            .broadcast_score(&score_packet(&holder.name, &objective, &score));
        count += 1;
    }
    let verb = if format.is_some() { "set" } else { "clear" };
    let formatted = formatted_objective(exec.state(), &objective);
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
    let holders: Vec<String> = if targets.is_empty() {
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
        let names = join(
            holders
                .iter()
                .map(|h| TextComponent::text(h.clone()))
                .collect(),
        );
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
    let mut result = 0i32;
    for holder in &holders {
        let display = targets
            .iter()
            .find(|target| &target.name == holder)
            .map_or_else(
                || TextComponent::text(holder.clone()),
                |t| t.display.clone(),
            );
        let mut entries = Vec::new();
        let objectives: Vec<String> = exec
            .state()
            .scoreboard
            .board
            .objective_names()
            .map(str::to_owned)
            .collect();
        for objective in objectives {
            let formatted = formatted_objective(exec.state(), &objective);
            if let Some(score) = exec.state().scoreboard.board.score(&objective, holder) {
                let value = score.value;
                entries.push(TextComponent::translatable_with(
                    "commands.scoreboard.players.list.entity.entry",
                    vec![formatted.into(), value.into()],
                ));
            }
        }
        result = i32::try_from(entries.len()).unwrap_or(i32::MAX);
        if entries.is_empty() {
            exec.success(
                TextComponent::translatable(
                    "commands.scoreboard.players.list.entity.empty",
                    vec![display],
                ),
                false,
            );
        } else {
            exec.success(
                TextComponent::translatable_with(
                    "commands.scoreboard.players.list.entity.success",
                    vec![
                        display.into(),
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
    Ok(result.into())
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

/// `ObjectiveArgument.getWritableObjective`: the objective must exist and its criterion must
/// not be read-only (the per-tick criteria), else
/// `arguments.objective.readonly`.
fn require_writable_objective(
    state: &ServerState,
    name: &str,
) -> Result<(), plank_brigadier::CommandSyntaxError> {
    let objective = state
        .scoreboard
        .board
        .objective(name)
        .ok_or_else(|| objective_not_found(name))?;
    let read_only = state.scoreboard.criteria_read_only(&objective.criteria);
    if read_only {
        return Err(command_error_key_with(
            "arguments.objective.readonly",
            vec![TranslationArg::Component(TextComponent::text(
                name.to_owned(),
            ))],
        ));
    }
    Ok(())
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
