//! Running commands: the one entry point (`ServerState::dispatch_command`), the execution
//! context handed to game commands ([`Exec`]), Paper's merged parse errors and pending
//! commands (M6 D18).
//!
//! # How a command reaches the game
//!
//! Brigadier commands only see the parsed context. Game commands are installed in the
//! [`CommandRegistry`] next to a marker Brigadier command; the dispatcher parses with
//! Brigadier, flattens the result into a [`ContextChain`] (vanilla's `Commands.finishParsing`),
//! runs the redirect stages with Brigadier and then calls the executor of the marker with the
//! context and an [`Exec`], which holds `&mut ServerState` for the duration of the command.
//! No interior mutability is involved: the registry is shared as `Arc` and cloned out of the
//! state before the command runs.
//!
//! Feedback pushed through [`Exec`] is delivered at once by
//! `ServerState::deliver_feedback`, so messages keep their order relative to the packets a
//! command sends.

use std::any::Any;
use std::sync::Arc;

use plank_brigadier::{CommandSyntaxError, ContextChain, ParseResults, Stage, built_in, java};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{MessageSignature, SystemChat};
use plank_types::log_line;
use plank_types::text::{ClickEvent, NamedColor, TextColor, TranslationArg};
use plank_types::{TextComponent, log_text};
use rustc_hash::FxHashMap;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use super::signing::{self, SignedArguments};
use super::{
    CommandRegistry, CommandResult, CommandSource, Context, Feedback, PendingToken, RconId, Sender,
    command_error_key, command_error_key_with, error_component,
};
use crate::game::{ServerState, chat};

/// What a game command returns: its result, or the error that ends it (sent in red).
pub type CommandOutcome = Result<CommandResult, CommandSyntaxError>;

/// A command with game access (see the module docs).
pub(crate) type GameCommand = Arc<dyn Fn(&Context, &mut Exec<'_>) -> CommandOutcome + Send + Sync>;

/// A redirect modifier with game access (`/execute`'s `as`, `at`, `in`, ...): the sources the
/// command continues with, computed from the stage's context with the source set.
pub(crate) type GameModifier = Arc<
    dyn Fn(&Context, &mut Exec<'_>) -> Result<Vec<CommandSource>, CommandSyntaxError> + Send + Sync,
>;

/// The value an asynchronous completion hands to a pending command (D18); the continuation
/// downcasts it to what it expects (for example a flush result or a looked-up profile).
pub type Completion = Box<dyn Any + Send>;

/// The rest of a pending command, run when its completion arrives.
pub(crate) type Continuation = Box<dyn FnOnce(&mut Exec<'_>, Completion) -> CommandOutcome + Send>;

/// How many UTF-16 units of input precede `<--[HERE]` in a parse error.
const CONTEXT_AMOUNT: usize = 10;

/// What a running command can do: read its source, reach the game state, report feedback and
/// suspend itself until an asynchronous completion arrives.
pub struct Exec<'a> {
    state: &'a mut ServerState,
    registry: Arc<CommandRegistry>,
    source: CommandSource,
    /// The RCON response collected so far (only used for RCON sources).
    rcon: String,
    pending: Option<(PendingToken, Continuation)>,
}

impl<'a> Exec<'a> {
    fn new(
        state: &'a mut ServerState,
        registry: Arc<CommandRegistry>,
        source: CommandSource,
    ) -> Self {
        Self {
            state,
            registry,
            source,
            rcon: String::new(),
            pending: None,
        }
    }

    /// The source the command runs as (after redirects, the stage's source).
    pub fn source(&self) -> &CommandSource {
        &self.source
    }

    /// The game state.
    pub(crate) fn state(&mut self) -> &mut ServerState {
        self.state
    }

    /// The game state, read-only (for building a message inside a `success` call).
    pub(crate) fn state_ref(&self) -> &ServerState {
        self.state
    }

    /// The command registry (for usage texts and nested parsing, like `help`).
    pub fn registry(&self) -> &CommandRegistry {
        &self.registry
    }

    /// Reports one feedback item; it is delivered at once (vanilla's rules, see
    /// [`feedback`](super::feedback)).
    pub fn feedback(&mut self, feedback: Feedback) {
        let source = self.source.clone();
        self.state
            .deliver_feedback(&source, feedback, &mut self.rcon);
    }

    /// `sendSuccess(message, broadcast)`.
    pub fn success(&mut self, message: TextComponent, broadcast: bool) {
        self.feedback(Feedback::Success { message, broadcast });
    }

    /// `sendFailure(message)` without ending the command (return an error to end it).
    pub fn failure(&mut self, message: TextComponent) {
        self.feedback(Feedback::Failure(message));
    }

    /// A system message to one player regardless of the source.
    pub fn system(&mut self, to: ConnectionId, message: TextComponent) {
        self.feedback(Feedback::System { to, message });
    }

    /// Suspends the command until `ServerState::complete_command` is called with the
    /// returned token (D18); `continuation` then finishes it with the same source (and RCON
    /// response). Return the result from the executor.
    pub fn pending(
        &mut self,
        continuation: impl FnOnce(&mut Exec<'_>, Completion) -> CommandOutcome + Send + 'static,
    ) -> CommandResult {
        let token = self.state.pending_commands.next_token();
        self.pending = Some((token, Box::new(continuation)));
        CommandResult::Pending(token)
    }

    /// Asks the composition root to stop the server, like `MinecraftServer.halt(false)`.
    pub fn request_stop(&mut self) {
        self.state.request_stop();
    }
}

/// An RCON request waiting for its response.
struct RconReply {
    id: RconId,
    reply: flume::Sender<String>,
}

/// The remaining command quota of one execution, vanilla's `ExecutionContext.commandQuota`:
/// `max(1, max_command_sequence_length)` entries. It is shared by the command, the commands it
/// dispatches itself and its pending continuation, so work resumed after a suspension still
/// counts against the same execution.
#[derive(Debug, Clone)]
pub struct CommandQuota(std::sync::Arc<std::sync::atomic::AtomicI32>);

impl CommandQuota {
    /// A quota of `limit` entries.
    fn new(limit: i32) -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicI32::new(
            limit,
        )))
    }

    /// Takes one entry: whether one was left. An execution past its quota takes nothing more.
    fn take(&self) -> bool {
        use std::sync::atomic::Ordering;
        let mut left = self.0.load(Ordering::Relaxed);
        loop {
            if left <= 0 {
                return false;
            }
            match self
                .0
                .compare_exchange_weak(left, left - 1, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(current) => left = current,
            }
        }
    }

    /// Whether the quota is used up.
    fn used_up(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed) <= 0
    }
}

