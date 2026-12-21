//! `/weather clear|rain|thunder [<duration: time(min 1)>]` (level 2; vanilla
//! `WeatherCommand`).
//!
//! Without a duration vanilla samples its random delays (clear: `RAIN_DELAY`, rain:
//! `RAIN_DURATION`, thunder: `THUNDER_DURATION`). `commands.weather.set.<kind>` is broadcast.
//! The result is the duration argument as typed, `-1` when it was omitted (vanilla returns
//! its `DEFAULT_TIME` marker, not the sampled value).

use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;

use crate::game::commands::arguments::TimeArgument;
use crate::game::commands::{BuilderExt, CommandRegistry, Exec};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `WeatherCommand.DEFAULT_TIME`.
const DEFAULT_TIME: i32 = -1;

#[derive(Debug, Clone, Copy)]
enum Kind {
    Clear,
    Rain,
    Thunder,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Rain => "rain",
            Self::Thunder => "thunder",
        }
    }
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let mut node = literal("weather").requires(Requirement::Level(LEVEL));
    for kind in [Kind::Clear, Kind::Rain, Kind::Thunder] {
        let duration = argument("duration", TimeArgument::with_minimum(1)).runs(
            registry,
            move |context, exec| {
                let duration = *context.argument::<i32>("duration")?;
                Ok(set(exec, kind, duration).into())
            },
        );
        let child = literal(kind.name())
            .runs(registry, move |_, exec| {
                Ok(set(exec, kind, DEFAULT_TIME).into())
            })
            .then(duration);
        node = node.then(child);
    }
    registry.register(node);
}

fn set(exec: &mut Exec<'_>, kind: Kind, duration: i32) -> i32 {
    let requested = (duration != DEFAULT_TIME).then_some(duration);
    // Paper passes the source's level: the weather of that level changes, no other.
    let level = exec.source().level;
    let state = exec.state();
    match kind {
        Kind::Clear => state.set_weather_clear(level, requested),
        Kind::Rain => state.set_weather_rain(level, requested),
        Kind::Thunder => state.set_weather_thunder(level, requested),
    };
    exec.success(
        TextComponent::translatable(format!("commands.weather.set.{}", kind.name()), vec![]),
        true,
    );
    duration
}
