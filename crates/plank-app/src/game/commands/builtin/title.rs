//! `/title <targets> (clear|reset|title|subtitle|actionbar|times)` (level 2; vanilla
//! `TitleCommand`).
//!
//! Each target gets the packet (`clear_titles` without or with the timing reset,
//! `set_title_text`, `set_subtitle_text`, `set_action_bar_text` with the component resolved
//! against the source, or `set_titles_animation`), then vanilla's response tracker reports
//! `commands.title.<kind>.single` (display name) for one target or `.multiple` (count) for
//! several, broadcast to ops. The result is the number of targets.

use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::{
    ClearTitles, SetActionBarText, SetSubtitleText, SetTitleText, SetTitlesAnimation,
};
use plank_protocol::{Encode, Packet};
use plank_types::TextComponent;

use super::admin_common::players;
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{
    ComponentArgument, EntityArgument, ParsedComponent, TimeArgument,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let clear = literal("clear").runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        send_to_all(exec, &targets, &ClearTitles { reset_times: false });
        Ok(feedback(exec, &targets, "cleared").into())
    });
    let reset = literal("reset").runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        send_to_all(exec, &targets, &ClearTitles { reset_times: true });
        Ok(feedback(exec, &targets, "reset").into())
    });
    let title = show(registry, "title", "show.title", |text| SetTitleText {
        text,
    });
    let subtitle = show(registry, "subtitle", "show.subtitle", |text| {
        SetSubtitleText { text }
    });
    let actionbar = show(registry, "actionbar", "show.actionbar", |text| {
        SetActionBarText { text }
    });
    let fade_out = argument("fadeOut", TimeArgument::time()).runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        let packet = SetTitlesAnimation {
            fade_in: *context.argument::<i32>("fadeIn")?,
            stay: *context.argument::<i32>("stay")?,
            fade_out: *context.argument::<i32>("fadeOut")?,
        };
        send_to_all(exec, &targets, &packet);
        Ok(feedback(exec, &targets, "times").into())
    });
    let times = literal("times").then(
        argument("fadeIn", TimeArgument::time())
            .then(argument("stay", TimeArgument::time()).then(fade_out)),
    );
    let targets = argument("targets", EntityArgument::players())
        .then(clear)
        .then(reset)
        .then(title)
        .then(subtitle)
        .then(actionbar)
        .then(times);
    let node = literal("title")
        .requires(Requirement::Level(LEVEL))
        .then(targets);
    registry.register(node);
}

/// `literal(name).then(argument("title", component))` running `showTitle` with `packet`.
fn show<P: Packet + Encode + 'static>(
    registry: &mut CommandRegistry,
    name: &str,
    kind: &'static str,
    packet: fn(TextComponent) -> P,
) -> Builder {
    let title = argument("title", ComponentArgument).runs(registry, move |context, exec| {
        show_title(context, exec, kind, packet)
    });
    literal(name).then(title)
}

fn show_title<P: Packet + Encode>(
    context: &Context,
    exec: &mut Exec<'_>,
    kind: &str,
    packet: fn(TextComponent) -> P,
) -> CommandOutcome {
    let targets = players(context, exec, "targets")?;
    let component = context.argument::<ParsedComponent>("title")?.clone();
    for target in &targets {
        let source = exec.source().clone();
        // `ComponentUtils.resolve` with the recipient as the default scoreboard entity:
        // a wildcard score shows each target's own value.
        let resolved =
            component.resolve_for(&source, &StateWorld::new(exec.state()), Some(&target.name))?;
        if let Some(player) = exec.state().players.get_mut(&target.connection) {
            player.send(&packet(resolved));
        }
    }
    Ok(feedback(exec, &targets, kind).into())
}

fn send_to_all<P: Packet + Encode>(exec: &mut Exec<'_>, targets: &[PlayerView], packet: &P) {
    for target in targets {
        if let Some(player) = exec.state().players.get_mut(&target.connection) {
            player.send(packet);
        }
    }
}

/// `CommandResponseTracker.sendFeedback(source, true, messages)`:
/// `commands.title.<kind>.single` with the display name of a single target, `.multiple` with
/// the count otherwise. Returns the count.
fn feedback(exec: &mut Exec<'_>, targets: &[PlayerView], kind: &str) -> i32 {
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets {
        [only] => TextComponent::translatable(
            format!("commands.title.{kind}.single"),
            vec![only.display_name.clone()],
        ),
        _ => TextComponent::translatable_with(
            format!("commands.title.{kind}.multiple"),
            vec![count.into()],
        ),
    };
    exec.success(message, true);
    count
}
