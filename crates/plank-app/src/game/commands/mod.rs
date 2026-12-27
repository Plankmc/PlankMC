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
//! The command core (M6 W1-A) is split into:
//!
//! * [`source`]: `impl plank_brigadier::Source for CommandSource` and the sources the game
//!   builds (player, console, RCON);
//! * [`CommandRegistry`]: the dispatcher plus the game-side executors, built once at startup
//!   from [`builtin::register_all`];
//! * [`dispatch`]: the one entry point that parses and runs a command (`Exec` gives a running
//!   command mutable access to the game), Paper's merged parse errors and pending commands
//!   (D18);
//! * [`feedback`]: vanilla's delivery rules for [`Feedback`] and the English renderer for the
//!   console and RCON;
//! * [`tree`]: the per-op-level `commands` packet cache (D5);
//! * [`suggest`]: `command_suggestion` coalescing and Paper's limits;
//! * [`throttle`]: vanilla's `TickThrottler` (command and tab-completion spam).
//!
//! # Writing a command
//!
//! A command lives in `builtin/<name>.rs` and exposes `register(&mut CommandRegistry)`, called
//! from [`builtin::register_all`]. It builds its tree with the Brigadier builders
//! ([`literal`](plank_brigadier::literal), [`argument`](plank_brigadier::argument)) and attaches
//! game code with `BuilderExt::runs`:
//!
//! ```ignore
//! pub(crate) fn register(registry: &mut CommandRegistry) {
//!     let node = literal("seed")
//!         .requires(Requirement::Level(2))
//!         .runs(registry, |_context, exec| {
//!             let seed = exec.state().world.level_state.seed();
//!             exec.success(TextComponent::text(seed.to_string()), false);
//!             Ok(1.into())
//!         });
//!     registry.register(node);
//! }
//! ```
//!
//! The closure gets the parsed [`Context`] (arguments, input) and an `Exec`: the source,
//! `&mut ServerState` through `Exec::state`, feedback (`Exec::success`, `Exec::failure`,
//! `Exec::system`) and `Exec::pending` for commands that finish on an asynchronous
//! completion. Failures that end the command are returned as [`CommandSyntaxError`]s
//! ([`command_error`], [`command_error_key`]), which the dispatcher sends in red like vanilla.

// The command tree mirrors vanilla's argument and command modules; parts of it exist ahead of
// the commands that use them (stubs and vanilla-shaped APIs), and they are kept for those.
#![allow(
    dead_code,
    unused_imports,
    reason = "vanilla-shaped command APIs exist ahead of the commands that use them"
)]

pub mod arguments;
pub mod builtin;
pub mod dispatch;
pub mod feedback;
pub(crate) mod level_change;
pub(crate) mod signing;
pub mod source;
pub mod suggest;
pub mod throttle;
pub mod tracker;
pub mod tree;
pub(crate) mod world_impl;

use std::fmt;
use std::sync::Arc;

use plank_brigadier::{
    ArgumentBuilder, CommandContext, CommandDispatcher, CommandSyntaxError, ErrorType, Message,
    MessageArg, MessageContent,
};
use plank_ports::{ConnectionId, LevelId};
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, Identifier, TextComponent, Vec3};
use rustc_hash::FxHashMap;
use uuid::Uuid;

pub(crate) use dispatch::{CommandOutcome, Exec, GameCommand, GameModifier};
pub use feedback::render_english;

/// The dispatcher type of the game.
pub type Dispatcher = CommandDispatcher<CommandSource>;
/// A parsed command as a running command sees it.
pub type Context = CommandContext<CommandSource>;
/// A Brigadier builder for game commands.
pub type Builder = ArgumentBuilder<CommandSource>;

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
    /// A command block (Paper's `CloseableCommandBlockSource`, always present): its
    /// messages are captured into its `LastOutput` while the output is tracked, success
    /// is accepted while `send_command_feedback` is on, and admins are informed while
    /// `command_block_output` is on.
    CommandBlock {
        /// Where the captured output goes.
        target: CommandBlockTarget,
        /// Whether the output is tracked (`TrackOutput` when the run started).
        track_output: bool,
    },
}

