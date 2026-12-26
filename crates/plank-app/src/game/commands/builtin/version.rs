//! `/version` (level 2 on a dedicated server; vanilla `VersionCommand`, not Bukkit's
//! `version`, M6 D4).
//!
//! Sends a line that names Plank ([`crate::start_lines::product`], Plank's own; the official
//! server has none), then `commands.version.header` and then one line per version fact as system messages to
//! the source (`sendSystemMessage`: they ignore `send_command_feedback`): id, name, data
//! version, series, protocol (decimal and `0x` hex), build time (Java's `Date.toString` in the
//! server's zone), resource and data pack formats (`major.minor`), and whether the version is
//! stable. The result is 1.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use plank_brigadier::{Requirement, literal};
use plank_data::GameVersion;
use plank_types::TextComponent;

use crate::game::commands::{BuilderExt, CommandRegistry, Exec, Sender};

/// `Commands.LEVEL_GAMEMASTERS` (dedicated servers check permissions).
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("version")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let zone = exec.state().admin.snapshot().zone().clone();
            let release = plank_data::game_data::current().facts().name;
            let product = format!(
                "This server is running {}",
                crate::start_lines::product(release)
            );
            send_system(exec, TextComponent::text(product));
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

/// `CommandSourceStack.sendSystemMessage`: unless silent, to the source's player, else to
/// the sender whatever its feedback settings.
pub(super) fn send_system(exec: &mut Exec<'_>, message: TextComponent) {
    let source = exec.source();
    if source.silent {
        return;
    }
    if let Some(connection) = source.entity {
        exec.system(connection, message);
        return;
    }
    match source.sender {
        Sender::Player(connection) => exec.system(connection, message),
        // The console and RCON always accept success feedback; a command block captures
        // it; nothing reaches `Null`.
        Sender::Console | Sender::Rcon(_) | Sender::CommandBlock { .. } => {
            exec.success(message, false);
        }
        Sender::Null => {}
    }
}

/// `VersionCommand.dumpVersion`.
pub(crate) fn version_lines(zone: &TimeZone) -> Vec<TextComponent> {
    let line = |key: &str, args: Vec<String>| {
        TextComponent::translatable(key, args.into_iter().map(TextComponent::text).collect())
    };
    let facts = plank_data::game_data::current().facts();
    let pack = |(major, minor): (i32, i32)| format!("{major}.{minor}");
    vec![
        line("commands.version.id", vec![facts.id.to_owned()]),
        line("commands.version.name", vec![facts.name.to_owned()]),
        line(
            "commands.version.data",
            vec![facts.data_version.to_string()],
        ),
        line("commands.version.series", vec![facts.series.to_owned()]),
        line(
            "commands.version.protocol",
            vec![
                facts.protocol.to_string(),
                format!("0x{:x}", facts.protocol),
            ],
        ),
        line(
            "commands.version.build_time",
            vec![java_date(facts.build_time, zone)],
        ),
        line(
            "commands.version.pack.resource",
            vec![pack(facts.resource_pack_version)],
        ),
        line(
            "commands.version.pack.data",
            vec![pack(facts.data_pack_version)],
        ),
        TextComponent::translatable(
            if facts.stable {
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

    /// Every version's facts match its `version.json`.
    #[test]
    fn facts_match_the_version_file() {
        for version in plank_data::game_version::ALL {
            let facts = version.facts();
            let path = format!(
                "{}/../../data/{}/version.json",
                env!("CARGO_MANIFEST_DIR"),
                version.family()
            );
            let json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(json["id"], facts.id);
            assert_eq!(json["name"], facts.name);
            assert_eq!(json["world_version"], facts.data_version);
            assert_eq!(json["protocol_version"], facts.protocol);
            assert_eq!(json["series_id"], facts.series);
            assert_eq!(json["build_time"], facts.build_time);
            assert_eq!(json["stable"], facts.stable);
            assert_eq!(
                json["pack_version"]["data_major"],
                facts.data_pack_version.0
            );
            assert_eq!(
                json["pack_version"]["data_minor"],
                facts.data_pack_version.1
            );
            assert_eq!(
                json["pack_version"]["resource_major"],
                facts.resource_pack_version.0
            );
            assert_eq!(
                json["pack_version"]["resource_minor"],
                facts.resource_pack_version.1
            );
        }
    }

    #[test]
    fn build_time_is_java_date_to_string() {
        assert_eq!(
            java_date(GameVersion::V26_3.facts().build_time, &TimeZone::UTC),
            "Tue Sep 15 11:20:48 UTC 2026"
        );
        let fixed = TimeZone::fixed(jiff::tz::offset(2));
        assert!(
            java_date(GameVersion::V26_3.facts().build_time, &fixed)
                .starts_with("Tue Sep 15 13:20:48 ")
        );
    }
}
