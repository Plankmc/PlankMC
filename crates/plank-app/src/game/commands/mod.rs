//! Commands: the types shared by the command dispatcher, the built-in commands and feedback
//! delivery (M6).
//!
//! * [`CommandSource`] is who runs a command and where (vanilla's `CommandSourceStack`): a
//!   plain value, cheap to clone, built per command. Players are referred to by
//!   [`ConnectionId`], never borrowed.
//! * [`PermissionSet`] / [`Permission`] are the 26.x permission model (M6 design D6): a command
//!   level 0-4 that also grants the `commands/entity_selectors` atom from level 2.
//! * [`Feedback`] is what a command reports (D7); one delivery function applies vanilla's
//!   rules (accepted by the sender, `send_command_feedback`, the grey italic admin broadcast,
//!   `log_admin_commands`, red failures).
//! * [`CommandResult`] is a command's outcome, including [`CommandResult::Pending`] for
//!   commands that finish when an asynchronous completion arrives (D18).
//!
//! Dispatch is not implemented yet: console and RCON input is answered with vanilla's
//! "unknown command" error ([`unknown_command_text`]).

use plank_ports::{ConnectionId, LevelId};
use plank_types::{Identifier, TextComponent, Vec3};

/// Identifies one RCON request (assigned by the RCON adapter).
pub type RconId = u64;

/// Who receives a command's messages (vanilla's `CommandSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sender {
    /// A player (accepts success feedback while `send_command_feedback` is on).
    Player(ConnectionId),
    /// The server console (logs what it receives).
    Console,
    /// An RCON request (collects what it receives as the response text).
    Rcon(RconId),
    /// Receives nothing (vanilla's `CommandSource.NULL`).
    Null,
}

/// The origin of local (`^`) coordinates (vanilla's `EntityAnchorArgument.Anchor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Anchor {
    /// The entity's feet (the default).
    #[default]
    Feet,
    /// The entity's eyes.
    Eyes,
}

/// The highest command permission level (vanilla's `PermissionLevel.OWNERS`).
pub const MAX_PERMISSION_LEVEL: u8 = 4;

/// The level from which a [`PermissionSet`] grants the entity selector atom (gamemasters).
pub const ENTITY_SELECTORS_LEVEL: u8 = 2;

/// The atom that allows entity selectors in arguments (`minecraft:commands/entity_selectors`).
pub const ENTITY_SELECTORS_ATOM: &str = "commands/entity_selectors";

/// One permission (vanilla's `Permission`): a command level or a named atom.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Command permission level 0-4 (`minecraft:command_level`).
    CommandLevel(u8),
    /// A named permission (`minecraft:atom`), e.g. `minecraft:commands/entity_selectors`.
    Atom(Identifier),
}

/// What a source may do (vanilla's `LevelBasedPermissionSet`; unions and plugin atoms come
/// later).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PermissionSet {
    level: u8,
}

impl PermissionSet {
    /// No permissions (level 0, `ALL`).
    pub const NONE: Self = Self { level: 0 };
    /// Every permission (level 4, `OWNERS`): the console and RCON.
    pub const OWNER: Self = Self {
        level: MAX_PERMISSION_LEVEL,
    };

    /// The set of a command level; levels above 4 are clamped like vanilla's
    /// `PermissionLevel.byId`.
    pub const fn level_based(level: u8) -> Self {
        Self {
            level: if level > MAX_PERMISSION_LEVEL {
                MAX_PERMISSION_LEVEL
            } else {
                level
            },
        }
    }

    /// The command level 0-4.
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// Whether the set grants `permission`: a level passes at that level or higher; the only
    /// atom granted is `commands/entity_selectors`, from level 2.
    pub fn has(&self, permission: &Permission) -> bool {
        match permission {
            Permission::CommandLevel(level) => self.level >= *level,
            Permission::Atom(atom) => {
                self.level >= ENTITY_SELECTORS_LEVEL
                    && atom.namespace() == "minecraft"
                    && atom.path() == ENTITY_SELECTORS_ATOM
            }
        }
    }

    /// Shorthand for `has(&Permission::CommandLevel(level))`.
    pub fn has_level(&self, level: u8) -> bool {
        self.level >= level
    }
}

/// Who runs a command, where, and with which rights (vanilla's `CommandSourceStack`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandSource {
    /// Who receives the messages.
    pub sender: Sender,
    /// Execution position (base of `~` coordinates and selector distances).
    pub pos: Vec3,
    /// Execution rotation as `(pitch, yaw)` in degrees.
    pub rot: (f32, f32),
    /// Execution level.
    pub level: LevelId,
    /// Permissions.
    pub permissions: PermissionSet,
    /// The name shown in admin broadcasts (`[Name: message]`).
    pub display_name: TextComponent,
    /// The plain name (`Server`, `Rcon`, a player name): ban sources, logs.
    pub text_name: String,
    /// The executing player (`@s`), if any.
    pub entity: Option<ConnectionId>,
    /// Suppresses all output.
    pub silent: bool,
    /// Origin of local coordinates.
    pub anchor: Anchor,
}

impl CommandSource {
    /// The console: level 4, named `Server`, at the world spawn (block corner) with rotation
    /// `0, 0`.
    pub fn console(level: LevelId, spawn: Vec3) -> Self {
        Self::constant(Sender::Console, "Server", level, spawn)
    }