/// A command waiting for an asynchronous completion.
struct PendingCommand {
    source: CommandSource,
    /// The player who sent the command and their operator level then; `None` for every other
    /// sender.
    issuer: Option<(ConnectionId, u8)>,
    registry: Arc<CommandRegistry>,
    rcon_text: String,
    reply: Option<RconReply>,
    /// The execution's remaining quota, continued when the completion arrives.
    quota: CommandQuota,
    continuation: Continuation,
}

/// The commands waiting for completions, by token.
#[derive(Default)]
pub struct PendingCommands {
    next: u64,
    entries: FxHashMap<PendingToken, PendingCommand>,
}

impl std::fmt::Debug for PendingCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCommands")
            .field("next", &self.next)
            .field("waiting", &self.entries.len())
            .finish()
    }
}

impl PendingCommands {
    fn next_token(&mut self) -> PendingToken {
        self.next += 1;
        PendingToken(self.next)
    }

    /// How many commands are waiting.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no command is waiting.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Vanilla's `Commands.getParseException`: none when the input was consumed, the only branch
/// error if exactly one branch failed, else "unknown command" (nothing matched) or "incorrect
/// argument" (a prefix matched), at the reader's cursor.
pub fn parse_error(results: &ParseResults<CommandSource>) -> Option<CommandSyntaxError> {
    if !results.reader().can_read() {
        return None;
    }
    let at_cursor = |general: CommandSyntaxError| general.with_context(results.reader());
    Some(match results.exceptions() {
        [(_, only_failure)] => only_failure.clone(),
        _ if results.context().range().is_empty() => {
            at_cursor(built_in::dispatcher_unknown_command())
        }
        _ => at_cursor(built_in::dispatcher_unknown_argument()),
    })
}

/// `Commands.finishParsing` without the output: the executable chain, or the error.
pub fn finish_parsing(
    parse: &ParseResults<CommandSource>,
) -> Result<ContextChain<CommandSource>, CommandSyntaxError> {
    if let Some(error) = parse_error(parse) {
        return Err(error);
    }
    ContextChain::try_flatten(&parse.context().build(parse.reader().string()))
        .ok_or_else(|| built_in::dispatcher_unknown_command().with_context(parse.reader()))
}

/// Paper's merged parse error (M6 D3): one component, red, holding the error text, a newline
/// and vanilla's grey context line (`...`, up to ten units before the cursor, the rest of the
/// input red and underlined, then `command.context.here` red and italic), which suggests
/// `/<command>` when clicked. Sent without further styling.
pub fn parse_error_component(error: &CommandSyntaxError, command: &str) -> TextComponent {
    let mut message = TextComponent::text("")
        .color(TextColor::Named(NamedColor::Red))
        .append(error_component(error));
    if let (Some(input), Some(cursor)) = (error.input(), error.cursor()) {
        let units = java::to_utf16(input);
        let cursor = cursor.min(units.len());
        let filtered: String = command
            .chars()
            .filter(|&c| chat::is_allowed_chat_character(c))
            .collect();
        let mut context = TextComponent::text("")
            .color(TextColor::Named(NamedColor::Gray))
            .click(ClickEvent::SuggestCommand(format!("/{filtered}")));
        if cursor > CONTEXT_AMOUNT {
            context = context.append(TextComponent::text("..."));
        }
        // Paper sends no part at all when nothing precedes the cursor.
        if cursor > 0 {
            context = context.append(TextComponent::text(java::utf16_substring(
                &units,
                cursor.saturating_sub(CONTEXT_AMOUNT),
                cursor,
            )));
        }
        if cursor < units.len() {
            let mut remaining =
                TextComponent::text(java::utf16_substring(&units, cursor, units.len()))
                    .color(TextColor::Named(NamedColor::Red));
            remaining.style.underlined = Some(true);
            context = context.append(remaining);
        }
        let mut here = TextComponent::translatable("command.context.here", vec![])
            .color(TextColor::Named(NamedColor::Red));
        here.style.italic = Some(true);
        context = context.append(here);
        message = message.append(TextComponent::text("\n")).append(context);
    }
    message
}

/// `ContextChain.executeAll` with game executors: redirect stages run their Brigadier
/// modifiers; the executable runs its game executor (or the plain Brigadier command). Once a
/// forking stage was passed, failures are swallowed and the result counts successes.
///
/// The counts are vanilla's `ExecutionContext`: `max(1, max_command_sequence_length)` is the
/// quota of one command execution and `max_command_forks` caps the sources one stage may
/// produce. The quota is checked between queued entries, so the redirect stages of a chain
/// that started all run (each one with a redirect modifier costs one) and only the commands
/// stop once it is used up; one command costs one when it runs.
fn run_chain(
    chain: &ContextChain<CommandSource>,
    exec: &mut Exec<'_>,
) -> Result<i32, CommandSyntaxError> {
    let ignore = |_: &Context, _: bool, _: i32| {};
    // `Commands.executeCommandInContext`: one execution per command, with the source
    // level's rules.
    let command_limit = exec
        .state
        .game_rule_int("max_command_sequence_length")
        .unwrap_or(65536)
        .max(1);
    let fork_limit = exec
        .state
        .game_rule_int("max_command_forks")
        .unwrap_or(65536);
    let original_source = exec.source.clone();
    // The execution's quota, shared with nested dispatches and a pending continuation.
    let quota = exec
        .state
        .command_quota
        .get_or_insert_with(|| CommandQuota::new(command_limit))
        .clone();
    let mut forked = false;
    let mut sources = vec![exec.source.clone()];
    let mut stage = chain.clone();
    let outcome = (|| -> Result<i32, CommandSyntaxError> {
        // One chain is one queued entry: all its redirect stages are built before the next
        // entry runs, so a used-up quota does not stop a later stage.
        while stage.stage() == Stage::Modify {
            let modifier = stage.top_context();
            forked |= modifier.is_forked();
            let has_modifier = modifier.redirect_modifier().is_some();
            if has_modifier {
                // `BuildContexts` charges the stage; the entry already runs.
                quota.take();
            }
            let mut next = Vec::new();
            let registry = Arc::clone(&exec.registry);
            let game_modifier = modifier
                .redirect_modifier()
                .and_then(|marker| registry.game_modifier(marker));
            for source in sources {
                let added = match game_modifier {
                    Some(game_modifier) => {
                        // The modifier reads the game through the stage's source, in that
                        // source's level (`execute in <dimension> if ...`).
                        exec.source = source.clone();
                        let level = source.level;
                        let context = modifier.copy_for(source);
                        match super::level_change::with_level(exec, level, |exec| {
                            game_modifier(&context, exec)
                        }) {
                            Ok(more) => more,
                            // A forked stage drops the source it failed for.
                            Err(error) if !forked => return Err(error),
                            Err(_) => Vec::new(),
                        }
                    }
                    None => ContextChain::run_modifier(modifier, source, &ignore, forked)?,
                };
                if has_modifier {
                    // `BuildContexts` checks after each source, before adding its results:
                    // reaching the limit is already an error.
                    let produced = i64::try_from(next.len()).unwrap_or(i64::MAX)
                        + i64::try_from(added.len()).unwrap_or(i64::MAX);
                    if produced >= i64::from(fork_limit) {
                        // The error goes to the original source, and a stage that forked
                        // swallows it (`handleError` shows it only when not forked).
                        exec.source = original_source.clone();
                        if forked {
                            return Ok(0);
                        }
                        return Err(command_error_key_with(
                            "command.forkLimit",
                            vec![TranslationArg::Int(fork_limit)],
                        ));
                    }
                }
                next.extend(added);
            }
            sources = next;
            let Some(following) = stage.next_stage() else {
                break;
            };
            stage = following;
        }
        run_executables(&stage, sources, forked, exec, &quota)
    })();
    // The queue loop stops (and says so) when it finds the quota used up, also when the
    // last command used exactly the rest of it.
    if quota.used_up() {
        info!("command execution stopped: sequence length {command_limit} reached");
    }
    outcome
}

/// The execute stage (one queued entry per source): the quota is checked before each, so at
/// most the remaining quota of them run, in order; a command costs one when it runs.
fn run_executables(
    stage: &ContextChain<CommandSource>,
    sources: Vec<CommandSource>,
    forked: bool,
    exec: &mut Exec<'_>,
    quota: &CommandQuota,
) -> Result<i32, CommandSyntaxError> {
    let mut result = 0i32;
    for source in sources {
        if !quota.take() {
            break;
        }
        let context = stage.executable().copy_for(source.clone());
        exec.source = source;
        let registry = Arc::clone(&exec.registry);
        // The command runs in its source's level (`execute in <dimension> run ...`).
        let level = context.source().level;
        let callback = context.source().callback.clone();
        let outcome = match registry.executor(stage.command()) {
            Some(executor) => {
                super::level_change::with_level(exec, level, |exec| executor(&context, exec))
            }
            None => (stage.command())(&context).map(CommandResult::Value),
        };
        let value = match outcome {
            Ok(CommandResult::Value(value)) => {
                callback.report(exec.state(), true, value);
                // A store callback that threw (a read-only score write) ends the command
                // with the generic failure, after the command's own output.
                if exec.state().store_readonly_error {
                    exec.state().store_readonly_error = false;
                    return Err(command_error_key("command.failed", Vec::new()));
                }
                if forked { 1 } else { value }
            }
            Ok(CommandResult::Pending(_)) => i32::from(forked),
            Err(error) => {
                callback.report(exec.state(), false, 0);
                if exec.state().store_readonly_error {
                    exec.state().store_readonly_error = false;
                    return Err(command_error_key("command.failed", Vec::new()));
                }
                if forked {
                    0
                } else {
                    return Err(error);
                }
            }
        };
        result = result.wrapping_add(value);
    }
    Ok(result)
}

impl ServerState {
    /// The one entry point for commands (M6 D9): parses `input` (without a leading `/`) as
    /// `source`, reports a parse error as Paper does, runs the command and delivers its
    /// feedback. For RCON sources, `reply` receives the collected response once the command
    /// has finished (possibly later, for pending commands).
    pub(crate) fn dispatch_command(
        &mut self,
        source: CommandSource,
        input: &str,
        reply: Option<flume::Sender<String>>,
    ) {
        // A command raised inside a level tick runs at its place, with every player there.
        let opened_view = self.open_command_view();
        // `Commands.executeCommandInContext`: a nested dispatch (a command that runs another
        // one) shares the running execution's quota; a top-level one starts it.
        let top = self.command_quota.is_none();
        if top {
            let limit = self
                .game_rule_int("max_command_sequence_length")
                .unwrap_or(65536)
                .max(1);
            self.command_quota = Some(CommandQuota::new(limit));
        }
        let registry = Arc::clone(&self.commands);
        let parse = registry.dispatcher().parse(input, source.clone());
        let mut exec = Exec::new(self, Arc::clone(&registry), source);
        match finish_parsing(&parse) {
            Err(error) => {
                let message = parse_error_component(&error, input);
                let source = exec.source.clone();
                if let Some(delivery) = super::feedback::plan_raw_failure(&source, message) {
                    exec.state.deliver(delivery, &mut exec.rcon);
                }
            }
            Ok(chain) => {
                if let Err(error) = run_chain(&chain, &mut exec) {
                    exec.failure(error_component(&error));
                }
            }
        }
        // A pending command carries the execution's quota in its parked entry; the running
        // context ends with the dispatch.
        exec.finish(reply);
        if top {
            self.command_quota = None;
        }
        if opened_view {
            self.close_command_view();
        }
    }

