//! `/time` (level 2; vanilla `TimeCommand`, the 26.x clock-based command).
//!
//! The clock is the default clock of the source's dimension (`commands.time.no_default_clock`
//! without one) or, after `of <clock: resource(world_clock)>`, the named clock. Under either:
//!
//! * `set <time: time>`: already there → `commands.time.set.already_at_time` (clock, ticks);
//!   else `commands.time.set.absolute` (clock, ticks), broadcast; result: the ticks.
//! * `set <timemarker: resource_location>` (suggests the clock's command markers): unknown →
//!   `commands.time.no_time_marker_found` (marker, clock); already at it →
//!   `commands.time.set.already_at_time_marker` (clock, marker); else
//!   `commands.time.set.time_marker` (clock, marker), broadcast. Result: the wrapped total.
//! * `add <time: time(min MIN)>`: `commands.time.set.absolute` (clock, new total), broadcast.
//! * `pause` / `resume`: `commands.time.pause.already_paused` / `.already_running`, else
//!   `commands.time.pause` / `commands.time.resume` (clock), broadcast; result 1.
//! * `rate <rate: float 1e-5..1000>`: `commands.time.rate.already_same` (clock, rate), else
//!   `commands.time.rate` (clock, rate), broadcast; result 1.
//! * `query time`: `commands.time.query.absolute` (clock, total), source only.
//! * `query <timeline: resource(timeline)> [repetition]` (suggests the clock's timelines):
//!   another clock's timeline → `commands.time.wrong_timeline_for_clock` (timeline, clock);
//!   else `commands.time.query.timeline` (timeline, ticks) or
//!   `commands.time.query.timeline.repetitions` (timeline, count), source only.
//!
//! Only the default form has `query gametime` (`commands.time.query.gametime`). Query results
//! are `wrapTime` of the value (`ticks % Integer.MAX_VALUE`). Numbers are sent as numeric
//! arguments like vanilla's: totals and timeline values as `Long`, a tick argument as `Int`,
//! the rate as `Float`.

use plank_brigadier::arguments::{float_range, get_float};
use plank_brigadier::{
    CommandSyntaxError, Requirement, Suggestions, SuggestionsBuilder, argument, literal,
};
use plank_ports::LevelId;
use plank_types::{Identifier, TextComponent};

use crate::game::commands::arguments::{
    IdentifierArgument, ResourceArgument, ResourceRef, TimeArgument, suggest_resources,
};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, CommandResult, CommandSource, Context,
    Exec, command_error_key, command_error_key_with,
};
use crate::game::level::{MoveResult, default_clock, wrap_time};
use crate::game::world_state::timelines;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;
/// `TimeCommand.MAX_CLOCK_RATE`.
const MAX_CLOCK_RATE: f32 = 1000.0;
/// The overworld dimension type, for a source level without a name.
const OVERWORLD_TYPE: &str = "minecraft:overworld";

/// Where a node finds its clock (`TimeCommand.ClockGetter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockFrom {
    /// The default clock of the source's dimension.
    Default,
    /// The `clock` argument.
    Argument,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let base = literal("time").requires(Requirement::Level(LEVEL));
    let base = add_clock_nodes(registry, base, ClockFrom::Default, true);
    let clock = add_clock_nodes(
        registry,
        argument("clock", ResourceArgument::new(registry_id("world_clock"))),
        ClockFrom::Argument,
        false,
    );
    let node = base.then(literal("of").then(clock));
    registry.register(node);
}

fn registry_id(path: &str) -> Identifier {
    Identifier::minecraft(path).unwrap_or_else(|_| unreachable!("a valid registry id"))
}

