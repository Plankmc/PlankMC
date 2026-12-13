//! `/version` (level 2 on a dedicated server; vanilla `VersionCommand`, not Bukkit's
//! `version`, M6 D4).
//!
//! Sends `commands.version.header` and then one line per version fact as system messages to
//! the source (`sendSystemMessage`: they ignore `send_command_feedback`): id, name, data
//! version, series, protocol (decimal and `0x` hex), build time (Java's `Date.toString` in the
//! server's zone), resource and data pack formats (`major.minor`), and whether the version is
//! stable. The result is 1.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use plank_brigadier::{Requirement, literal};
use plank_data::version;
use plank_types::TextComponent;

use crate::game::commands::{BuilderExt, CommandRegistry, Exec, Sender};

/// `Commands.LEVEL_GAMEMASTERS` (dedicated servers check permissions).
const LEVEL: u8 = 2;

/// `WorldVersion.id()` (`id` in the server jar's `version.json`).
pub(crate) const ID: &str = "26.3";
/// `DataVersion.series()` (`series_id`).
pub(crate) const SERIES: &str = "main";
/// `WorldVersion.buildTime()` (`build_time`).
pub(crate) const BUILD_TIME: &str = "2026-09-15T11:20:48+00:00";
/// `WorldVersion.stable()` (`stable`).
pub(crate) const STABLE: bool = true;

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("version")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let zone = exec.state().admin.snapshot().zone().clone();
            send_system(
                exec,
                TextComponent::translatable("commands.version.header", vec![]),
            );
            for line in version_lines(&zone) {
                send_system(exec, line);
            }
            Ok(1.into())
        });
    registry.register(node);
}

/// `CommandSourceStack.sendSystemMessage`: to the sender whatever its feedback settings.
pub(super) fn send_system(exec: &mut Exec<'_>, message: TextComponent) {
    match exec.source().sender {
        Sender::Player(connection) => exec.system(connection, message),
        // The console and RCON always accept success feedback; nothing reaches `Null`.
        Sender::Console | Sender::Rcon(_) => exec.success(message, false),
        Sender::Null => {}
    }
}

/// `VersionCommand.dumpVersion`.
pub(crate) fn version_lines(zone: &TimeZone) -> Vec<TextComponent> {
    let line = |key: &str, args: Vec<String>| {
        TextComponent::translatable(key, args.into_iter().map(TextComponent::text).collect())
    };
    let pack = |(major, minor): (i32, i32)| format!("{major}.{minor}");
    vec![
        line("commands.version.id", vec![ID.to_owned()]),
        line("commands.version.name", vec![version::NAME.to_owned()]),
        line(
            "commands.version.data",
            vec![version::DATA_VERSION.to_string()],
        ),
        line("commands.version.series", vec![SERIES.to_owned()]),
        line(
            "commands.version.protocol",
            vec![
                version::PROTOCOL.to_string(),
                format!("0x{:x}", version::PROTOCOL),
            ],
        ),
        line(
            "commands.version.build_time",
            vec![java_date(BUILD_TIME, zone)],
        ),
        line(
            "commands.version.pack.resource",
            vec![pack(version::RESOURCE_PACK_VERSION)],
        ),
        line(
            "commands.version.pack.data",
            vec![pack(version::DATA_PACK_VERSION)],
        ),
        TextComponent::translatable(
            if STABLE {
                "commands.version.stable.yes"
            } else {
                "commands.version.stable.no"
            },
            vec![],
        ),
    ]
}

/// Java's `Date.toString()` (`EEE MMM dd HH:mm:ss zzz yyyy`) of an ISO-8601 instant in `zone`.
pub(crate) fn java_date(iso: &str, zone: &TimeZone) -> String {
    iso.parse::<Timestamp>().map_or_else(
        |_| iso.to_owned(),
        |timestamp| {
            timestamp
                .to_zoned(zone.clone())
                .strftime("%a %b %d %H:%M:%S %Z %Y")
                .to_string()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The constants match the server jar's `version.json`.
    #[test]
    fn facts_match_the_version_file() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/26.3/version.json");
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(json["id"], ID);
        assert_eq!(json["name"], version::NAME);
        assert_eq!(json["series_id"], SERIES);
        assert_eq!(json["build_time"], BUILD_TIME);
        assert_eq!(json["stable"], STABLE);
    }

    #[test]
    fn build_time_is_java_date_to_string() {
        assert_eq!(
            java_date(BUILD_TIME, &TimeZone::UTC),
            "Tue Sep 15 11:20:48 UTC 2026"
        );
        let fixed = TimeZone::fixed(jiff::tz::offset(2));
        assert!(java_date(BUILD_TIME, &fixed).starts_with("Tue Sep 15 13:20:48 "));
    }
}