    /// Finishes a pending command (D18) with the value its completion produced. Unknown
    /// tokens (already finished, or from before a restart of the registry) are ignored.
    pub(crate) fn complete_command(&mut self, token: PendingToken, completion: Completion) {
        let Some(pending) = self.pending_commands.entries.remove(&token) else {
            debug!("no command waits for {token:?}");
            return;
        };
        let PendingCommand {
            source,
            issuer,
            registry,
            rcon_text,
            reply,
            quota,
            continuation,
        } = pending;
        // What the player was allowed to do is asked again: they may have been banned, kicked or
        // had their operator level taken while the command waited.
        if let Some((connection, level)) = issuer
            && self
                .online_op_level(connection)
                .is_none_or(|now| now < level)
        {
            info!(
                "A command of {} was dropped: they left or lost their permissions while it waited",
                plank_types::log_text(&source.text_name)
            );
            return;
        }
        // The continuation runs in the execution the command suspended in: what it dispatches
        // is still bounded by that execution's remaining quota.
        let saved = self.command_quota.replace(quota);
        let mut exec = Exec::new(self, registry, source);
        exec.rcon = rcon_text;
        if let Err(error) = continuation(&mut exec, completion) {
            exec.failure(error_component(&error));
        }
        exec.finish_with(reply);
        self.command_quota = saved;
    }