    /// An RCON request: level 4, named `Rcon`, at the overworld spawn (block corner).
    pub fn rcon(id: RconId, spawn: Vec3) -> Self {
        Self::constant(Sender::Rcon(id), "Rcon", LevelId::OVERWORLD, spawn)
    }

    /// A player's source.
    #[allow(clippy::too_many_arguments, reason = "mirrors vanilla's source fields")]
    pub fn player(
        connection: ConnectionId,
        name: &str,
        display_name: TextComponent,
        pos: Vec3,
        rot: (f32, f32),
        level: LevelId,
        permissions: PermissionSet,
    ) -> Self {
        Self {
            sender: Sender::Player(connection),
            pos,
            rot,
            level,
            permissions,
            display_name,
            text_name: name.to_owned(),
            entity: Some(connection),
            silent: false,
            anchor: Anchor::Feet,
        }
    }

    fn constant(sender: Sender, name: &str, level: LevelId, pos: Vec3) -> Self {
        Self {
            sender,
            pos,
            rot: (0.0, 0.0),
            level,
            permissions: PermissionSet::OWNER,
            display_name: TextComponent::text(name),
            text_name: name.to_owned(),
            entity: None,
            silent: false,
            anchor: Anchor::Feet,
        }
    }
}

/// Something a command reports (M6 D7). Delivery applies vanilla's rules in one place.
#[derive(Debug, Clone, PartialEq)]
pub enum Feedback {
    /// A success message to the source; with `broadcast`, also to online ops as a grey italic
    /// `[Name: message]` (and to the console log when `log_admin_commands` is on).
    Success {
        /// The message.
        message: TextComponent,
        /// Whether ops are informed.
        broadcast: bool,
    },
    /// A failure message to the source, in red.
    Failure(TextComponent),
    /// A system message to one player regardless of the source (e.g. `gameMode.changed`).
    System {
        /// The receiving player.
        to: ConnectionId,
        /// The message.
        message: TextComponent,
    },
}

/// Identifies a command waiting for an asynchronous completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PendingToken(pub u64);

/// The outcome of running a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandResult {
    /// Finished with this result value (0 usually means nothing happened).
    Value(i32),
    /// Finishes later, when the completion for this token arrives (D18): `/save-all flush`
    /// waits for storage, name lookups for the profile API.
    Pending(PendingToken),
}

/// How many characters of input vanilla shows before the error cursor.
const CONTEXT_AMOUNT: usize = 10;

/// The English text of the "unknown command" error for `input` with the cursor at `cursor`
/// (in UTF-16 units), merged into one message the way Paper sends it (M6 D3): the error, a
/// newline, then the context line (`...` when more than ten characters precede the cursor, the
/// ten characters before it, the rest of the input and `<--[HERE]`).
pub fn unknown_command_text(input: &str, cursor: usize) -> String {
    let units: Vec<u16> = input.encode_utf16().collect();
    let cursor = cursor.min(units.len());
    let mut text = plank_data::lang::translate("command.unknown.command", &[] as &[&str]);
    text.push('\n');
    if cursor > CONTEXT_AMOUNT {
        text.push_str("...");
    }
    let start = cursor.saturating_sub(CONTEXT_AMOUNT);
    text.push_str(&String::from_utf16_lossy(&units[start..cursor]));
    text.push_str(&String::from_utf16_lossy(&units[cursor..]));
    text.push_str(plank_data::lang::get_or_key("command.context.here"));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_sets_follow_vanilla_levels() {
        let selectors = Permission::Atom(Identifier::minecraft(ENTITY_SELECTORS_ATOM).unwrap());
        assert!(!PermissionSet::NONE.has(&selectors));
        assert!(PermissionSet::level_based(2).has(&selectors));
        assert!(PermissionSet::NONE.has(&Permission::CommandLevel(0)));
        assert!(!PermissionSet::level_based(2).has(&Permission::CommandLevel(3)));
        assert!(PermissionSet::OWNER.has_level(4));
        assert_eq!(PermissionSet::level_based(9), PermissionSet::OWNER);
        let other = Permission::Atom(Identifier::minecraft("chat/send_messages").unwrap());
        assert!(!PermissionSet::OWNER.has(&other));
    }

    #[test]
    fn console_and_rcon_sources() {
        let console = CommandSource::console(LevelId::OVERWORLD, Vec3::new(0.0, 64.0, 0.0));
        assert_eq!(console.text_name, "Server");
        assert_eq!(console.permissions, PermissionSet::OWNER);
        assert_eq!(console.entity, None);
        let rcon = CommandSource::rcon(3, Vec3::new(0.0, 64.0, 0.0));
        assert_eq!(rcon.sender, Sender::Rcon(3));
        assert_eq!(rcon.display_name, TextComponent::text("Rcon"));
        let player = CommandSource::player(
            7,
            "Steve",
            TextComponent::text("Steve"),
            Vec3::new(1.0, 2.0, 3.0),
            (0.0, 90.0),
            LevelId::OVERWORLD,
            PermissionSet::NONE,
        );
        assert_eq!(player.entity, Some(7));
        assert_eq!(player.sender, Sender::Player(7));
    }

    #[test]
    fn unknown_command_context() {
        assert_eq!(
            unknown_command_text("foo bar", 0),
            "Unknown or incomplete command. See below for error\nfoo bar<--[HERE]"
        );
        assert_eq!(
            unknown_command_text("gamemode creative x", 18),
            "Unknown or incomplete command. See below for error\n... creative x<--[HERE]"
        );
    }
}
