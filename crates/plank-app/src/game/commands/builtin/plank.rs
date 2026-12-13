//! `/plank <subcommand>` (level 2): Plank's own admin commands, also reachable namespaced as
//! `/plank:plank`. Add a subcommand by writing its builder and listing it in [`subcommands`].
//!
//! * `plank tps`: like Paper's `/tps` and `/mspt` together. `TPS from last 1m, 5m, 15m:`
//!   with each value green above 18, yellow above 16 and red otherwise, then the tick times
//!   (`avg/min/max` in milliseconds) of the last 5s, 10s and 1m, green below 40, yellow from
//!   40 and red from 50 (the tick budget is 50). Output goes to the sender as system messages.

use plank_brigadier::{Requirement, literal};
use plank_types::text::{NamedColor, TextColor, TextComponent};

use super::version::send_system;
use crate::game::commands::{Builder, BuilderExt, CommandRegistry};
use crate::game::tick_history::{Mspt, TickReport};

/// Paper gives `bukkit.command.tps` to operators here: `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;
/// The root names: the plain one and the namespaced one.
const NAMES: [&str; 2] = ["plank", "plank:plank"];

pub(super) fn register(registry: &mut CommandRegistry) {
    for name in NAMES {
        let mut node = literal(name).requires(Requirement::Level(LEVEL));
        for subcommand in subcommands(registry) {
            node = node.then(subcommand);
        }
        registry.register(node);
    }
}

/// Every subcommand of `/plank`.
fn subcommands(registry: &mut CommandRegistry) -> Vec<Builder> {
    vec![literal("tps").runs(registry, |_, exec| {
        let report = exec.state().tick_report();
        for line in tps_lines(&report) {
            send_system(exec, line);
        }
        Ok(1.into())
    })]
}

fn colored(text: String, color: NamedColor) -> TextComponent {
    TextComponent::text(text).color(TextColor::Named(color))
}

/// Paper's `TicksPerSecondCommand.format`.
fn tps_color(tps: f64) -> NamedColor {
    if tps > 18.0 {
        NamedColor::Green
    } else if tps > 16.0 {
        NamedColor::Yellow
    } else {
        NamedColor::Red
    }
}

/// Paper's `PaperMSPTCommand.getColor`.
fn mspt_color(ms: f64) -> NamedColor {
    if ms >= 50.0 {
        NamedColor::Red
    } else if ms >= 40.0 {
        NamedColor::Yellow
    } else {
        NamedColor::Green
    }
}

fn gray(text: &str) -> TextComponent {
    colored(text.to_owned(), NamedColor::Gray)
}

fn mspt_part(ms: f64) -> TextComponent {
    colored(format!("{ms:.1}"), mspt_color(ms))
}

fn mspt_group(mspt: Option<Mspt>) -> TextComponent {
    let mspt = mspt.unwrap_or(Mspt {
        average: 0.0,
        least: 0.0,
        greatest: 0.0,
    });
    TextComponent::text("")
        .append(mspt_part(mspt.average))
        .append(gray("/"))
        .append(mspt_part(mspt.least))
        .append(gray("/"))
        .append(mspt_part(mspt.greatest))
}

/// The lines of `/plank tps`.
fn tps_lines(report: &TickReport) -> Vec<TextComponent> {
    let mut tps = colored("TPS from last 1m, 5m, 15m: ".to_owned(), NamedColor::Gold);
    for (i, value) in report.tps.iter().enumerate() {
        if i > 0 {
            tps = tps.append(gray(", "));
        }
        tps = tps.append(colored(format!("{value:.1}"), tps_color(*value)));
    }
    let mut times = colored(
        "Tick times (avg/min/max ms) from last 5s, 10s, 1m: ".to_owned(),
        NamedColor::Gold,
    );
    for (i, mspt) in report.mspt.iter().enumerate() {
        if i > 0 {
            times = times.append(gray(", "));
        }
        times = times.append(mspt_group(*mspt));
    }
    vec![tps, times]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_colored_like_paper() {
        let report = TickReport {
            tps: [20.0, 17.0, 10.0],
            mspt: [
                Some(Mspt {
                    average: 12.34,
                    least: 1.0,
                    greatest: 55.0,
                }),
                None,
                None,
            ],
        };
        let lines = tps_lines(&report);
        assert_eq!(
            lines[0].to_plain_string(),
            "TPS from last 1m, 5m, 15m: 20.0, 17.0, 10.0"
        );
        let colors: Vec<_> = lines[0].extra.iter().map(|c| c.style.color).collect();
        let named = |c| Some(TextColor::Named(c));
        assert_eq!(colors[0], named(NamedColor::Green));
        assert_eq!(colors[2], named(NamedColor::Yellow));
        assert_eq!(colors[4], named(NamedColor::Red));
        assert!(
            lines[1]
                .to_plain_string()
                .contains("12.3/1.0/55.0, 0.0/0.0/0.0")
        );
    }
}