    /// The operator level of a player who is still here; `None` once they left or are leaving.
    fn online_op_level(&self, connection: ConnectionId) -> Option<u8> {
        let player = self.players.get(&connection)?;
        (!player.is_disconnected()).then(|| self.op_level(player.uuid()))
    }

    /// A command typed by a player (`chat_command`).
    pub(crate) fn player_command(&mut self, connection: ConnectionId, command: &str) {
        self.run_player_command(connection, command, None);
    }

    /// A player's command, signed or not, in Paper's order: illegal characters disconnect;
    /// the `issued server command` log line and the command hook, both with the line as the
    /// client sent it; for a `chat_command_signed` the signatures of that line; then the
    /// hook's cancel or rewrite; the command; the command spam throttle (M6 D8, D9).
    /// Under enforced secure chat an unsigned command with a `message` argument is refused:
    /// it has to arrive signed.
    fn run_player_command(
        &mut self,
        connection: ConnectionId,
        command: &str,
        signed: Option<SignedPacket<'_>>,
    ) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if player.is_disconnected() {
            return;
        }
        if !command.chars().all(chat::is_allowed_chat_character) {
            player.kick(TextComponent::translatable(
                "multiplayer.disconnect.illegal_characters",
                vec![],
            ));
            return;
        }
        let uuid = player.uuid();
        let who = plank_game::hooks::PlayerRef {
            entity_id: player.entity_id(),
            uuid: uuid.as_u128(),
        };
        info!(
            "{} issued server command: /{}",
            log_text(player.name()),
            log_line(command)
        );
        // ADR 0022: `player.command`, where Paper fires `PlayerCommandPreprocessEvent`.
        let scope = self.hook_scope();
        let hooks = Arc::clone(&self.ports.hooks);
        let decision = hooks.ask(|hooks| {
            let event = plank_game::hooks::Command {
                player: who,
                command: command.to_owned(),
            };
            hooks.command(scope, &event)
        });
        // `None`: the signatures were refused, so nothing runs.
        let signed = match signed {
            Some(packet) => match self.verify_arguments(connection, command, &packet) {
                Some(arguments) => Some(arguments),
                None => return self.count_command(connection, uuid),
            },
            None => None,
        };
        let changed = match decision {
            plank_game::hooks::Decision::Cancel => None,
            plank_game::hooks::Decision::Allow => Some(command.into()),
            plank_game::hooks::Decision::Modify(changed) => {
                Some(std::borrow::Cow::<str>::from(changed))
            }
        };
        if let Some(line) = changed.as_deref()
            && self.dispatch_player_command(connection, line, signed, line != command)
        {
            hooks.tell(scope, || plank_game::hooks::Observed::CommandRun {
                player: who,
                command: line.to_owned(),
            });
        }
        self.count_command(connection, uuid);
    }

