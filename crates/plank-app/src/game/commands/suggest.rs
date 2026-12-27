//! `command_suggestion` handling (M6 D9): vanilla's `ServerCommandSuggestionsProvider` with
//! Paper's additions.
//!
//! * Vanilla decodes requests longer than 256 UTF-16 units only from players who can use
//!   command blocks (creative and op level 2); longer requests from others are skipped.
//! * Paper's tab-spam throttle (step 1, limit 500) disconnects non-ops with `disconnect.spam`,
//!   and so does a request longer than 64 units whose first space is missing or at index 64
//!   or later.
//! * Only the newest pending request of a player is kept; at most one is processed per tick
//!   (the budget refills every tick), and one arriving while budget is left is processed at
//!   once. Superseded requests are never answered.
//! * The answer is limited to 1000 entries; Paper sends nothing when there are no
//!   suggestions. `start` and `length` are UTF-16 units of the request (which includes the
//!   leading `/` typed in chat).
//! * Like Paper's Brigadier, children the source cannot use are not asked for suggestions.

use plank_brigadier::{
    CommandDispatcher, ParseResults, StringReader, Suggestions, SuggestionsBuilder, java,
};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::command::{CommandSuggestions, SuggestionEntry};
use plank_protocol::types::VarInt;
use plank_types::GameMode;
use plank_types::TextComponent;

use super::throttle::TickThrottler;
use super::{CommandSource, message_component};
use crate::game::ServerState;

/// Vanilla's cap on suggestion entries.
pub const MAX_SUGGESTIONS: usize = 1000;
/// Longest request vanilla decodes from players who cannot use command blocks.
pub const MAX_CHAT_ONLY_REQUEST: usize = 256;
/// Paper's limit for requests without an early space.
pub const MAX_REQUEST_WITHOUT_SPACE: usize = 64;

/// One player's command rate state: the command and tab-completion throttles and the pending
/// suggestion request.
#[derive(Debug, Clone)]
pub struct PlayerCommandState {
    /// Command spam (`commandSpamThrottler`).
    pub commands: TickThrottler,
    /// Paper's tab-completion spam throttler.
    pub tab_completions: TickThrottler,
    /// The newest unprocessed suggestion request.
    pub request: Option<(i32, String)>,
    /// Whether a request may still be processed this tick.
    pub has_budget: bool,
}

impl PlayerCommandState {
    /// A fresh state; `command_spam_threshold_seconds` is vanilla's
    /// `command-spam-threshold-seconds`.
    pub fn new(command_spam_threshold_seconds: i32) -> Self {
        Self {
            commands: TickThrottler::commands(command_spam_threshold_seconds),
            tab_completions: TickThrottler::tab_completion(),
            request: None,
            has_budget: true,
        }
    }

    /// Queues a request, replacing any older one; returns the request to process now if the
    /// budget allows (vanilla's `request` + `trySchedule`).
    pub fn queue(&mut self, id: i32, command: String) -> Option<(i32, String)> {
        let replaced = self.request.replace((id, command)).is_some();
        if replaced { None } else { self.take() }
    }

    /// A tick: throttles decay, the budget refills and the pending request (if any) is
    /// returned for processing.
    pub fn tick(&mut self) -> Option<(i32, String)> {
        self.commands.tick();
        self.tab_completions.tick();
        self.has_budget = true;
        self.take()
    }

    fn take(&mut self) -> Option<(i32, String)> {
        if !self.has_budget {
            return None;
        }
        let request = self.request.take()?;
        self.has_budget = false;
        Some(request)
    }
}

/// What to do with a request before it is queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// Queue it.
    Accept,
    /// Ignore it (vanilla's skipped decode).
    Skip,
    /// Disconnect the player with `disconnect.spam` (Paper).
    Kick,
}

/// Paper's checks on a request, in order: the 256-unit decode limit for players who cannot
/// use command blocks, the tab-spam throttle (ops are exempt) and the 64-unit rule.
pub fn admit(
    state: &mut PlayerCommandState,
    command: &str,
    can_use_command_blocks: bool,
    is_op: bool,
) -> Admission {
    let units = java::to_utf16(command);
    if !can_use_command_blocks && units.len() > MAX_CHAT_ONLY_REQUEST {
        return Admission::Skip;
    }
    if !state.tab_completions.increment_and_under_threshold() && !is_op {
        return Admission::Kick;
    }
    if units.len() > MAX_REQUEST_WITHOUT_SPACE {
        let space = units.iter().position(|&unit| unit == u16::from(b' '));
        if space.is_none_or(|index| index >= MAX_REQUEST_WITHOUT_SPACE) {
            return Admission::Kick;
        }
    }
    Admission::Accept
}

