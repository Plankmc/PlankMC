//! `/tick` (level 3; vanilla `TickCommand`).
//!
//! * `tick query`: the status line (`commands.tick.status.sprinting|frozen|lagging|running`),
//!   then `commands.tick.query.rate.sprinting` (rate, average ms) or `.rate.running` (rate,
//!   average ms, target ms), then `commands.tick.query.percentiles` (P50, P95, P99, sample
//!   count), all to the source only and formatted `%.1f`; the result is `(int)` of the rate.
//! * `tick rate <rate: float 1..10000>`: `commands.tick.rate.success` (`%.1f`), broadcast;
//!   result `(int) rate`.
//! * `tick step [<time: time(min 1)>]`: only while frozen (`commands.tick.step.fail`);
//!   `commands.tick.step.success` (ticks), broadcast. `tick step stop`:
//!   `commands.tick.step.stop.success` / `.fail`.
//! * `tick sprint <time: time(min 1)>`: `commands.tick.sprint.stop.success` first when a
//!   sprint was interrupted, then `commands.tick.status.sprinting`, both broadcast; the
//!   finished sprint reports `commands.tick.sprint.report` from the server source.
//!   `tick sprint stop`: `commands.tick.sprint.stop.success` / `.fail`.
//! * `tick freeze` / `tick unfreeze`: `commands.tick.status.frozen` / `.running`, broadcast;
//!   results 1 / 0.

use plank_brigadier::arguments::{float_range, get_float};
use plank_brigadier::{Requirement, Suggestions, SuggestionsBuilder, argument, literal};
use plank_types::TextComponent;

use crate::game::commands::arguments::{TimeArgument, suggest_strings};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::tick_rate::{TickStatus, format_rate};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;
/// `TickCommand.MAX_TICKRATE`.
const MAX_TICK_RATE: f32 = 10_000.0;

pub(super) fn register(registry: &mut CommandRegistry) {
    let query = literal("query").runs(registry, |_, exec| Ok(query(exec).into()));
    let rate = literal("rate").then(
        argument("rate", float_range(1.0, MAX_TICK_RATE))
            .suggests(|_, builder| Ok(suggest(&["20"], builder)))
            .runs(registry, set_rate),
    );
    let step = literal("step")
        .runs(registry, |_, exec| step(exec, 1))
        .then(literal("stop").runs(registry, |_, exec| stop_stepping(exec)))
        .then(
            argument("time", TimeArgument::with_minimum(1))
                .suggests(|_, builder| Ok(suggest(&["1t", "1s"], builder)))
                .runs(registry, |context, exec| {
                    let ticks = *context.argument::<i32>("time")?;
                    step(exec, ticks)
                }),
        );
    let sprint = literal("sprint")
        .then(literal("stop").runs(registry, |_, exec| stop_sprinting(exec)))
        .then(
            argument("time", TimeArgument::with_minimum(1))
                .suggests(|_, builder| Ok(suggest(&["60s", "1d", "3d"], builder)))
                .runs(registry, |context, exec| {
                    let ticks = *context.argument::<i32>("time")?;
                    Ok(sprint(exec, ticks).into())
                }),
        );
    let unfreeze = literal("unfreeze").runs(registry, |_, exec| Ok(set_freeze(exec, false).into()));
    let freeze = literal("freeze").runs(registry, |_, exec| Ok(set_freeze(exec, true).into()));
    let node = literal("tick")
        .requires(Requirement::Level(LEVEL))
        .then(query)
        .then(rate)
        .then(step)
        .then(sprint)
        .then(unfreeze)
        .then(freeze);
    registry.register(node);
}

/// `SharedSuggestionProvider.suggest(values, builder)`.
fn suggest(values: &[&str], mut builder: SuggestionsBuilder) -> Suggestions {
    suggest_strings(values, &mut builder);
    builder.build()
}

fn translatable(key: &str, args: Vec<String>) -> TextComponent {
    TextComponent::translatable(key, args.into_iter().map(TextComponent::text).collect())
}

fn set_rate(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let rate = get_float(context, "rate")?;
    exec.state().set_tick_rate(rate);
    exec.success(
        translatable("commands.tick.rate.success", vec![format_rate(rate)]),
        true,
    );
    // Java's `(int) rate`.
    #[allow(clippy::cast_possible_truncation)]
    let result = rate as i32;
    Ok(result.into())
}

fn query(exec: &mut Exec<'_>) -> i32 {
    let query = exec.state().tick_query();
    exec.success(translatable(query.status.key(), vec![]), false);
    if query.status == TickStatus::Sprinting {
        exec.success(
            translatable(
                "commands.tick.query.rate.sprinting",
                vec![query.rate.clone(), query.busy_ms.clone()],
            ),
            false,
        );
    } else {
        exec.success(
            translatable(
                "commands.tick.query.rate.running",
                vec![
                    query.rate.clone(),
                    query.busy_ms.clone(),
                    query.target_ms.clone(),
                ],
            ),
            false,
        );
    }
    let [p50, p95, p99] = query.percentiles.clone();
    exec.success(
        TextComponent::translatable_with(
            "commands.tick.query.percentiles",
            vec![
                p50.into(),
                p95.into(),
                p99.into(),
                i32::try_from(query.sample_count).unwrap_or(i32::MAX).into(),
            ],
        ),
        false,
    );
    query.result
}

fn sprint(exec: &mut Exec<'_>, ticks: i32) -> i32 {
    if exec.state().tick_sprint(ticks) {
        exec.success(
            translatable("commands.tick.sprint.stop.success", vec![]),
            true,
        );
    }
    exec.success(translatable("commands.tick.status.sprinting", vec![]), true);
    1
}

fn set_freeze(exec: &mut Exec<'_>, freeze: bool) -> i32 {
    exec.state().tick_freeze(freeze);
    let status = if freeze {
        TickStatus::Frozen
    } else {
        TickStatus::Running
    };
    exec.success(translatable(status.key(), vec![]), true);
    i32::from(freeze)
}

fn step(exec: &mut Exec<'_>, ticks: i32) -> CommandOutcome {
    if !exec.state().tick_step(ticks) {
        return Err(command_error_key("commands.tick.step.fail", vec![]));
    }
    exec.success(
        TextComponent::translatable_with("commands.tick.step.success", vec![ticks.into()]),
        true,
    );
    Ok(1.into())
}

fn stop_stepping(exec: &mut Exec<'_>) -> CommandOutcome {
    if !exec.state().tick_stop_stepping() {
        return Err(command_error_key("commands.tick.step.stop.fail", vec![]));
    }
    exec.success(
        translatable("commands.tick.step.stop.success", vec![]),
        true,
    );
    Ok(1.into())
}

fn stop_sprinting(exec: &mut Exec<'_>) -> CommandOutcome {
    if !exec.state().tick_stop_sprinting() {
        return Err(command_error_key("commands.tick.sprint.stop.fail", vec![]));
    }
    exec.success(
        translatable("commands.tick.sprint.stop.success", vec![]),
        true,
    );
    Ok(1.into())
}