    /// Runs a player's command line with its verified arguments; `false` when it was refused
    /// or there is no source to run it.
    fn dispatch_player_command(
        &mut self,
        connection: ConnectionId,
        command: &str,
        signed: Option<SignedArguments>,
        rewritten: bool,
    ) -> bool {
        let Some(mut source) = self.player_source(connection) else {
            return false;
        };
        if signed.is_none() && self.needs_signature(&source, command) {
            self.refuse_unsigned_command(connection, command);
            return false;
        }
        // Paper: a command a hook rewrote no longer is what the client signed.
        source.signed_command = signed.map(|signed| {
            Arc::new(if rewritten {
                SignedArguments::default()
            } else {
                signed
            })
        });
        self.dispatch_command(source, command, None);
        true
    }

    /// `collectSignedArguments` for `command` as the client sent it: one signature per
    /// `message` argument on the sender's chain. `None` after a failure, which is a red
    /// message.
    fn verify_arguments(
        &mut self,
        connection: ConnectionId,
        command: &str,
        signed: &SignedPacket<'_>,
    ) -> Option<SignedArguments> {
        let source = self.player_source(connection)?;
        let parse = self.commands.dispatcher().parse(command, source);
        let arguments = signing::signable_arguments(self.commands.dispatcher(), &parse);
        let enforce = self.enforces_secure_chat();
        let player = self.players.get_mut(&connection)?;
        let uuid = player.uuid();
        let verified = signing::verify(
            player.signed_chat_mut(),
            uuid,
            &arguments,
            signed.packet,
            &signed.last_seen,
            enforce,
        );
        verified
            .map_err(|failure| {
                let message = TextComponent::translatable(failure.component(), vec![]);
                warn!(
                    "Failed to update secure chat state for {}: '{}'",
                    log_text(player.name()),
                    crate::game::commands::render_english(&message)
                );
                player.send(&SystemChat {
                    content: message.color(TextColor::Named(NamedColor::Red)),
                    overlay: false,
                });
            })
            .ok()
    }