/// `CommandDispatcher.getCompletionSuggestions(parse)` with Paper's requirement check: only
/// children the source can use are asked.
pub fn completion_suggestions(
    dispatcher: &CommandDispatcher<CommandSource>,
    parse: &ParseResults<CommandSource>,
) -> Suggestions {
    let units = parse.reader().units();
    let cursor = units.len();
    let Some(before) = parse.context().find_suggestion_context(cursor) else {
        return Suggestions::empty();
    };
    let start = before.start_pos.min(cursor);
    let truncated = java::utf16_substring(units, 0, cursor);
    let truncated_lower = java::to_lower_case_root(&truncated);
    let context = before.context.build(&truncated);
    let tree = dispatcher.tree();
    let source = before.context.source();
    let suggestions: Vec<Suggestions> = tree
        .node(before.parent)
        .children()
        .iter()
        .filter(|&&child| tree.node(child).can_use(source))
        .map(|&child| {
            tree.list_suggestions(
                child,
                &context,
                SuggestionsBuilder::with_lower_case(&truncated, &truncated_lower, start),
            )
            .unwrap_or_default()
        })
        .collect();
    Suggestions::merge(parse.reader().string(), suggestions)
}

/// The suggestions for `command` as `source` (one leading `/` skipped), limited to
/// [`MAX_SUGGESTIONS`]; `None` when there are none (Paper sends no answer then).
pub fn suggest(
    dispatcher: &CommandDispatcher<CommandSource>,
    source: CommandSource,
    id: i32,
    command: &str,
) -> Option<CommandSuggestions> {
    let mut reader = StringReader::new(command);
    if reader.can_read() && reader.peek() == u16::from(b'/') {
        reader.skip();
    }
    let parse = dispatcher.parse_reader(&reader, source);
    let suggestions = completion_suggestions(dispatcher, &parse);
    if suggestions.is_empty() {
        return None;
    }
    let range = suggestions.range();
    let entries = suggestions
        .list()
        .iter()
        .take(MAX_SUGGESTIONS)
        .map(|suggestion| SuggestionEntry {
            text: suggestion.text().to_owned(),
            tooltip: suggestion.tooltip().map(message_component),
        })
        .collect();
    Some(CommandSuggestions {
        id: VarInt(id),
        start: VarInt(i32::try_from(range.start()).unwrap_or(i32::MAX)),
        length: VarInt(i32::try_from(range.end() - range.start()).unwrap_or(i32::MAX)),
        suggestions: entries,
    })
}

