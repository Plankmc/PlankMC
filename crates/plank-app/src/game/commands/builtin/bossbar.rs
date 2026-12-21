//! `/bossbar ...` (level 2; vanilla `BossBarCommand`).
//!
//! Custom boss bars are server-wide events keyed by an identifier. The command creates and
//! removes them, changes their name, color, style, value, maximum, players and visibility,
//! and queries them. Every change is queued by the game's [`ServerBossEvent`] and sent to the
//! bar's viewers by the app's [`BossTracker`].

use plank_brigadier::{Requirement, argument, literal};
use plank_game::entity::boss_bar::{
    BossBarColor, BossBarOverlay, CustomBossBar, custom_boss_bar_id,
};
use plank_types::Identifier;
use plank_types::TextComponent;
use plank_types::text::{HoverEvent, NamedColor, TextColor, TranslationArg};

use super::admin_common::players;
use crate::game::boss::BossTracker;
use crate::game::commands::arguments::{
    ComponentArgument, EntityArgument, IdentifierArgument, ParsedComponent,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::scoreboard::format_list;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

#[allow(
    clippy::too_many_lines,
    reason = "the whole /bossbar tree in one builder"
)]
pub(super) fn register(registry: &mut CommandRegistry) {
    let suggest_id = super::admin_common::suggest_from(|data| data.bossbars.clone());
    let add = literal("add").then(argument("id", IdentifierArgument).then(
        argument("name", ComponentArgument).runs(registry, |context, exec| {
            let id = context.argument::<Identifier>("id")?.to_string();
            let name = resolve(context, exec, "name")?;
            add(exec, &id, name)
        }),
    ));
    let remove = literal("remove").then(
        argument("id", IdentifierArgument)
            .suggests_shared(suggest_id.clone())
            .runs(registry, |context, exec| {
                let id = context.argument::<Identifier>("id")?.to_string();
                remove(exec, &id)
            }),
    );
    let list = literal("list").runs(registry, |_, exec| list(exec));
    let get = literal("get").then(get_branches(registry, suggest_id.clone()));
    let set = literal("set").then(set_branches(registry, suggest_id));

    registry.register(
        literal("bossbar")
            .requires(Requirement::Level(LEVEL))
            .then(add)
            .then(remove)
            .then(list)
            .then(get)
            .then(set),
    );
}

fn get_branches(
    registry: &mut CommandRegistry,
    suggest_id: plank_brigadier::SuggestionProvider<crate::game::commands::CommandSource>,
) -> Builder {
    let mut node = argument("id", IdentifierArgument).suggests_shared(suggest_id);
    for setting in ["max", "players", "value", "visible"] {
        node = node.then(literal(setting).runs(registry, move |context, exec| {
            let id = context.argument::<Identifier>("id")?.to_string();
            get(exec, &id, setting)
        }));
    }
    node
}