    /// Paper's command spam throttle, after every command a player sends.
    fn count_command(&mut self, connection: ConnectionId, uuid: Uuid) {
        let command_spam_threshold_seconds = self.settings.command_spam_threshold_seconds;
        let under = self
            .command_players
            .entry(connection)
            .or_insert_with(|| {
                super::suggest::PlayerCommandState::new(command_spam_threshold_seconds)
            })
            .commands
            .increment_and_under_threshold();
        if !under
            && !self.is_op(uuid)
            && let Some(player) = self.players.get_mut(&connection)
        {
            player.kick(TextComponent::translatable("disconnect.spam", vec![]));
        }
    }

    /// Whether secure chat is enforced and `command` has a `message` argument for this source.
    fn needs_signature(&self, source: &CommandSource, command: &str) -> bool {
        if !self.enforces_secure_chat() {
            return false;
        }
        let parse = self.commands.dispatcher().parse(command, source.clone());
        !signing::signable_arguments(self.commands.dispatcher(), &parse).is_empty()
    }

    fn refuse_unsigned_command(&mut self, connection: ConnectionId, command: &str) {
        if let Some(player) = self.players.get_mut(&connection) {
            error!(
                "Received unsigned command packet from {}, but the command requires signable \
                 arguments: {}",
                log_text(player.name()),
                log_line(command)
            );
            player.send(&SystemChat {
                content: TextComponent::translatable(
                    "chat.disabled.invalid_command_signature",
                    vec![],
                )
                .color(TextColor::Named(NamedColor::Red)),
                overlay: false,
            });
        }
    }