/// Where a [`Sender::CommandBlock`]'s captured output is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandBlockTarget {
    /// A command block at a position.
    Block(BlockPos),
    /// A command block minecart, by entity id.
    Entity(i32),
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
    pub const fn level(self) -> u8 {
        self.level
    }

    /// Whether the set grants `permission`: a level passes at that level or higher; the only
    /// atom granted is `commands/entity_selectors`, from level 2.
    pub fn has(self, permission: &Permission) -> bool {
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
    pub fn has_level(self, level: u8) -> bool {
        self.level >= level
    }
}

/// Receives the outcome of a nested command (`CommandResultCallback.onResult`): whether it
/// succeeded and its result value. Used by `execute store` to write a command's result.
pub type ResultCallbackFn = Arc<dyn Fn(&mut super::ServerState, bool, i32) + Send + Sync>;

/// A source's result callback (vanilla's `CommandResultCallback`), empty by default.
///
/// A callback is opaque for equality (two sources compare equal when they hold the same
/// callback allocation) and for debug output.
#[derive(Clone, Default)]
pub struct ResultCallback(pub Option<ResultCallbackFn>);

impl ResultCallback {
    /// Whether no callback is installed.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Calls the callback, if any.
    pub fn report(&self, state: &mut super::ServerState, success: bool, result: i32) {
        if let Some(callback) = &self.0 {
            callback(state, success, result);
        }
    }
}

impl fmt::Debug for ResultCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_empty() {
            "<empty>"
        } else {
            "<callback>"
        })
    }
}

impl PartialEq for ResultCallback {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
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
    /// The executing non-player entity (`@s`), by entity id, after `/execute as` picked one
    /// from the entity store. At most one of `entity` and `store_entity` is set.
    pub store_entity: Option<i32>,
    /// Suppresses all output.
    pub silent: bool,
    /// Origin of local coordinates.
    pub anchor: Anchor,
    /// The `message` arguments of a `chat_command_signed` (vanilla's
    /// `CommandSigningContext.SignedArguments`): those are relayed as the sender's player
    /// chat. `None` for every other source.
    pub signed_command: Option<Arc<signing::SignedArguments>>,
    /// Receives the result of the command that runs last in this source's chain
    /// (vanilla's `CommandSourceStack.resultCallback`, set by `execute store`).
    pub callback: ResultCallback,
}

impl CommandSource {
    /// The console: level 4, named `Server`, at the world spawn (block corner) with rotation
    /// `0, 0`.
    pub fn console(level: LevelId, spawn: Vec3) -> Self {
        Self::constant(Sender::Console, "Server", level, spawn)
    }