fn set_branches(
    registry: &mut CommandRegistry,
    suggest: plank_brigadier::SuggestionProvider<crate::game::commands::CommandSource>,
) -> Builder {
    let id = argument("id", IdentifierArgument).suggests_shared(suggest);
    let name = literal("name").then(argument("name", ComponentArgument).runs(
        registry,
        |context, exec| {
            let id = context.argument::<Identifier>("id")?.to_string();
            let name = resolve(context, exec, "name")?;
            set_name(exec, &id, name)
        },
    ));
    let mut color = literal("color");
    for name in ["pink", "blue", "red", "green", "yellow", "purple", "white"] {
        color = color.then(literal(name).runs(registry, move |context, exec| {
            let id = context.argument::<Identifier>("id")?.to_string();
            set_color(exec, &id, name)
        }));
    }
    let mut style = literal("style");
    for name in [
        "progress",
        "notched_6",
        "notched_10",
        "notched_12",
        "notched_20",
    ] {
        style = style.then(literal(name).runs(registry, move |context, exec| {
            let id = context.argument::<Identifier>("id")?.to_string();
            set_style(exec, &id, name)
        }));
    }
    let value = literal("value").then(
        argument("value", plank_brigadier::arguments::integer_min(0)).runs(
            registry,
            |context, exec| {
                let id = context.argument::<Identifier>("id")?.to_string();
                let value = *context.argument::<i32>("value")?;
                set_value(exec, &id, value)
            },
        ),
    );
    let max = literal("max").then(
        argument("max", plank_brigadier::arguments::integer_min(1)).runs(
            registry,
            |context, exec| {
                let id = context.argument::<Identifier>("id")?.to_string();
                let max = *context.argument::<i32>("max")?;
                set_max(exec, &id, max)
            },
        ),
    );
    let visible = literal("visible").then(
        argument("visible", plank_brigadier::arguments::bool_arg()).runs(
            registry,
            |context, exec| {
                let id = context.argument::<Identifier>("id")?.to_string();
                let visible = *context.argument::<bool>("visible")?;
                set_visible(exec, &id, visible)
            },
        ),
    );
    let players_node = literal("players")
        .runs(registry, |context, exec| {
            let id = context.argument::<Identifier>("id")?.to_string();
            set_players(exec, &id, &[])
        })
        .then(
            argument("targets", EntityArgument::players()).runs(registry, |context, exec| {
                let id = context.argument::<Identifier>("id")?.to_string();
                let targets = players(context, exec, "targets")?;
                set_players(exec, &id, &targets)
            }),
        );
    id.then(name)
        .then(color)
        .then(style)
        .then(value)
        .then(max)
        .then(visible)
        .then(players_node)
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

fn unknown(id: &str) -> plank_brigadier::CommandSyntaxError {
    command_error_key_with(
        "commands.bossbar.unknown",
        vec![TranslationArg::Component(TextComponent::text(
            id.to_owned(),
        ))],
    )
}

fn color(name: &str) -> Option<BossBarColor> {
    match name {
        "pink" => Some(BossBarColor::Pink),
        "blue" => Some(BossBarColor::Blue),
        "red" => Some(BossBarColor::Red),
        "green" => Some(BossBarColor::Green),
        "yellow" => Some(BossBarColor::Yellow),
        "purple" => Some(BossBarColor::Purple),
        "white" => Some(BossBarColor::White),
        _ => None,
    }
}

fn style(name: &str) -> Option<BossBarOverlay> {
    match name {
        "progress" => Some(BossBarOverlay::Progress),
        "notched_6" => Some(BossBarOverlay::Notched6),
        "notched_10" => Some(BossBarOverlay::Notched10),
        "notched_12" => Some(BossBarOverlay::Notched12),
        "notched_20" => Some(BossBarOverlay::Notched20),
        _ => None,
    }
}

/// `BossEvent.BossBarColor.getFormatting`: the chat colour a bar colour shows.
const fn formatting(color: BossBarColor) -> NamedColor {
    match color {
        BossBarColor::Pink => NamedColor::Red,
        BossBarColor::Blue => NamedColor::Blue,
        BossBarColor::Red => NamedColor::DarkRed,
        BossBarColor::Green => NamedColor::Green,
        BossBarColor::Yellow => NamedColor::Yellow,
        BossBarColor::Purple => NamedColor::DarkBlue,
        BossBarColor::White => NamedColor::White,
    }
}

/// `CustomBossEvent.getDisplayName`: the bar's name in square brackets, in the bar's
/// colour, carrying the id as hover text and insertion (never the bare id).
fn display_name(bar: &CustomBossBar, id: &str) -> TextComponent {
    let mut formatted =
        TextComponent::translatable("chat.square_brackets", vec![bar.event.name().clone()]);
    formatted.style.color = Some(TextColor::Named(formatting(bar.event.color())));
    formatted.style.hover_event = Some(HoverEvent::ShowText(Box::new(TextComponent::text(
        id.to_owned(),
    ))));
    formatted.style.insertion = Some(id.to_owned());
    formatted
}

fn add(exec: &mut Exec<'_>, id: &str, name: TextComponent) -> CommandOutcome {
    if exec.state().custom_bossbars.contains_key(id) {
        return Err(command_error_key_with(
            "commands.bossbar.create.failed",
            vec![TranslationArg::Component(TextComponent::text(
                id.to_owned(),
            ))],
        ));
    }
    let bar = CustomBossBar::new(
        custom_boss_bar_id(id),
        name,
        BossBarColor::White,
        BossBarOverlay::Progress,
    );
    let display = display_name(&bar, id);
    exec.state().custom_bossbars.insert(id.to_owned(), bar);
    exec.success(
        TextComponent::translatable("commands.bossbar.create.success", vec![display]),
        true,
    );
    let count = i32::try_from(exec.state().custom_bossbars.len()).unwrap_or(i32::MAX);
    Ok(count.into())
}

fn remove(exec: &mut Exec<'_>, id: &str) -> CommandOutcome {
    let Some(mut bar) = exec.state().custom_bossbars.remove(id) else {
        return Err(unknown(id));
    };
    // A remove to every viewer: hide the bar, then send what it queued.
    bar.event.set_visible(false);
    let display = display_name(&bar, id);
    let state = exec.state();
    BossTracker.send(&mut bar.event, &mut state.players);
    exec.success(
        TextComponent::translatable("commands.bossbar.remove.success", vec![display]),
        true,
    );
    let count = i32::try_from(exec.state().custom_bossbars.len()).unwrap_or(i32::MAX);
    Ok(count.into())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn list(exec: &mut Exec<'_>) -> CommandOutcome {
    let ids: Vec<String> = exec.state().custom_bossbars.keys().cloned().collect();
    if ids.is_empty() {
        exec.success(
            TextComponent::translatable("commands.bossbar.list.bars.none", Vec::new()),
            false,
        );
        return Ok(0.into());
    }
    let count = i32::try_from(ids.len()).unwrap_or(i32::MAX);
    let names = {
        let bars = &exec.state().custom_bossbars;
        format_list(bars.iter().map(|(id, bar)| display_name(bar, id)).collect())
    };
    exec.success(
        TextComponent::translatable_with(
            "commands.bossbar.list.bars.some",
            vec![count.into(), names.into()],
        ),
        false,
    );
    Ok(count.into())
}

fn get(exec: &mut Exec<'_>, id: &str, setting: &str) -> CommandOutcome {
    let (message, result) = {
        let state = exec.state();
        let Some(bar) = state.custom_bossbars.get(id) else {
            return Err(unknown(id));
        };
        let display = display_name(bar, id);
        let players = i32::try_from(bar.event.players().len()).unwrap_or(i32::MAX);
        match setting {
            "max" => (
                TextComponent::translatable_with(
                    "commands.bossbar.get.max",
                    vec![display.into(), bar.max.into()],
                ),
                bar.max,
            ),
            "value" => (
                TextComponent::translatable_with(
                    "commands.bossbar.get.value",
                    vec![display.into(), bar.value.into()],
                ),
                bar.value,
            ),
            "visible" => {
                let visible = bar.event.visible();
                let key = if visible {
                    "commands.bossbar.get.visible.visible"
                } else {
                    "commands.bossbar.get.visible.hidden"
                };
                (
                    TextComponent::translatable(key, vec![display]),
                    i32::from(visible),
                )
            }
            "players" => {
                let names = player_displays(state, bar);
                let message = if bar.event.players().is_empty() {
                    TextComponent::translatable("commands.bossbar.get.players.none", vec![display])
                } else {
                    TextComponent::translatable_with(
                        "commands.bossbar.get.players.some",
                        vec![display.into(), players.into(), names.into()],
                    )
                };
                (message, players)
            }
            _ => (TextComponent::text(setting.to_owned()), 0),
        }
    };
    exec.success(message, true);
    Ok(result.into())
}

/// The viewers of `bar` as `Player.getDisplayName` components, joined like
/// `ComponentUtils.formatList` (the online players, in the bar's viewer order).
fn player_displays(state: &crate::game::ServerState, bar: &CustomBossBar) -> TextComponent {
    use crate::game::commands::arguments::world::CommandWorld as _;
    let views = StateWorld::new(state).players();
    let players: Vec<TextComponent> = bar
        .event
        .players()
        .iter()
        .filter_map(|id| {
            views
                .iter()
                .find(|view| {
                    state
                        .players
                        .get(&view.connection)
                        .is_some_and(|player| player.entity_id() == *id)
                })
                .map(|view| view.display_name.clone())
        })
        .collect();
    format_list(players)
}

fn set_name(exec: &mut Exec<'_>, id: &str, name: TextComponent) -> CommandOutcome {
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.event.name() == &name {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.name.unchanged",
            Vec::new(),
        ));
    }
    bar.event.set_name(name);
    let display = display_name(&bar, id);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable("commands.bossbar.set.name.success", vec![display]),
        0,
    )
}

