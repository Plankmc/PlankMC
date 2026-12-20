//! `/msg <targets> <message>` with the redirects `/tell` and `/w` (everyone; vanilla
//! `MsgCommand`).
//!
//! For each target the source gets the message as `msg_command_outgoing` (its display name,
//! the target's display name) and the target gets it as `msg_command_incoming` (the source's
//! display name). A player source receives it as chat; the console and RCON get the decorated
//! text (`commands.message.display.outgoing`, grey italic) as a system message. The result is
//! the number of targets. Nothing is logged.
//!
//! How the message travels (see [`CommandMessage`]): from `chat_command_signed` it is the
//! sender's `player_chat` (relayed without its signature: Plank does not verify argument
//! signatures yet), otherwise `disguised_chat`, like vanilla's `resolveChatMessage`. Chat
//! filtering (`chat.filtered_full`) is not modelled.

use plank_brigadier::{CommandSyntaxError, argument, literal};
use plank_protocol::packets::play::ChatTypeBound;
use plank_types::TextComponent;
use plank_types::text::{NamedColor, TextColor};

use super::admin_common::players;
use crate::game::chat::{CommandMessage, chat_type_id, send_command_chat};
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{EntityArgument, MessageArgument, ParsedMessage};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{BuilderExt, CommandRegistry, Context, Exec, Sender};

pub(super) fn register(registry: &mut CommandRegistry) {
    let message = argument("message", MessageArgument).runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        let message = command_message(context, exec, "message")?;
        send(exec, &targets, &message);
        Ok(i32::try_from(targets.len()).unwrap_or(i32::MAX).into())
    });
    let node = literal("msg").then(argument("targets", EntityArgument::players()).then(message));
    let msg = registry.register(node);
    registry.register(literal("tell").redirect(msg));
    registry.register(literal("w").redirect(msg));
}

/// The `message` argument `name` as vanilla's `MessageArgument.resolveChatMessage` hands it
/// on: selectors resolved for the content; the sender's message for a signed command, a
/// system message otherwise.
pub(super) fn command_message(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<CommandMessage, CommandSyntaxError> {
    let parsed = context.argument::<ParsedMessage>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let content = parsed.resolve(&source, &StateWorld::new(state))?;
    let sender = if source.signed_command {
        source
            .entity
            .and_then(|connection| state.players.get(&connection))
            .map(crate::game::player::Player::uuid)
    } else {
        None
    };
    Ok(CommandMessage {
        sender,
        text: parsed.text().to_owned(),
        content,
        timestamp: crate::game::now_ms(),
    })
}

/// `ChatType.bind(chat_type, source)`: the source's display name as the sender.
pub(super) fn bind(exec: &Exec<'_>, chat_type: &str) -> ChatTypeBound {
    ChatTypeBound {
        chat_type: chat_type_id(chat_type),
        name: exec.source().display_name.clone(),
        target_name: None,
    }
}

/// `MsgCommand.sendMessage`.
fn send(exec: &mut Exec<'_>, targets: &[PlayerView], message: &CommandMessage) {
    let incoming = bind(exec, "minecraft:msg_command_incoming");
    for target in targets {
        let mut outgoing = bind(exec, "minecraft:msg_command_outgoing");
        outgoing.target_name = Some(target.display_name.clone());
        // `source.sendChatMessage(tracked, false, outgoing)`.
        let source = exec.source().clone();
        if !source.silent {
            match source.sender {
                Sender::Player(connection) => {
                    if let Some(player) = exec.state().players.get_mut(&connection) {
                        send_command_chat(player, message, &outgoing);
                    }
                }
                Sender::Console | Sender::Rcon(_) | Sender::CommandBlock { .. } => {
                    // `chatType.decorate(content)`: the outgoing type's text and style.
                    let mut decorated = TextComponent::translatable(
                        "commands.message.display.outgoing",
                        vec![target.display_name.clone(), message.decorated()],
                    )
                    .color(TextColor::Named(NamedColor::Gray));
                    decorated.style.italic = Some(true);
                    exec.success(decorated, false);
                }
                Sender::Null => {}
            }
        }
        if let Some(player) = exec.state().players.get_mut(&target.connection) {
            send_command_chat(player, message, &incoming);
        }
    }
}