/// `addClockNodes`; the default form also gets `query gametime` (vanilla merges it into the
/// same `query` literal by registering `time` twice).
fn add_clock_nodes(
    registry: &mut CommandRegistry,
    node: Builder,
    from: ClockFrom,
    with_game_time: bool,
) -> Builder {
    let set = literal("set")
        .then(
            argument("time", TimeArgument::time()).runs(registry, move |context, exec| {
                let clock = clock(context, from)?;
                let ticks = *context.argument::<i32>("time")?;
                set_total_ticks(exec, context.source().level, &clock, ticks)
            }),
        )
        .then(
            argument("timemarker", IdentifierArgument)
                .suggests(move |context, builder| Ok(suggest_time_markers(context, from, builder)))
                .runs(registry, move |context, exec| {
                    let clock = clock(context, from)?;
                    let marker = context.argument::<Identifier>("timemarker")?.to_string();
                    set_time_marker(exec, context.source().level, &clock, &marker)
                }),
        );
    let add = literal("add").then(argument("time", TimeArgument::with_minimum(i32::MIN)).runs(
        registry,
        move |context, exec| {
            let clock = clock(context, from)?;
            let ticks = *context.argument::<i32>("time")?;
            Ok(add_time(exec, context.source().level, &clock, ticks))
        },
    ));
    let pause = literal("pause").runs(registry, move |context, exec| {
        set_paused(exec, context.source().level, &clock(context, from)?, true)
    });
    let resume = literal("resume").runs(registry, move |context, exec| {
        set_paused(exec, context.source().level, &clock(context, from)?, false)
    });
    let rate = literal("rate").then(argument("rate", float_range(1.0e-5, MAX_CLOCK_RATE)).runs(
        registry,
        move |context, exec| {
            let clock = clock(context, from)?;
            set_rate(
                exec,
                context.source().level,
                &clock,
                get_float(context, "rate")?,
            )
        },
    ));
    let timeline = argument("timeline", ResourceArgument::new(registry_id("timeline")))
        .suggests(move |context, builder| Ok(suggest_timelines(context, from, builder)))
        .runs(registry, move |context, exec| {
            let clock = clock(context, from)?;
            query_timeline(context, exec, &clock, false)
        })
        .then(literal("repetition").runs(registry, move |context, exec| {
            let clock = clock(context, from)?;
            query_timeline(context, exec, &clock, true)
        }));
    let mut query = literal("query")
        .then(literal("time").runs(registry, move |context, exec| {
            Ok(query_time(
                exec,
                context.source().level,
                &clock(context, from)?,
            ))
        }))
        .then(timeline);
    if with_game_time {
        query = query.then(literal("gametime").runs(registry, |context, exec| {
            Ok(query_game_time(exec, context.source().level))
        }));
    }
    node.then(set)
        .then(add)
        .then(pause)
        .then(resume)
        .then(rate)
        .then(query)
}

/// The default clock of the source's dimension (`getDefaultClock`): the dimension type's
/// `default_clock`, or `commands.time.no_default_clock` naming that dimension type.
fn default_clock_of(source: &CommandSource) -> Result<String, CommandSyntaxError> {
    let dimension_type = source.level.name().unwrap_or(OVERWORLD_TYPE);
    default_clock(dimension_type).ok_or_else(|| {
        command_error_key(
            "commands.time.no_default_clock",
            vec![TextComponent::text(dimension_type)],
        )
    })
}

/// The clock a node works on, as its registered name (`minecraft:overworld`).
fn clock(context: &Context, from: ClockFrom) -> Result<String, CommandSyntaxError> {
    match from {
        ClockFrom::Default => default_clock_of(context.source()),
        ClockFrom::Argument => Ok(context.argument::<ResourceRef>("clock")?.id.to_string()),
    }
}

fn text(value: impl std::fmt::Display) -> TextComponent {
    TextComponent::text(value.to_string())
}

fn suggest_time_markers(
    context: &Context,
    from: ClockFrom,
    mut builder: SuggestionsBuilder,
) -> Suggestions {
    if let Ok(clock) = clock(context, from) {
        suggest_resources(timelines::command_time_markers(&clock), &mut builder);
    }
    builder.build()
}

fn suggest_timelines(
    context: &Context,
    from: ClockFrom,
    mut builder: SuggestionsBuilder,
) -> Suggestions {
    if let Ok(clock) = clock(context, from) {
        let ids = timelines::timelines()
            .iter()
            .filter(|timeline| timeline.clock == clock)
            .map(|timeline| timeline.id.as_str());
        suggest_resources(ids, &mut builder);
    }
    builder.build()
}

fn total_ticks(exec: &mut Exec<'_>, level: LevelId, clock: &str) -> i64 {
    exec.state()
        .clock_total_ticks(level, clock)
        .unwrap_or_default()
}

fn query_game_time(exec: &mut Exec<'_>, level: LevelId) -> CommandResult {
    let game_time = exec.state().game_time_in(level);
    exec.success(
        TextComponent::translatable_with("commands.time.query.gametime", vec![game_time.into()]),
        false,
    );
    wrap_time(game_time).into()
}

fn query_time(exec: &mut Exec<'_>, level: LevelId, clock: &str) -> CommandResult {
    let total = total_ticks(exec, level, clock);
    exec.success(
        TextComponent::translatable_with(
            "commands.time.query.absolute",
            vec![clock.into(), total.into()],
        ),
        false,
    );
    wrap_time(total).into()
}