fn set_color(exec: &mut Exec<'_>, id: &str, name: &str) -> CommandOutcome {
    let Some(color) = color(name) else {
        return Err(command_error_key_with(
            "argument.color.invalid",
            vec![TranslationArg::Component(TextComponent::text(
                name.to_owned(),
            ))],
        ));
    };
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.event.color() == color {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.color.unchanged",
            Vec::new(),
        ));
    }
    bar.event.set_color(color);
    let display = display_name(&bar, id);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable("commands.bossbar.set.color.success", vec![display]),
        0,
    )
}

fn set_style(exec: &mut Exec<'_>, id: &str, name: &str) -> CommandOutcome {
    let Some(style) = style(name) else {
        return Err(command_error_key_with(
            "argument.style.invalid",
            vec![TranslationArg::Component(TextComponent::text(
                name.to_owned(),
            ))],
        ));
    };
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.event.overlay() == style {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.style.unchanged",
            Vec::new(),
        ));
    }
    bar.event.set_overlay(style);
    let display = display_name(&bar, id);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable("commands.bossbar.set.style.success", vec![display]),
        0,
    )
}

fn set_value(exec: &mut Exec<'_>, id: &str, value: i32) -> CommandOutcome {
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.value == value {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.value.unchanged",
            Vec::new(),
        ));
    }
    bar.set_value(value);
    let display = display_name(&bar, id);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable_with(
            "commands.bossbar.set.value.success",
            vec![display.into(), value.into()],
        ),
        value,
    )
}