impl ServerState {
    /// A `command_suggestion` packet: Paper's checks, then the coalescing queue.
    pub(crate) fn suggestion_request(
        &mut self,
        connection: ConnectionId,
        id: i32,
        command: String,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let uuid = player.uuid();
        let level = self.op_level(uuid);
        // `Player.canUseGameMasterBlocks`: creative (instabuild) and level 2.
        let command_blocks = player.game_mode() == GameMode::Creative && level >= 2;
        let is_op = self.is_op(uuid);
        let command_spam_threshold_seconds = self.settings.command_spam_threshold_seconds;
        let state = self
            .command_players
            .entry(connection)
            .or_insert_with(|| PlayerCommandState::new(command_spam_threshold_seconds));
        match admit(state, &command, command_blocks, is_op) {
            Admission::Accept => {
                if let Some((id, command)) = state.queue(id, command) {
                    self.answer_suggestion(connection, id, &command);
                }
            }
            Admission::Skip => {}
            Admission::Kick => {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.kick(TextComponent::translatable("disconnect.spam", vec![]));
                }
            }
        }
    }

    /// Per-tick command state: throttles decay and one queued suggestion request per player
    /// is answered (vanilla's connection tick).
    pub(crate) fn tick_commands(&mut self) {
        let mut due: Vec<(ConnectionId, i32, String)> = self
            .command_players
            .iter_mut()
            .filter_map(|(connection, state)| {
                state.tick().map(|(id, command)| (*connection, id, command))
            })
            .collect();
        due.sort_unstable_by_key(|(connection, ..)| *connection);
        for (connection, id, command) in due {
            self.answer_suggestion(connection, id, &command);
        }
    }

    fn answer_suggestion(&mut self, connection: ConnectionId, id: i32, command: &str) {
        let Some(source) = self.player_source(connection) else {
            return;
        };
        // Custom suggestion providers (e.g. `/op` suggests online non-ops) read the online
        // players and the admin lists from this snapshot.
        let targets = super::builtin::admin_common::reads_targets(&source, command);
        let entity_views = if targets {
            self.command_entities()
        } else {
            Vec::new()
        };
        let answer = super::builtin::admin_common::with_snapshot(
            self,
            command,
            targets,
            entity_views,
            || suggest(self.commands.dispatcher(), source, id, command),
        );
        let Some(answer) = answer else {
            return;
        };
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_brigadier::literal;
    use plank_ports::LevelId;
    use plank_types::Vec3;

    use super::*;
    use crate::game::commands::throttle::COMMAND_SPAM_THRESHOLD_SECONDS;
    use crate::game::commands::{CommandRegistry, PermissionSet};

    fn source(level: u8) -> CommandSource {
        let mut source = CommandSource::console(LevelId::OVERWORLD, Vec3::new(0.0, 0.0, 0.0));
        source.permissions = PermissionSet::level_based(level);
        source
    }

    #[test]
    fn only_the_newest_request_is_answered_once_per_tick() {
        let mut state = PlayerCommandState::new(COMMAND_SPAM_THRESHOLD_SECONDS);
        // Budget available: the first request is processed at once.
        assert_eq!(state.queue(1, "/a".into()), Some((1, "/a".into())));
        // No budget left this tick: requests coalesce, the newest wins.
        assert_eq!(state.queue(2, "/b".into()), None);
        assert_eq!(state.queue(3, "/c".into()), None);
        assert_eq!(state.tick(), Some((3, "/c".into())));
        assert_eq!(state.tick(), None);
        // After an idle tick the budget is back.
        assert_eq!(state.queue(4, "/d".into()), Some((4, "/d".into())));
    }

    #[test]
    fn paper_limits() {
        let mut state = PlayerCommandState::new(COMMAND_SPAM_THRESHOLD_SECONDS);
        let long = format!("/{}", "a".repeat(300));
        assert_eq!(admit(&mut state, &long, false, false), Admission::Skip);
        assert_eq!(admit(&mut state, &long, true, true), Admission::Kick);
        let spaced = format!("/tp {}", "a".repeat(100));
        assert_eq!(admit(&mut state, &spaced, false, false), Admission::Accept);
        let late_space = format!("/{} x", "a".repeat(70));
        assert_eq!(
            admit(&mut state, &late_space, false, false),
            Admission::Kick
        );
        assert_eq!(admit(&mut state, "/help", false, false), Admission::Accept);

        let mut spammer = PlayerCommandState::new(COMMAND_SPAM_THRESHOLD_SECONDS);
        for _ in 0..499 {
            assert_eq!(admit(&mut spammer, "/l", false, false), Admission::Accept);
        }
        assert_eq!(admit(&mut spammer, "/l", false, false), Admission::Kick);
        assert_eq!(admit(&mut spammer, "/l", false, true), Admission::Accept);
    }

    #[test]
    fn suggestions_skip_unusable_children_and_use_utf16_ranges() {
        let registry = CommandRegistry::vanilla();
        let dispatcher = registry.dispatcher();
        let answer = suggest(dispatcher, source(0), 5, "/").unwrap();
        let texts: Vec<&str> = answer.suggestions.iter().map(|s| s.text.as_str()).collect();
        assert!(texts.contains(&"help") && texts.contains(&"list"));
        assert!(!texts.contains(&"stop"));
        assert_eq!((answer.id.0, answer.start.0, answer.length.0), (5, 1, 0));
        let answer = suggest(dispatcher, source(4), 6, "/st").unwrap();
        let texts: Vec<&str> = answer.suggestions.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["stop", "stopsound", "stopwatch"]);
        assert_eq!((answer.start.0, answer.length.0), (1, 2));
        assert!(
            suggest(dispatcher, source(0), 7, "/st").is_none(),
            "no empty answers"
        );
        // UTF-16 positions: the emoji is two units.
        let mut registry = CommandRegistry::new();
        registry.register(literal("\u{1f600}x").executes(|_| Ok(1)));
        let answer = suggest(registry.dispatcher(), source(0), 1, "\u{1f600}").unwrap();
        assert_eq!((answer.start.0, answer.length.0), (0, 2));
    }

    #[test]
    fn suggestions_are_capped() {
        let mut registry = CommandRegistry::new();
        for i in 0..1100 {
            registry.register(literal(format!("c{i:04}")).executes(|_| Ok(1)));
        }
        let answer = suggest(registry.dispatcher(), source(0), 1, "c").unwrap();
        assert_eq!(answer.suggestions.len(), MAX_SUGGESTIONS);
    }
}
