//! `/me <action>` (everyone; vanilla `EmoteCommands`).
//!
//! Broadcasts the action to every player as `emote_command` bound to the source's display
//! name (`* name action`) and logs it, tagged `Not Secure` when unsigned
//! (`[Not Secure] * Alpha waves`). A signed command's action is the sender's `player_chat`, any other `disguised_chat` (see
//! [`CommandMessage`](crate::game::chat::CommandMessage)). The result is 1.

use plank_brigadier::{argument, literal};

use super::msg::{bind, command_message};
use crate::game::chat::broadcast_command_chat;
use crate::game::commands::arguments::MessageArgument;
use crate::game::commands::{BuilderExt, CommandRegistry};

pub(super) fn register(registry: &mut CommandRegistry) {
    let action = argument("action", MessageArgument).runs(registry, |context, exec| {
        let message = command_message(context, exec, "action")?;
        let chat_type = bind(exec, "minecraft:emote_command");
        broadcast_command_chat(
            &mut exec.state().players,
            &message,
            &chat_type,
            "chat.type.emote",
        );
        Ok(1.into())
    });
    registry.register(literal("me").then(action));
}