    /// `chat_command_signed` (vanilla's `handleSignedChatCommand`): the acknowledgements,
    /// then the command like an unsigned one, its signatures checked on the way.
    pub(crate) fn player_signed_command(
        &mut self,
        connection: ConnectionId,
        packet: &plank_protocol::packets::play::ChatCommandSigned,
    ) {
        if let Some(last_seen) = chat::command_last_seen(&mut self.players, connection, packet) {
            let signed = SignedPacket { packet, last_seen };
            self.run_player_command(connection, &packet.command.0, Some(signed));
        }
    }

    /// A console line (vanilla `performPrefixedCommand`: one leading `/` is optional).
    pub(crate) fn console_command(&mut self, line: &str) {
        let source = self.console_source();
        self.dispatch_command(source, trim_prefix(line), None);
    }

    /// An RCON command; the response goes to `reply` once the command finishes.
    pub(crate) fn rcon_command(&mut self, id: RconId, command: &str, reply: flume::Sender<String>) {
        let source = self.rcon_source(id);
        self.dispatch_command(source, trim_prefix(command), Some(reply));
    }

    /// Asks the composition root to stop the server.
    pub(crate) fn request_stop(&mut self) {
        if !self.shared.request_stop() {
            debug!("stop requested, but no stop handler is installed");
        }
    }
}

/// A `chat_command_signed` with the messages its acknowledgements name.
struct SignedPacket<'a> {
    packet: &'a plank_protocol::packets::play::ChatCommandSigned,
    last_seen: Vec<MessageSignature>,
}

impl Exec<'_> {
    /// Ends a dispatch: a suspended command is parked with its RCON request and its quota; a
    /// finished one sends its RCON response.
    fn finish(self, reply: Option<flume::Sender<String>>) {
        let id = match &self.source.sender {
            super::Sender::Rcon(id) => *id,
            _ => 0,
        };
        self.finish_with(reply.map(|reply| RconReply { id, reply }));
    }

    fn finish_with(self, reply: Option<RconReply>) {
        let Self {
            state,
            registry,
            source,
            rcon,
            pending,
        } = self;
        match pending {
            Some((token, continuation)) => {
                let quota = state
                    .command_quota
                    .clone()
                    .unwrap_or_else(|| CommandQuota::new(1));
                let issuer = match source.sender {
                    Sender::Player(connection) => {
                        // Someone already leaving gets a level nobody has: dropped later.
                        let level = state.online_op_level(connection).unwrap_or(u8::MAX);
                        Some((connection, level))
                    }
                    _ => None,
                };
                state.pending_commands.entries.insert(
                    token,
                    PendingCommand {
                        source,
                        issuer,
                        registry,
                        rcon_text: rcon,
                        reply,
                        quota,
                        continuation,
                    },
                );
            }
            None => {
                if let Some(RconReply { id, reply }) = reply {
                    debug!("RCON request {id} answered");
                    let _ = reply.send(rcon);
                }
            }
        }
    }
}

/// Strips one leading `/` (`Commands.trimOptionalPrefix`).
fn trim_prefix(command: &str) -> &str {
    command.strip_prefix('/').unwrap_or(command)
}

#[cfg(test)]
mod tests {
    use plank_brigadier::{argument, arguments::integer, literal};
    use plank_ports::LevelId;
    use plank_types::Vec3;

    use super::*;
    use crate::game::commands::render_english;

    fn console() -> CommandSource {
        CommandSource::console(LevelId::OVERWORLD, Vec3::new(0.0, 0.0, 0.0))
    }