fn set_max(exec: &mut Exec<'_>, id: &str, max: i32) -> CommandOutcome {
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.max == max {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.max.unchanged",
            Vec::new(),
        ));
    }
    bar.set_max(max);
    let display = display_name(&bar, id);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable_with(
            "commands.bossbar.set.max.success",
            vec![display.into(), max.into()],
        ),
        max,
    )
}

fn set_visible(exec: &mut Exec<'_>, id: &str, visible: bool) -> CommandOutcome {
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.event.visible() == visible {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        let key = if visible {
            "commands.bossbar.set.visibility.unchanged.visible"
        } else {
            "commands.bossbar.set.visibility.unchanged.hidden"
        };
        return Err(command_error_key_with(key, Vec::new()));
    }
    bar.event.set_visible(visible);
    let key = if visible {
        "commands.bossbar.set.visible.success.visible"
    } else {
        "commands.bossbar.set.visible.success.hidden"
    };
    let display = display_name(&bar, id);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable(key, vec![display]),
        0,
    )
}

fn set_players(
    exec: &mut Exec<'_>,
    id: &str,
    targets: &[crate::game::commands::arguments::world::PlayerView],
) -> CommandOutcome {
    // `CustomBossEvent.setPlayers` compares the stored UUID audience with the targets, not
    // the online viewers: a bar whose viewers are all offline still changes (and clears).
    let target_uuids: std::collections::BTreeSet<u128> =
        targets.iter().map(|target| target.uuid.as_u128()).collect();
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    if bar.players == target_uuids {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.players.unchanged",
            Vec::new(),
        ));
    }
    for uuid in bar
        .players
        .difference(&target_uuids)
        .copied()
        .collect::<Vec<_>>()
    {
        // Only an online viewer of the event can be told to remove the bar.
        let entity = exec
            .state()
            .players
            .values()
            .find(|player| player.uuid().as_u128() == uuid)
            .map(crate::game::player::Player::entity_id);
        if let Some(entity) = entity {
            bar.event.remove_player(entity);
        }
        bar.players.remove(&uuid);
    }
    for target in targets {
        if let Some(player) = exec.state().players.get(&target.connection) {
            bar.event.add_player(player.entity_id());
        }
        bar.players.insert(target.uuid.as_u128());
    }
    let display = display_name(&bar, id);
    let message = if bar.event.players().is_empty() {
        TextComponent::translatable("commands.bossbar.set.players.success.none", vec![display])
    } else {
        TextComponent::translatable_with(
            "commands.bossbar.set.players.success.some",
            vec![
                display.into(),
                i32::try_from(targets.len()).unwrap_or(i32::MAX).into(),
                format_list(
                    targets
                        .iter()
                        .map(|target| target.display_name.clone())
                        .collect(),
                )
                .into(),
            ],
        )
    };
    let players = i32::try_from(bar.event.players().len()).unwrap_or(i32::MAX);
    finish(exec, id, bar, message, players)
}