    /// An RCON request: level 4, named `Rcon`, in `level` at the position of the world spawn
    /// (block corner), which may lie in another level.
    pub fn rcon(id: RconId, level: LevelId, spawn: Vec3) -> Self {
        Self::constant(Sender::Rcon(id), "Rcon", level, spawn)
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
            store_entity: None,
            silent: false,
            anchor: Anchor::Feet,
            signed_command: None,
            callback: ResultCallback::default(),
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
            store_entity: None,
            silent: false,
            anchor: Anchor::Feet,
            signed_command: None,
            callback: ResultCallback::default(),
        }
    }

    /// The source with `callback` chained after the one it already has (vanilla's
    /// `CommandSourceStack.withCallback(..., CommandResultCallback::chain)`): the existing
    /// callback hears the result first, then the new one.
    pub fn with_callback(
        mut self,
        callback: impl Fn(&mut super::ServerState, bool, i32) + Send + Sync + 'static,
    ) -> Self {
        let added: ResultCallbackFn = Arc::new(callback);
        self.callback = ResultCallback(match self.callback.0.take() {
            None => Some(added),
            Some(first) => Some(Arc::new(move |state, success, result| {
                first(state, success, result);
                added(state, success, result);
            })),
        });
        self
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

impl From<i32> for CommandResult {
    fn from(value: i32) -> Self {
        Self::Value(value)
    }
}

/// A text component carried by a Brigadier [`Message`] (error texts and suggestion tooltips;
/// vanilla passes its components through Brigadier the same way). Its plain text is the
/// English rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentMessage(pub TextComponent);

impl MessageContent for ComponentMessage {
    fn string(&self) -> String {
        render_english(&self.0)
    }
}

/// A [`Message`] holding `component`.
pub fn component_message(component: TextComponent) -> Message {
    Message::new(ComponentMessage(component))
}

/// The component of a Brigadier message: the component itself for a [`ComponentMessage`],
/// otherwise its text as a literal (vanilla's `ComponentUtils.fromMessage`).
pub fn message_component(message: &Message) -> TextComponent {
    // The argument parsers carry their errors and tooltips in their own message type.
    if let Some(arguments::ComponentMessage(component)) =
        message.downcast_ref::<arguments::ComponentMessage>()
    {
        return component.clone();
    }
    match message.downcast_ref::<ComponentMessage>() {
        Some(ComponentMessage(component)) => component.clone(),
        None => TextComponent::text(message.string()),
    }
}

/// The failure text of `error` as vanilla builds it (`ComponentUtils.fromMessage` of the raw
/// message): Brigadier's built-in errors become their translatable keys with the error's
/// arguments (vanilla's `BrigadierExceptions`); application errors carry their own component.
/// Numbers stay numbers, like vanilla's primitive arguments.
pub fn error_component(error: &CommandSyntaxError) -> TextComponent {
    match error.error_type() {
        ErrorType::BuiltIn(kind) => TextComponent::translatable_with(
            kind.translation_key(),
            error.args().iter().map(translation_arg).collect(),
        ),
        ErrorType::Custom(_) => message_component(error.raw_message()),
    }
}

/// A Brigadier message argument as a translation argument: numbers as numbers (a boolean as
/// the byte NBT makes of it), anything else as text.
pub(crate) fn translation_arg(arg: &MessageArg) -> TranslationArg {
    match arg {
        MessageArg::Int(v) => TranslationArg::Int(*v),
        MessageArg::Long(v) => TranslationArg::Long(*v),
        MessageArg::Float(v) => TranslationArg::Float(*v),
        MessageArg::Double(v) => TranslationArg::Double(*v),
        MessageArg::Bool(v) => TranslationArg::Byte(i8::from(*v)),
        MessageArg::Text(v) => TranslationArg::Component(TextComponent::text(v.clone())),
    }
}

/// A command failure with this text, of the kind `id` (usually the translation key; vanilla's
/// `SimpleCommandExceptionType.create()`).
pub fn command_error_with_id(id: &'static str, component: TextComponent) -> CommandSyntaxError {
    CommandSyntaxError::new(ErrorType::Custom(id), component_message(component))
}

/// A command failure with this text, of an anonymous kind.
pub fn command_error(component: TextComponent) -> CommandSyntaxError {
    command_error_with_id("command", component)
}

/// A command failure with the translatable text `key` and `args`.
pub fn command_error_key(key: &'static str, args: Vec<TextComponent>) -> CommandSyntaxError {
    command_error_with_id(key, TextComponent::translatable(key, args))
}

/// A command failure with the translatable text `key` and `args` that may be numbers
/// (vanilla's `Dynamic*CommandExceptionType` with primitive arguments).
pub fn command_error_key_with(key: &'static str, args: Vec<TranslationArg>) -> CommandSyntaxError {
    command_error_with_id(key, TextComponent::translatable_with(key, args))
}

/// The command registry: Brigadier's tree plus the executors that run with game access, keyed
/// by the identity of the marker command each one installs in the tree.
///
/// Built once at startup ([`CommandRegistry::vanilla`]) and shared as `Arc` by the game state;
/// the per-level `commands` packets are encoded by [`CommandRegistry::finish`].
pub struct CommandRegistry {
    dispatcher: Dispatcher,
    executors: FxHashMap<usize, GameCommand>,
    modifiers: FxHashMap<usize, GameModifier>,
    trees: tree::TreeCache,
}

impl std::fmt::Debug for CommandRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandRegistry")
            .field("dispatcher", &self.dispatcher)
            .field("executors", &self.executors.len())
            .finish_non_exhaustive()
    }
}

