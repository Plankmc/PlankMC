//! `/say <message>` (level 2; vanilla `SayCommand`).
//!
//! Broadcasts the message to every player as `say_command` bound to the source's display name
//! (`[name] message`) and logs it, tagged `Not Secure` when unsigned
//! (`[Not Secure] [Server] hello`). A signed command's message is the sender's `player_chat`, any other `disguised_chat` (see
//! [`CommandMessage`](crate::game::chat::CommandMessage)). The result is 1.

use plank_brigadier::{Requirement, argument, literal};

use super::msg::{bind, command_message};
use crate::game::chat::broadcast_command_chat;
use crate::game::commands::arguments::MessageArgument;
use crate::game::commands::{BuilderExt, CommandRegistry};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let message = argument("message", MessageArgument).runs(registry, |context, exec| {
        let message = command_message(context, exec, "message")?;
        let chat_type = bind(exec, "minecraft:say_command");
        broadcast_command_chat(
            &mut exec.state().players,
            &message,
            &chat_type,
            "chat.type.announcement",
        );
        Ok(1.into())
    });
    let node = literal("say")
        .requires(Requirement::Level(LEVEL))
        .then(message);
    registry.register(node);
}