/// Sends what the bar queued, puts it back and reports `message`.
#[allow(
    clippy::unnecessary_wraps,
    reason = "every command executor returns the same outcome type"
)]
fn finish(
    exec: &mut Exec<'_>,
    id: &str,
    mut bar: CustomBossBar,
    message: TextComponent,
    result: i32,
) -> CommandOutcome {
    {
        let state = exec.state();
        BossTracker.send(&mut bar.event, &mut state.players);
        state.custom_bossbars.insert(id.to_owned(), bar);
    }
    exec.success(message, true);
    Ok(result.into())
}

#[cfg(test)]
mod tests {
    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{Server, args, key};

    /// Every subcommand returns its official value (the size after create/remove,
    /// the value/maximum, the player count, 0 for the renames and toggles), through
    /// `execute store`, in both versions.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one sequential run over every subcommand"
    )]
    fn bossbar_returns_follow_the_value() {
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
                let store = |server: &mut Server, command: &str| {
                    server.run(&format!(
                        "execute store result score #res res run {command}"
                    ));
                    server.chats();
                    stored(server)
                };
                server.run("scoreboard objectives add res dummy");
                server.chats();
                // Create returns the number of bars after the operation.
                assert_eq!(
                    store(&mut server, "bossbar add test:one One"),
                    Some(1),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar add test:two Two"),
                    Some(2),
                    "{version}"
                );
                // Set value/max return the new value; the getters read them back.
                assert_eq!(
                    store(&mut server, "bossbar set test:one value 7"),
                    Some(7),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar get test:one value"),
                    Some(7),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar set test:one max 70"),
                    Some(70),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar get test:one max"),
                    Some(70),
                    "{version}"
                );
                // Get visible is 1/0; setting visibility returns 0.
                assert_eq!(
                    store(&mut server, "bossbar get test:one visible"),
                    Some(1),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar set test:one visible false"),
                    Some(0),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar get test:one visible"),
                    Some(0),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar set test:one visible true"),
                    Some(0),
                    "{version}"
                );
                // Rename, color and style return 0; renaming to the same name fails.
                assert_eq!(
                    store(&mut server, "bossbar set test:one name Uno"),
                    Some(0),
                    "{version}"
                );
                server
                    .run("execute store success score #res res run bossbar set test:one name Uno");
                assert_eq!(stored(&server), Some(0), "{version}");
                assert_eq!(
                    server.only_key(),
                    "commands.bossbar.set.name.unchanged",
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar set test:one color red"),
                    Some(0),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar set test:one style notched_6"),
                    Some(0),
                    "{version}"
                );
                // Players: set returns the player count, get reads it back, and
                // setting the same players again fails unchanged.
                assert_eq!(
                    store(&mut server, "bossbar set test:one players @a"),
                    Some(2),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar get test:one players"),
                    Some(2),
                    "{version}"
                );
                server.run(
                    "execute store success score #res res run bossbar set test:one players @a",
                );
                assert_eq!(stored(&server), Some(0), "{version}");
                assert_eq!(
                    server.only_key(),
                    "commands.bossbar.set.players.unchanged",
                    "{version}"
                );
                // Remove returns the bars left.
                assert_eq!(
                    store(&mut server, "bossbar remove test:one"),
                    Some(1),
                    "{version}"
                );
                assert_eq!(
                    store(&mut server, "bossbar remove test:two"),
                    Some(0),
                    "{version}"
                );
            });
        }
    }

    /// The stored audience is the bar's own UUID set, not its online viewers: with every
    /// stored viewer offline, setting the audience again still changes it
    /// (`CustomBossEvent.setPlayers`).
    #[test]
    fn an_offline_viewers_audience_still_changes() {
        use crate::game::Inbound;
        use std::time::Instant;

        let (mut server, _bravo) = two();
        server.run("bossbar add test:bar Bar");
        server.run("bossbar set test:bar players @a");
        server.chats();
        // Bravo disconnects: the event forgets its entity, the stored audience keeps its UUID.
        server
            .state
            .handle(Inbound::Leave { connection: 2 }, Instant::now());
        server.chats();
        server.run("bossbar set test:bar players @a");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.bossbar.set.players.success.some",
            "Bravo is dropped from the stored audience"
        );
        assert_eq!(args(&chats[0])[1], "1", "the target count");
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

    /// Asserts that argument `index` is the bar's display name
    /// (`CustomBossEvent.getDisplayName`): `[name]` with the bar colour, the id as
    /// `show_text` hover and as insertion.
    fn assert_bar_display(
        component: &plank_types::TextComponent,
        index: usize,
        id: &str,
        name: &str,
        color: plank_types::text::NamedColor,
        version: plank_data::GameVersion,
    ) {
        use plank_types::text::{Content, HoverEvent, TextColor, TranslationArg};
        let display = component_arg(component, index);
        let Content::Translatable { key, args, .. } = &display.content else {
            panic!("{version}: the bar is not a bracketed name: {display:?}");
        };
        assert_eq!(key, "chat.square_brackets", "{version}");
        match &args[0] {
            TranslationArg::Component(inner) => {
                assert_eq!(inner.to_plain_string(), name, "{version}");
            }
            other => panic!("{version}: the name is not a component: {other:?}"),
        }
        assert_eq!(
            display.style.color,
            Some(TextColor::Named(color)),
            "{version}: {display:?}"
        );
        match &display.style.hover_event {
            Some(HoverEvent::ShowText(text)) => {
                assert_eq!(text.to_plain_string(), id, "{version}");
            }
            other => panic!("{version}: bar hover is {other:?}, not show_text"),
        }
        assert_eq!(display.style.insertion.as_deref(), Some(id), "{version}");
    }

    /// Every bossbar message names the bar by its display name (never the id), in the
    /// bar's colour and with its id hover: create, set (name, colour, value, visible,
    /// players), get and list, in both versions. `set players` also lists the players
    /// as their display names.
    #[test]
    fn bossbar_messages_show_the_bar_display_name() {
        use plank_types::text::{HoverEvent, NamedColor};

        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                let id = "test:bar";
                server.run("bossbar add test:bar Counter");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Counter", NamedColor::White, version);
                // The colour of the bar is the message's colour (red is dark red).
                server.run("bossbar set test:bar color red");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Counter", NamedColor::DarkRed, version);
                // A rename shows the new name.
                server.run("bossbar set test:bar name Renamed");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Renamed", NamedColor::DarkRed, version);
                // Values, visibility and getters.
                server.run("bossbar set test:bar value 7");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Renamed", NamedColor::DarkRed, version);
                server.run("bossbar get test:bar value");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Renamed", NamedColor::DarkRed, version);
                server.run("bossbar set test:bar visible false");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Renamed", NamedColor::DarkRed, version);
                // `set players`: the third argument is the players' display-name list.
                server.run("bossbar set test:bar players @a");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Renamed", NamedColor::DarkRed, version);
                let list = component_arg(&chats[0], 2);
                assert_eq!(list.extra.len(), 3, "{version}: {list:?}");
                assert_eq!(list.extra[0].to_plain_string(), "Alex", "{version}");
                assert_eq!(
                    list.extra[1],
                    plank_types::TextComponent::text(", ")
                        .color(plank_types::text::TextColor::Named(NamedColor::Gray)),
                    "{version}"
                );
                assert_eq!(list.extra[2].to_plain_string(), "Bravo", "{version}");
                assert!(
                    matches!(
                        list.extra[0].style.hover_event,
                        Some(HoverEvent::ShowEntity { .. })
                    ),
                    "{version}: the player keeps its entity display name: {list:?}"
                );
                // `get players` lists the viewers the same way.
                server.run("bossbar get test:bar players");
                let chats = server.chats();
                assert_bar_display(&chats[0], 0, id, "Renamed", NamedColor::DarkRed, version);
                let list = component_arg(&chats[0], 2);
                assert_eq!(list.extra.len(), 3, "{version}: {list:?}");
                assert_eq!(list.extra[0].to_plain_string(), "Alex", "{version}");
                assert_eq!(list.extra[2].to_plain_string(), "Bravo", "{version}");
                // `list`: the bar's display name as the list.
                server.run("bossbar list");
                let chats = server.chats();
                assert_bar_display(&chats[0], 1, id, "Renamed", NamedColor::DarkRed, version);
            });
        }
    }
}