    fn registry() -> CommandRegistry {
        plank_mojang::testing::install_lang().expect("official server jar");
        let mut registry = CommandRegistry::new();
        registry.register(
            literal("gamemode")
                .then(literal("creative").then(argument("n", integer()).executes(|_| Ok(1)))),
        );
        registry.register(literal("nothing"));
        registry
    }

    fn error_for(registry: &CommandRegistry, input: &str) -> CommandSyntaxError {
        let parse = registry.dispatcher().parse(input, console());
        finish_parsing(&parse).expect_err("an error")
    }

    #[test]
    fn unknown_command_merged_like_paper() {
        let registry = registry();
        let error = error_for(&registry, "foo bar");
        assert_eq!(
            error.error_type().translation_key(),
            "command.unknown.command"
        );
        let message = parse_error_component(&error, "foo bar");
        assert_eq!(
            render_english(&message),
            "Unknown or incomplete command. See below for error\nfoo bar<--[HERE]"
        );
        assert_eq!(message.style.color, Some(TextColor::Named(NamedColor::Red)));
        let context = &message.extra[2];
        assert_eq!(
            context.style.color,
            Some(TextColor::Named(NamedColor::Gray))
        );
        assert_eq!(
            context.style.click_event,
            Some(ClickEvent::SuggestCommand("/foo bar".into()))
        );
        // Nothing before the cursor (Paper sends no empty part), the rest red and underlined,
        // then the marker.
        assert_eq!(context.extra.len(), 2);
        assert_eq!(context.extra[0].style.underlined, Some(true));
        assert_eq!(context.extra[1].style.italic, Some(true));
    }

    #[test]
    fn incorrect_argument_and_ellipsis() {
        let registry = registry();
        let error = error_for(&registry, "gamemode creative x");
        // One branch (`n`) failed: its own error.
        assert_eq!(error.error_type().translation_key(), "parsing.int.expected");
        let text = render_english(&parse_error_component(&error, "gamemode creative x"));
        assert_eq!(text, "Expected integer\n... creative x<--[HERE]");

        let error = error_for(&registry, "gamemode survival");
        assert_eq!(
            error.error_type().translation_key(),
            "command.unknown.argument"
        );
        let text = render_english(&parse_error_component(&error, "gamemode survival"));
        assert_eq!(
            text,
            "Incorrect argument for command\ngamemode survival<--[HERE]"
        );

        // Fully parsed but not executable.
        let error = error_for(&registry, "nothing");
        assert_eq!(
            error.error_type().translation_key(),
            "command.unknown.command"
        );
        let text = render_english(&parse_error_component(&error, "nothing"));
        assert_eq!(
            text,
            "Unknown or incomplete command. See below for error\nnothing<--[HERE]"
        );
    }

    #[test]
    fn disallowed_characters_are_filtered_from_the_click_command() {
        let registry = registry();
        let error = error_for(&registry, "foo\u{7f}");
        let message = parse_error_component(&error, "foo\u{7f}");
        assert_eq!(
            message.extra[2].style.click_event,
            Some(ClickEvent::SuggestCommand("/foo".into()))
        );
    }

    #[test]
    fn prefixes_are_trimmed_once() {
        assert_eq!(trim_prefix("/list"), "list");
        assert_eq!(trim_prefix("//list"), "/list");
        assert_eq!(trim_prefix("list"), "list");
    }

    /// One failed branch is reported as it is even when nothing matched; several failures
    /// with nothing matched are an unknown command, at the cursor.
    #[test]
    fn a_single_branch_error_wins_over_the_empty_match() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let mut dispatcher = plank_brigadier::CommandDispatcher::new();
        dispatcher.register(argument("n", integer()).executes(|_| Ok(1)));
        let error = parse_error(&dispatcher.parse("x", console())).expect("an error");
        assert_eq!(error.error_type().translation_key(), "parsing.int.expected");

        dispatcher.register(argument("m", integer()).executes(|_| Ok(1)));
        let error = parse_error(&dispatcher.parse("x", console())).expect("an error");
        assert_eq!(
            error.error_type().translation_key(),
            "command.unknown.command"
        );
        assert_eq!(error.cursor(), Some(0));
        assert!(parse_error(&dispatcher.parse("", console())).is_none());
    }
}