fn query_timeline(
    context: &Context,
    exec: &mut Exec<'_>,
    clock: &str,
    repetitions: bool,
) -> CommandOutcome {
    let level = context.source().level;
    let timeline = context.argument::<ResourceRef>("timeline")?.id.to_string();
    let belongs = timelines::timeline(&timeline).is_some_and(|t| t.clock == clock);
    if !belongs {
        return Err(command_error_key(
            "commands.time.wrong_timeline_for_clock",
            vec![text(&timeline), text(clock)],
        ));
    }
    let (key, value) = if repetitions {
        let count = exec
            .state()
            .timeline_repetitions(level, &timeline)
            .unwrap_or_default();
        ("commands.time.query.timeline.repetitions", i64::from(count))
    } else {
        let ticks = exec
            .state()
            .timeline_ticks(level, &timeline)
            .unwrap_or_default();
        ("commands.time.query.timeline", ticks)
    };
    exec.success(
        TextComponent::translatable_with(key, vec![timeline.clone().into(), value.into()]),
        false,
    );
    Ok(wrap_time(value).into())
}

fn set_total_ticks(exec: &mut Exec<'_>, level: LevelId, clock: &str, ticks: i32) -> CommandOutcome {
    if total_ticks(exec, level, clock) == i64::from(ticks) {
        return Err(command_error_key_with(
            "commands.time.set.already_at_time",
            vec![clock.into(), ticks.into()],
        ));
    }
    exec.state()
        .set_clock_total_ticks(level, clock, i64::from(ticks));
    exec.success(
        TextComponent::translatable_with(
            "commands.time.set.absolute",
            vec![clock.into(), i64::from(ticks).into()],
        ),
        true,
    );
    Ok(ticks.into())
}

fn add_time(exec: &mut Exec<'_>, level: LevelId, clock: &str, ticks: i32) -> CommandResult {
    exec.state().add_clock_ticks(level, clock, ticks);
    let total = total_ticks(exec, level, clock);
    exec.success(
        TextComponent::translatable_with(
            "commands.time.set.absolute",
            vec![clock.into(), total.into()],
        ),
        true,
    );
    wrap_time(total).into()
}

fn set_time_marker(
    exec: &mut Exec<'_>,
    level: LevelId,
    clock: &str,
    marker: &str,
) -> CommandOutcome {
    let result = exec
        .state()
        .move_clock_to_time_marker(level, clock, marker)
        .unwrap_or(MoveResult::NoTimeMarkerFound);
    match result {
        MoveResult::NoTimeMarkerFound => Err(command_error_key(
            "commands.time.no_time_marker_found",
            vec![text(marker), text(clock)],
        )),
        MoveResult::NotMoved => Err(command_error_key(
            "commands.time.set.already_at_time_marker",
            vec![text(clock), text(marker)],
        )),
        MoveResult::Moved => {
            exec.success(
                TextComponent::translatable(
                    "commands.time.set.time_marker",
                    vec![text(clock), text(marker)],
                ),
                true,
            );
            Ok(wrap_time(total_ticks(exec, level, clock)).into())
        }
    }
}

fn set_paused(exec: &mut Exec<'_>, level: LevelId, clock: &str, paused: bool) -> CommandOutcome {
    let (_, current) = exec
        .state()
        .clock_rate_and_paused(level, clock)
        .unwrap_or((1.0, false));
    if current == paused {
        let key = if paused {
            "commands.time.pause.already_paused"
        } else {
            "commands.time.pause.already_running"
        };
        return Err(command_error_key(key, vec![text(clock)]));
    }
    exec.state().set_clock_paused(level, clock, paused);
    let key = if paused {
        "commands.time.pause"
    } else {
        "commands.time.resume"
    };
    exec.success(TextComponent::translatable(key, vec![text(clock)]), true);
    Ok(1.into())
}

fn set_rate(exec: &mut Exec<'_>, level: LevelId, clock: &str, rate: f32) -> CommandOutcome {
    let (current, _) = exec
        .state()
        .clock_rate_and_paused(level, clock)
        .unwrap_or((1.0, false));
    #[allow(clippy::float_cmp, reason = "vanilla compares the floats exactly")]
    let same = current == rate;
    if same {
        return Err(command_error_key_with(
            "commands.time.rate.already_same",
            vec![clock.into(), rate.into()],
        ));
    }
    exec.state().set_clock_rate(level, clock, rate);
    exec.success(
        TextComponent::translatable_with("commands.time.rate", vec![clock.into(), rate.into()]),
        true,
    );
    Ok(1.into())
}