impl Default for CommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self {
            dispatcher: Dispatcher::new(),
            executors: FxHashMap::default(),
            modifiers: FxHashMap::default(),
            trees: tree::TreeCache::default(),
        }
    }

    /// The registry with every built-in command, its trees encoded.
    pub fn vanilla() -> Self {
        Self::vanilla_with(false)
    }

    /// [`CommandRegistry::vanilla`], plus the test-only `/lockstep` command when `lockstep`
    /// (the server runs with `ServerSettings::lockstep` set, ADR 0029).
    pub fn vanilla_with(lockstep: bool) -> Self {
        let mut registry = Self::new();
        builtin::register_all(&mut registry);
        if lockstep {
            builtin::lockstep::register(&mut registry);
        }
        registry.finish();
        registry
    }

    /// Registers a root command (`dispatcher.register`). The encoded trees are stale until
    /// [`CommandRegistry::finish`].
    pub fn register(&mut self, command: Builder) -> plank_brigadier::NodeId {
        self.dispatcher.register(command)
    }

    /// The dispatcher (parsing, usage, suggestions).
    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    /// Mutable access to the dispatcher, e.g. to build a node for `then_node` or a redirect.
    pub fn dispatcher_mut(&mut self) -> &mut Dispatcher {
        &mut self.dispatcher
    }

    /// Installs `executor` and returns the Brigadier command to attach with
    /// [`ArgumentBuilder::executes_command`] (see `BuilderExt::runs`).
    pub(crate) fn command(
        &mut self,
        executor: impl Fn(&Context, &mut Exec<'_>) -> CommandOutcome + Send + Sync + 'static,
    ) -> plank_brigadier::Command<CommandSource> {
        // The dispatcher finds the executor by the marker's identity; the marker itself only
        // runs if something executes the tree as a plain Brigadier tree.
        let marker: plank_brigadier::Command<CommandSource> = Arc::new(|_| Ok(0));
        self.executors
            .insert(marker_key(&marker), Arc::new(executor));
        marker
    }

    /// The executor installed for a Brigadier command, if it was made by
    /// [`CommandRegistry::command`].
    pub(crate) fn executor(
        &self,
        command: &plank_brigadier::Command<CommandSource>,
    ) -> Option<&GameCommand> {
        self.executors.get(&marker_key(command))
    }

    /// Installs `modifier` and returns the Brigadier redirect modifier to attach with
    /// [`ArgumentBuilder::forward`] (see `BuilderExt::redirect_game` and
    /// `BuilderExt::fork_game`). Plain Brigadier would only see the marker, which keeps the
    /// source; the dispatcher runs the game modifier instead.
    pub(crate) fn modifier(
        &mut self,
        modifier: impl Fn(&Context, &mut Exec<'_>) -> Result<Vec<CommandSource>, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> plank_brigadier::RedirectModifier<CommandSource> {
        let marker: plank_brigadier::RedirectModifier<CommandSource> =
            Arc::new(|context| Ok(vec![context.source().clone()]));
        self.modifiers
            .insert(modifier_key(&marker), Arc::new(modifier));
        marker
    }

    /// The game modifier installed for a Brigadier redirect modifier, if it was made by
    /// [`CommandRegistry::modifier`].
    pub(crate) fn game_modifier(
        &self,
        modifier: &plank_brigadier::RedirectModifier<CommandSource>,
    ) -> Option<&GameModifier> {
        self.modifiers.get(&modifier_key(modifier))
    }

    /// Encodes the `commands` packet for every op level (call after the last registration).
    pub fn finish(&mut self) {
        self.trees = tree::TreeCache::build(&self.dispatcher);
    }

    /// The encoded `commands` packet for a player with this op level (0-4).
    pub fn tree_packet(&self, level: u8) -> bytes::Bytes {
        self.trees.packet(level)
    }
}

/// The identity of a Brigadier command (its allocation), the executor table's key.
fn marker_key(command: &plank_brigadier::Command<CommandSource>) -> usize {
    Arc::as_ptr(command).cast::<()>() as usize
}

/// The identity of a Brigadier redirect modifier (its allocation), the modifier table's key.
fn modifier_key(modifier: &plank_brigadier::RedirectModifier<CommandSource>) -> usize {
    Arc::as_ptr(modifier).cast::<()>() as usize
}

/// Attaches game code to a builder.
pub(crate) trait BuilderExt {
    /// Sets the node's command to `executor`, installed in `registry` (vanilla's `executes`
    /// for game commands).
    #[must_use]
    fn runs(
        self,
        registry: &mut CommandRegistry,
        executor: impl Fn(&Context, &mut Exec<'_>) -> CommandOutcome + Send + Sync + 'static,
    ) -> Self;

    /// Continues at `target` with the one source `modifier` computes (vanilla's
    /// `redirect(target, SingleRedirectModifier)` for game code).
    #[must_use]
    fn redirect_game(
        self,
        registry: &mut CommandRegistry,
        target: plank_brigadier::NodeId,
        modifier: impl Fn(&Context, &mut Exec<'_>) -> Result<CommandSource, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> Self;

    /// Continues at `target` once per source `modifier` computes (vanilla's
    /// `fork(target, RedirectModifier)` for game code).
    #[must_use]
    fn fork_game(
        self,
        registry: &mut CommandRegistry,
        target: plank_brigadier::NodeId,
        modifier: impl Fn(&Context, &mut Exec<'_>) -> Result<Vec<CommandSource>, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> Self;
}

impl BuilderExt for Builder {
    fn runs(
        self,
        registry: &mut CommandRegistry,
        executor: impl Fn(&Context, &mut Exec<'_>) -> CommandOutcome + Send + Sync + 'static,
    ) -> Self {
        self.executes_command(registry.command(executor))
    }

    fn redirect_game(
        self,
        registry: &mut CommandRegistry,
        target: plank_brigadier::NodeId,
        modifier: impl Fn(&Context, &mut Exec<'_>) -> Result<CommandSource, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let marker = registry.modifier(move |context, exec| Ok(vec![modifier(context, exec)?]));
        self.forward(Some(target), Some(marker), false)
    }

    fn fork_game(
        self,
        registry: &mut CommandRegistry,
        target: plank_brigadier::NodeId,
        modifier: impl Fn(&Context, &mut Exec<'_>) -> Result<Vec<CommandSource>, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let marker = registry.modifier(modifier);
        self.forward(Some(target), Some(marker), true)
    }
}

impl super::ServerState {
    /// The op level (0-4) of a player profile: the level of their `ops.json` entry, 0 when
    /// they are not an op.
    pub(crate) fn op_level(&self, uuid: Uuid) -> u8 {
        self.admin.op_level(uuid)
    }

    /// Whether a player profile is in the ops list (vanilla `PlayerList.isOp`); an entry with
    /// level 0 still counts.
    pub(crate) fn is_op(&self, uuid: Uuid) -> bool {
        self.admin.snapshot().is_op(uuid)
    }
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
        let rcon = CommandSource::rcon(3, LevelId::OVERWORLD, Vec3::new(0.0, 64.0, 0.0));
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
        plank_mojang::testing::install_lang().expect("official server jar");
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

/// How many views commands and suggestions built, for the tests of what they build.
#[cfg(test)]
pub(crate) mod built {
    use std::cell::Cell;

    thread_local! {
        /// Views of players.
        pub(crate) static PLAYERS: Cell<usize> = const { Cell::new(0) };
        /// Players' advancement progress.
        pub(crate) static PROGRESS: Cell<usize> = const { Cell::new(0) };
        /// Views of stored entities.
        pub(crate) static ENTITIES: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn add(counter: &'static std::thread::LocalKey<Cell<usize>>) {
        counter.with(|count| count.set(count.get() + 1));
    }
}
