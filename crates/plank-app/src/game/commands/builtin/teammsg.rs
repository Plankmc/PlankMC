//! `/teammsg <message>` with the redirect `/tm` (everyone; vanilla `TeamMsgCommand`): the
//! message goes to every online player on the source entity's team, the source included,
//! as `team_msg_command_outgoing` to the source and `team_msg_command_incoming` to the
//! others, both bound to the formatted team name. Without an entity or without a team
//! the command fails.

use plank_brigadier::{argument, literal};
use plank_protocol::packets::play::ChatTypeBound;
use plank_types::TextComponent;
use plank_types::text::{ClickEvent, HoverEvent};

use super::msg::{bind, command_message};
use crate::game::chat::send_command_chat;
use crate::game::commands::arguments::{MessageArgument, world::CommandWorld};
use crate::game::commands::level_change::source_target;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;

pub(super) fn register(registry: &mut CommandRegistry) {
    let message =
        argument("message", MessageArgument).runs(registry, |context, exec| run(context, exec));
    let node = registry.register(literal("teammsg").then(message));
    registry.register(literal("tm").redirect(node));
}

/// `TeamMsgCommand`'s body.
fn run(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let source = source_target(exec)?;
    let (holder, source_connection) = match &source {
        SelectorTarget::Player(player) => (player.name.clone(), Some(player.connection)),
        // `Entity.getScoreboardName` is the UUID string for non-players.
        SelectorTarget::Entity(entity) => (entity.uuid.to_string(), None),
    };
    let Some(team) =
        crate::game::scoreboard::team_for_holder(&exec.state().scoreboard.board, &holder)
    else {
        return Err(command_error_key(
            "commands.teammsg.failed.noteam",
            Vec::new(),
        ));
    };
    let players = StateWorld::new(exec.state()).players();
    let receivers: Vec<_> = players
        .iter()
        .filter(|player| {
            Some(player.connection) == source_connection || team.players.contains(&player.name)
        })
        .cloned()
        .collect();
    if receivers.is_empty() {
        return Ok(0.into());
    }
    let message = command_message(context, exec, "message")?;
    // `team.getFormattedDisplayName().withStyle(SUGGEST_STYLE)`.
    let mut team_name = crate::game::scoreboard::formatted_team_name(&team);
    team_name.style.hover_event = Some(HoverEvent::ShowText(Box::new(
        TextComponent::translatable("chat.type.team.hover", Vec::new()),
    )));
    team_name.style.click_event = Some(ClickEvent::SuggestCommand("/teammsg ".to_owned()));
    let mut incoming = bind(exec, "minecraft:team_msg_command_incoming");
    incoming.target_name = Some(team_name.clone());
    let mut outgoing = bind(exec, "minecraft:team_msg_command_outgoing");
    outgoing.target_name = Some(team_name);
    for receiver in &receivers {
        let bound: &ChatTypeBound = if Some(receiver.connection) == source_connection {
            &outgoing
        } else {
            &incoming
        };
        if let Some(player) = exec.state().players.get_mut(&receiver.connection) {
            send_command_chat(player, &message, bound);
        }
    }
    Ok(i32::try_from(receivers.len()).unwrap_or(i32::MAX).into())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use plank_protocol::packets::play::Serverbound;
    use plank_protocol::packets::play::{
        ArgumentSignatures, ChatCommandSigned, DisguisedChat, LastSeenUpdate, PlayerChat,
    };
    use plank_protocol::types::BoundedString;

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{key, server};
    use crate::game::Inbound;
    use crate::game::chat::chat_type_id;
    use crate::game::commands::arguments::english;

    /// Both teammates get the message: the source as outgoing, the other as incoming,
    /// each bound to the (formatted) team name; `/tm` is the same command.
    #[test]
    fn teammates_receive() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, bravo) = two();
                server.run("team add red");
                server.run("team join red @a");
                server.chats();
                server.run("teammsg hello team");
                // Alex (the source): one disguised chat, outgoing, target = [red].
                let own = decoded::<DisguisedChat>(&server.alex);
                assert_eq!(own.len(), 1, "{version}: {own:?}");
                assert_eq!(
                    own[0].chat_type.chat_type,
                    chat_type_id("minecraft:team_msg_command_outgoing"),
                    "{version}"
                );
                assert_eq!(english(&own[0].message), "hello team", "{version}");
                assert!(
                    own[0]
                        .chat_type
                        .target_name
                        .as_ref()
                        .is_some_and(|t| key(t) == "chat.square_brackets"),
                    "{version}: {:?}",
                    own[0].chat_type.target_name
                );
                // Bravo: incoming.
                let other = decoded::<DisguisedChat>(&bravo);
                assert_eq!(other.len(), 1, "{version}: {other:?}");
                assert_eq!(
                    other[0].chat_type.chat_type,
                    chat_type_id("minecraft:team_msg_command_incoming"),
                    "{version}"
                );
                assert_eq!(english(&other[0].message), "hello team", "{version}");
                assert!(decoded::<PlayerChat>(&bravo).is_empty(), "{version}");
                // The redirect sends the same.
                server.run("tm again");
                assert_eq!(decoded::<DisguisedChat>(&server.alex).len(), 2, "{version}");
                assert_eq!(decoded::<DisguisedChat>(&bravo).len(), 2, "{version}");
            });
        }
    }

    /// No team: the noteam failure, for a player and through the redirect alike.
    #[test]
    fn without_a_team_it_fails() {
        let mut server = server();
        server.run("teammsg hello");
        assert_eq!(server.only_key(), "commands.teammsg.failed.noteam");
        server.run("tm hello");
        assert_eq!(server.only_key(), "commands.teammsg.failed.noteam");
    }

    /// A signed command reaches the teammates as player chat from the sender.
    #[test]
    fn signed_reaches_as_player_chat() {
        let (mut server, bravo) = two();
        server.run("team add red");
        server.run("team join red @a");
        server.chats();
        server.state.handle(
            Inbound::Packet {
                connection: 2,
                packet: Serverbound::ChatCommandSigned(ChatCommandSigned {
                    command: BoundedString("teammsg signed hello".to_owned()),
                    timestamp: 0,
                    salt: 0,
                    argument_signatures: ArgumentSignatures(Vec::new()),
                    last_seen: LastSeenUpdate::default(),
                }),
            },
            Instant::now(),
        );
        let chats = decoded::<PlayerChat>(&server.alex);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(chats[0].body.content, "signed hello");
        assert!(decoded::<DisguisedChat>(&bravo).is_empty());
    }
}
