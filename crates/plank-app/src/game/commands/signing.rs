//! The signed arguments of a `chat_command_signed`: which arguments a client signs, and the
//! check of each signature on the sender's chat chain (vanilla's `SignableCommand` and
//! `collectSignedArguments`).

use plank_brigadier::ParseResults;
use plank_protocol::packets::play::{ChatCommandSigned, MessageSignature};
use plank_types::log_line;
use tracing::{error, warn};
use uuid::Uuid;

use super::arguments::MessageArgument;
use super::{CommandSource, Dispatcher};
use crate::game::secure_chat::{DecodeFailure, Decoded, PlayerChatState, SignedBody};

/// One `message` argument of a signed command as it goes out again.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SignedArgument {
    name: String,
    /// The chain index; 0 without a chat session.
    pub index: i32,
    /// `None` without a chat session.
    pub signature: Option<MessageSignature>,
    /// The signed body's timestamp (epoch milliseconds).
    pub timestamp: i64,
    /// The signed body's salt.
    pub salt: i64,
    /// The acknowledged messages the signature covers.
    pub last_seen: Vec<MessageSignature>,
}

/// The arguments of one signed command, in the order the client listed them.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct SignedArguments {
    sender: Uuid,
    arguments: Vec<SignedArgument>,
}

impl SignedArguments {
    /// The sender and the argument `name`, when the client's command carried it.
    pub fn argument(&self, name: &str) -> Option<(Uuid, SignedArgument)> {
        self.arguments
            .iter()
            .rev()
            .find(|argument| argument.name == name)
            .map(|argument| (self.sender, argument.clone()))
    }
}

/// The name and text of every argument of `parse` that a client signs: the `message`
/// arguments, up to a redirect back to the root (`execute ... run`).
pub(crate) fn signable_arguments(
    dispatcher: &Dispatcher,
    parse: &ParseResults<CommandSource>,
) -> Vec<(String, String)> {
    let input = parse.reader().string();
    let root = parse.context().root_node();
    let mut context = Some(parse.context());
    let mut found = Vec::new();
    while let Some(current) = context {
        for parsed in current.nodes() {
            let node = dispatcher.tree().node(parsed.node());
            let is_message = node
                .argument_type()
                .is_some_and(|kind| (**kind).as_any().is::<MessageArgument>());
            if is_message && let Some(argument) = current.argument(node.name()) {
                found.push((node.name().to_owned(), argument.range().get(input)));
            }
        }
        context = current.child().filter(|child| child.root_node() != root);
    }
    found
}

/// Checks a signed command's signatures against its `arguments` on the sender's chain. A
/// command without any signature is decoded as unsigned arguments, which only a sender
/// without a chat session (and no enforcement) passes.
pub(crate) fn verify(
    chat: &mut PlayerChatState,
    sender: Uuid,
    arguments: &[(String, String)],
    packet: &ChatCommandSigned,
    last_seen: &[MessageSignature],
    enforce: bool,
) -> Result<SignedArguments, DecodeFailure> {
    let now = crate::game::now_ms();
    let mut signed = SignedArguments {
        sender,
        arguments: Vec::new(),
    };
    let entries = &packet.argument_signatures.0;
    if entries.is_empty() {
        for (name, value) in arguments {
            let body = SignedBody {
                content: value,
                timestamp: now,
                salt: 0,
                last_seen: &[],
            };
            let decoded = chat.unpack(None, &body, now, enforce)?;
            signed.arguments.push(argument(name, decoded, &body));
        }
        return Ok(signed);
    }
    let mismatch = || {
        error!(
            "Signed command mismatch between server and client ('{}')",
            log_line(&packet.command.0)
        );
        DecodeFailure::InvalidCommandSignature
    };
    for entry in entries {
        let Some((name, value)) = arguments.iter().find(|(name, _)| *name == entry.name.0) else {
            chat.break_chain();
            return Err(mismatch());
        };
        let body = SignedBody {
            content: value,
            timestamp: packet.timestamp,
            salt: packet.salt,
            last_seen,
        };
        let decoded = chat.unpack(Some(&entry.signature), &body, now, enforce)?;
        signed.arguments.push(argument(name, decoded, &body));
    }
    if arguments
        .iter()
        .any(|(name, _)| signed.argument(name).is_none())
    {
        return Err(mismatch());
    }
    Ok(signed)
}

/// The decoded argument; without a session it is an unsigned body of the present time.
fn argument(name: &str, decoded: Decoded, body: &SignedBody<'_>) -> SignedArgument {
    match decoded {
        Decoded::Unsigned => SignedArgument {
            name: name.to_owned(),
            index: 0,
            signature: None,
            timestamp: crate::game::now_ms(),
            salt: 0,
            last_seen: Vec::new(),
        },
        Decoded::Signed {
            link,
            signature,
            older_than_five_minutes,
        } => {
            if older_than_five_minutes {
                warn!(
                    "Received expired chat: '{}'. Is the client/server system time \
                     unsynchronized?",
                    body.content
                );
            }
            SignedArgument {
                name: name.to_owned(),
                index: link.index,
                signature: Some(signature),
                timestamp: body.timestamp,
                salt: body.salt,
                last_seen: body.last_seen.to_vec(),
            }
        }
    }
}
