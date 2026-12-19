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
use plank_types::text::TranslationArg;

use super::admin_common::players;
use crate::game::boss::BossTracker;
use crate::game::commands::arguments::{
    ComponentArgument, EntityArgument, IdentifierArgument, ParsedComponent,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};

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

/// `CustomBossEvent.getDisplayName`: the bar's name in square brackets, in its color,
/// carrying a hover and insertion of its id.
fn formatted_bar_name(id: &str, bar: &CustomBossBar) -> TextComponent {
    use plank_types::text::{HoverEvent, NamedColor, TextColor};

    let mut inner = bar.event.name().clone();
    inner.style.insertion = Some(id.to_owned());
    inner.style.hover_event = Some(HoverEvent::ShowText(Box::new(TextComponent::text(
        id.to_owned(),
    ))));
    let mut formatted = TextComponent::translatable("chat.square_brackets", vec![inner]);
    formatted.style.color = Some(TextColor::Named(match bar.event.color() {
        BossBarColor::Pink => NamedColor::Red,
        BossBarColor::Blue => NamedColor::Blue,
        BossBarColor::Red => NamedColor::DarkRed,
        BossBarColor::Green => NamedColor::Green,
        BossBarColor::Yellow => NamedColor::Yellow,
        BossBarColor::Purple => NamedColor::DarkBlue,
        BossBarColor::White => NamedColor::White,
    }));
    formatted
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
    let display = formatted_bar_name(id, &bar);
    exec.state().custom_bossbars.insert(id.to_owned(), bar);
    let count = i32::try_from(exec.state().custom_bossbars.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable("commands.bossbar.create.success", vec![display]),
        true,
    );
    Ok(count.into())
}

fn remove(exec: &mut Exec<'_>, id: &str) -> CommandOutcome {
    let Some(mut bar) = exec.state().custom_bossbars.remove(id) else {
        return Err(unknown(id));
    };
    // A remove to every viewer: hide the bar, then send what it queued.
    bar.event.set_visible(false);
    let state = exec.state();
    BossTracker.send(&mut bar.event, &mut state.players);
    exec.success(
        TextComponent::translatable(
            "commands.bossbar.remove.success",
            vec![formatted_bar_name(id, &bar)],
        ),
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
    let names = crate::game::commands::arguments::join_components(
        exec.state()
            .custom_bossbars
            .iter()
            .map(|(bar_id, bar)| formatted_bar_name(bar_id, bar))
            .collect(),
        &TextComponent::text(", ").color(plank_types::text::TextColor::Named(
            plank_types::text::NamedColor::Gray,
        )),
    );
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
    // The viewers' display names (`ComponentUtils.formatList(players, Player::getDisplayName)`),
    // read before the bar itself is borrowed for the answer.
    let player_names = {
        let ids: Vec<i32> = exec
            .state()
            .custom_bossbars
            .get(id)
            .map_or_else(Vec::new, |bar| bar.event.players().to_vec());
        crate::game::commands::arguments::join_components(
            ids.iter()
                .filter_map(|id| {
                    exec.state()
                        .players
                        .values()
                        .find(|p| p.entity_id() == *id)
                        .map(|p| crate::game::chat::display_name(p.name(), p.uuid()))
                })
                .collect(),
            &TextComponent::text(", ").color(plank_types::text::TextColor::Named(
                plank_types::text::NamedColor::Gray,
            )),
        )
    };
    let (message, value) = {
        let Some(bar) = exec.state().custom_bossbars.get(id) else {
            return Err(unknown(id));
        };
        let display = formatted_bar_name(id, bar);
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
                let (key, visible) = if bar.event.visible() {
                    ("commands.bossbar.get.visible.visible", 1)
                } else {
                    ("commands.bossbar.get.visible.hidden", 0)
                };
                (TextComponent::translatable(key, vec![display]), visible)
            }
            "players" => {
                let count = i32::try_from(bar.event.players().len()).unwrap_or(i32::MAX);
                let message = if bar.event.players().is_empty() {
                    TextComponent::translatable("commands.bossbar.get.players.none", vec![display])
                } else {
                    TextComponent::translatable_with(
                        "commands.bossbar.get.players.some",
                        vec![display.into(), count.into(), player_names.into()],
                    )
                };
                (message, count)
            }
            _ => (TextComponent::text(setting.to_owned()), 1),
        }
    };
    exec.success(message, true);
    Ok(value.into())
}

fn set_name(exec: &mut Exec<'_>, id: &str, name: TextComponent) -> CommandOutcome {
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    bar.event.set_name(name);
    let display = formatted_bar_name(id, &bar);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable("commands.bossbar.set.name.success", vec![display.clone()]),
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
    let display = formatted_bar_name(id, &bar);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable("commands.bossbar.set.color.success", vec![display.clone()]),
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
    let display = formatted_bar_name(id, &bar);
    finish(
        exec,
        id,
        bar,
        TextComponent::translatable("commands.bossbar.set.style.success", vec![display.clone()]),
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
    let display = formatted_bar_name(id, &bar);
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
    let display = formatted_bar_name(id, &bar);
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
    let display = formatted_bar_name(id, &bar);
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
    let ids: Vec<i32> = targets
        .iter()
        .filter_map(|target| {
            exec.state()
                .players
                .get(&target.connection)
                .map(crate::game::player::Player::entity_id)
        })
        .collect();
    let mut bar = exec
        .state()
        .custom_bossbars
        .remove(id)
        .ok_or_else(|| unknown(id))?;
    let before = bar.event.players().to_vec();
    if before == ids {
        exec.state().custom_bossbars.insert(id.to_owned(), bar);
        return Err(command_error_key_with(
            "commands.bossbar.set.players.unchanged",
            Vec::new(),
        ));
    }
    for player in before {
        if !ids.contains(&player) {
            bar.event.remove_player(player);
        }
    }
    for player in &ids {
        bar.event.add_player(*player);
    }
    bar.players = targets.iter().map(|target| target.name.clone()).collect();
    let message = if targets.is_empty() {
        TextComponent::translatable(
            "commands.bossbar.set.players.success.none",
            vec![formatted_bar_name(id, &bar)],
        )
    } else {
        TextComponent::translatable_with(
            "commands.bossbar.set.players.success.some",
            vec![
                formatted_bar_name(id, &bar).into(),
                i32::try_from(targets.len()).unwrap_or(i32::MAX).into(),
                TextComponent::text(join_names(targets)).into(),
            ],
        )
    };
    let result = i32::try_from(bar.event.players().len()).unwrap_or(i32::MAX);
    finish(exec, id, bar, message, result)
}

fn join_names(targets: &[crate::game::commands::arguments::world::PlayerView]) -> String {
    targets
        .iter()
        .map(|target| target.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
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
