//! Plumbing shared by the admin commands (M6 W2-a): the online players as the admin lists see
//! them, kicks, `game_profile` and `message` evaluation, and the snapshot that custom
//! suggestion providers read.
//!
//! # Suggestions with game data
//!
//! Brigadier's suggestion providers only get the parsed context, but vanilla's `/op`,
//! `/deop`, `/pardon`, `/pardon-ip` and `/whitelist add|remove` suggest online players or list
//! contents. [`ServerState::answer_suggestion`](crate::game) computes suggestions inside
//! [`with_suggestion_data`], which makes a snapshot of the online players and the admin lists
//! available to the providers made by [`suggest_from`] for the duration of the call (a
//! thread-local: suggestions are computed on the game thread, synchronously).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use plank_brigadier::{CommandSyntaxError, SuggestionProvider};
use plank_ports::{AdminListKind, ConnectionId, IoCompletion, NameAndId, ResolvedProfile};
use plank_types::TextComponent;
use uuid::Uuid;

use crate::admin::{AdminSnapshot, Kick, OnlinePlayer};
use crate::game::ServerState;
use crate::game::commands::arguments::world::{CommandWorld, PlayerView};
use crate::game::commands::arguments::{
    EntitySelector, GameProfileTarget, ParsedMessage, allows_selectors, suggest_strings,
    unknown_player,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    CommandOutcome, CommandResult, CommandSource, Context, Exec, command_error,
};
use crate::game::entities::EntityTargetView;

/// Refuses a change of a list whose file could not be read: the change could not be saved,
/// and a save would lose the entries the server never saw.
pub(super) fn writable(exec: &mut Exec<'_>, kind: AdminListKind) -> Result<(), CommandSyntaxError> {
    if !exec.state().admin.unreadable(kind) {
        return Ok(());
    }
    let (file, then) = match kind {
        AdminListKind::Whitelist => ("whitelist.json", "run /whitelist reload"),
        AdminListKind::Ops => ("ops.json", "restart the server"),
        AdminListKind::BannedPlayers => ("banned-players.json", "restart the server"),
        AdminListKind::BannedIps => ("banned-ips.json", "restart the server"),
    };
    Err(command_error(TextComponent::text(format!(
        "{file} could not be read, so nothing was changed. Correct the file and {then}"
    ))))
}

/// Says, after a listing, that the file of `kind` could not be read: what the listing shows
/// is not what the file holds.
pub(super) fn note_unread(exec: &mut Exec<'_>, kind: AdminListKind) {
    if !exec.state().admin.unreadable(kind) {
        return;
    }
    let note = match kind {
        AdminListKind::Whitelist if exec.state().admin.white_list() => {
            "whitelist.json could not be read; who it lists is not let in until it is read"
        }
        AdminListKind::Whitelist => {
            "whitelist.json could not be read; the white list is off, so everybody can join"
        }
        AdminListKind::BannedPlayers => {
            "banned-players.json could not be read; its bans are not in force"
        }
        AdminListKind::BannedIps => "banned-ips.json could not be read; its bans are not in force",
        AdminListKind::Ops => "ops.json could not be read; its operators have no rights",
    };
    exec.success(TextComponent::text(note), false);
}

/// What custom suggestion providers may read: the online players (name and UUID, in join
/// order), the admin lists and the time for ban expiry checks.
pub(crate) struct SuggestionData {
    /// Online players in join order.
    pub online: Vec<(String, Uuid)>,
    /// The identifiers of the loaded levels, in vanilla's order.
    pub levels: Vec<String>,
    /// The admin lists.
    pub admin: Arc<AdminSnapshot>,
    /// The current time in epoch milliseconds.
    pub now_ms: i64,
    /// The scoreboard's objective names, sorted.
    pub objectives: Vec<String>,
    /// The custom boss bar identifiers, sorted.
    pub bossbars: Vec<String>,
    /// The command storage identifiers, sorted.
    pub storages: Vec<String>,
    /// The stopwatch identifiers, sorted.
    pub stopwatches: Vec<String>,
    /// The online players as selector views (with their tags), in join order.
    pub player_views: Vec<PlayerView>,
    /// The stored entities of every loaded level as selector views (with their tags).
    pub entity_views: Vec<EntityTargetView>,
    /// The loaded levels with their dimension identifiers, overworld first.
    pub level_ids: Vec<(plank_types::Identifier, plank_ports::LevelId)>,
    /// The ids of the random sequences created so far, sorted.
    pub random_sequences: Vec<String>,
    /// The structure template ids the template manager lists, sorted.
    pub structures: Vec<String>,
}

thread_local! {
    static SUGGESTION_DATA: RefCell<Option<Rc<SuggestionData>>> = const { RefCell::new(None) };
}

/// Runs `compute` (suggestion computation) with a snapshot of `state` available to the
/// providers made by [`suggest_from`].
pub(crate) fn with_suggestion_data<R>(
    state: &ServerState,
    command: &str,
    entity_views: Vec<EntityTargetView>,
    compute: impl FnOnce() -> R,
) -> R {
    with_snapshot(state, command, true, entity_views, compute)
}

/// Whether completing `command` for `source` reads views of players and entities: only the
/// tags a `/tag remove` offers do, and only a source that may use selectors gets those.
pub(crate) fn reads_targets(source: &CommandSource, command: &str) -> bool {
    command.contains("tag") && allows_selectors(source)
}

/// [`with_suggestion_data`], with the views of the players only when `targets`.
pub(crate) fn with_snapshot<R>(
    state: &ServerState,
    command: &str,
    targets: bool,
    entity_views: Vec<EntityTargetView>,
    compute: impl FnOnce() -> R,
) -> R {
    struct Restore(Option<Rc<SuggestionData>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            SUGGESTION_DATA.with(|slot| *slot.borrow_mut() = previous);
        }
    }
    let data = Rc::new(SuggestionData {
        online: players_in_join_order(state)
            .into_iter()
            .map(|(_, name, id)| (name, id))
            .collect(),
        levels: state
            .level_ids()
            .into_iter()
            .filter_map(|level| level.name().map(str::to_owned))
            .collect(),
        admin: Arc::clone(state.admin.snapshot()),
        now_ms: crate::game::now_ms(),
        objectives: {
            let mut names: Vec<String> = state
                .scoreboard
                .board
                .objective_names()
                .map(str::to_owned)
                .collect();
            names.sort();
            names
        },
        bossbars: state.custom_bossbars.keys().cloned().collect(),
        storages: state
            .command_storage
            .keys()
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
        stopwatches: state.stopwatches.ids(),
        // The snapshot outlives the borrow of the state, so it holds each player's data,
        // built only for a command that can hold an `nbt=` or `advancements=` selector
        // option: the option's name is in the text as written, quoted or not.
        player_views: if targets {
            let world = StateWorld::new(state);
            let mut views = world.players();
            if command.contains("nbt") {
                for view in &mut views {
                    view.nbt = world.player_nbt(view);
                }
            }
            if command.contains("advancements") {
                for view in &mut views {
                    if let Some(progress) = world.player_advancements(view) {
                        view.advancements = progress;
                    }
                }
            }
            views
        } else {
            Vec::new()
        },
        entity_views,
        level_ids: state
            .level_ids()
            .into_iter()
            .filter_map(|level| Some((plank_types::Identifier::parse(level.name()?).ok()?, level)))
            .collect(),
        random_sequences: {
            let mut ids = state.block_changes.context.loot_sequences.ids();
            ids.sort();
            ids
        },
        structures: crate::game::structure_blocks::template_ids(state),
    });
    let previous = SUGGESTION_DATA.with(|slot| slot.borrow_mut().replace(data));
    let _restore = Restore(previous);
    compute()
}

/// The current suggestion snapshot (nothing outside [`with_suggestion_data`]): what
/// providers that need the world (the `/tag remove` name suggestions) read.
pub(crate) fn suggestion_snapshot() -> Option<Rc<SuggestionData>> {
    SUGGESTION_DATA.with(|slot| slot.borrow().clone())
}

/// A [`CommandWorld`] over a snapshot's players and levels, for providers that evaluate
/// selectors (the `/tag remove` name suggestions). Random picks always take the first.
pub(crate) struct SnapshotWorld {
    /// The snapshot's players.
    pub players: Vec<PlayerView>,
    /// The snapshot's levels.
    pub levels: Vec<(plank_types::Identifier, plank_ports::LevelId)>,
}

impl CommandWorld for SnapshotWorld {
    fn players(&self) -> Vec<PlayerView> {
        self.players.clone()
    }

    fn random_below(&self, _bound: usize) -> usize {
        0
    }

    fn levels(&self) -> Vec<(plank_types::Identifier, plank_ports::LevelId)> {
        self.levels.clone()
    }
}

/// A suggestion provider offering `names(snapshot)` like `SharedSuggestionProvider.suggest`
/// (nothing outside [`with_suggestion_data`]).
pub(super) fn suggest_from(
    names: fn(&SuggestionData) -> Vec<String>,
) -> SuggestionProvider<CommandSource> {
    Arc::new(move |_, mut builder| {
        if let Some(data) = SUGGESTION_DATA.with(|slot| slot.borrow().clone()) {
            suggest_strings(names(&data), &mut builder);
        }
        Ok(builder.build())
    })
}

/// The online player names of the current suggestion snapshot, in join order (none outside
/// [`with_suggestion_data`]): what `entity` arguments suggest besides selectors.
pub(crate) fn online_names() -> Vec<String> {
    SUGGESTION_DATA.with(|slot| {
        slot.borrow().as_ref().map_or_else(Vec::new, |data| {
            data.online.iter().map(|(name, _)| name.clone()).collect()
        })
    })
}

/// The identifiers of the loaded levels of the current suggestion snapshot (none outside
/// [`with_suggestion_data`]): what `dimension` arguments suggest.
pub(crate) fn level_names() -> Vec<String> {
    SUGGESTION_DATA.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_else(Vec::new, |data| data.levels.clone())
    })
}

/// Whether the command is being parsed for tab completion (inside
/// [`with_suggestion_data`]).
pub(crate) fn suggesting() -> bool {
    SUGGESTION_DATA.with(|slot| slot.borrow().is_some())
}

/// The random sequence ids of the current suggestion snapshot (none outside
/// [`with_suggestion_data`]): what `/random` sequence arguments suggest.
pub(crate) fn random_sequence_names() -> Vec<String> {
    SUGGESTION_DATA.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_else(Vec::new, |data| data.random_sequences.clone())
    })
}

/// The structure template ids of the current suggestion snapshot, when one is set:
/// what the `template` argument of `/place template` suggests.
pub(crate) fn structure_template_names() -> Option<Vec<String>> {
    SUGGESTION_DATA.with(|slot| slot.borrow().as_ref().map(|data| data.structures.clone()))
}

/// The command storage identifiers of the current suggestion snapshot (none outside
/// [`with_suggestion_data`]): what `storage` arguments suggest.
pub(crate) fn storage_names() -> Vec<String> {
    SUGGESTION_DATA.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_else(Vec::new, |data| data.storages.clone())
    })
}

/// The online players as `(connection, name, uuid)`, in join order (entity ids grow with each
/// join).
fn players_in_join_order(state: &ServerState) -> Vec<(ConnectionId, String, Uuid)> {
    let mut players: Vec<_> = state.players.iter().collect();
    players.sort_by_key(|(_, player)| player.entity_id());
    players
        .into_iter()
        .map(|(connection, player)| (*connection, player.name().to_owned(), player.uuid()))
        .collect()
}

/// The online players as the admin lists see them (UUID and address), in join order.
pub(super) fn online(state: &ServerState) -> Vec<OnlinePlayer> {
    let mut players: Vec<_> = state.players.values().collect();
    players.sort_by_key(|player| player.entity_id());
    players
        .into_iter()
        .map(|player| OnlinePlayer {
            id: player.uuid(),
            address: player.address().map(|address| address.ip()),
        })
        .collect()
}

/// The connection of the online player with profile UUID `id`.
pub(super) fn connection_of(state: &ServerState, id: Uuid) -> Option<ConnectionId> {
    state
        .players
        .iter()
        .find(|(_, player)| player.uuid() == id)
        .map(|(connection, _)| *connection)
}

/// Disconnects every kicked player that is still online.
pub(super) fn apply_kicks(state: &mut ServerState, kicks: Vec<Kick>) {
    for kick in kicks {
        if let Some(connection) = connection_of(state, kick.player)
            && let Some(player) = state.players.get_mut(&connection)
        {
            player.kick(kick.reason);
        }
    }
}

/// Re-sends the op level and command tree of `id` if they are online (`PlayerList.op` and
/// `deop` call `sendPlayerPermissionLevel`).
pub(super) fn refresh_permissions(state: &mut ServerState, id: Uuid) {
    if let Some(connection) = connection_of(state, id) {
        state.send_permission_level(connection);
    }
}

/// Runs `body` with the profiles of `game_profile` argument `name`
/// (`GameProfileArgument.getGameProfiles`): a selector's online players, or one typed
/// name. A name is looked up among the online players first (ignoring case), then through
/// the resolver's synchronous step (the user cache, or the offline UUID in offline mode).
/// When only the profile-service step can answer, the command suspends: the lookup runs on
/// its own thread, never the game thread, and `body` finishes the command when the answer
/// arrives through the io sink, as the official async path does; an unanswered name fails
/// with `argument.player.unknown`, like one no step resolves.
pub(super) fn with_game_profiles(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
    body: impl FnOnce(&mut Exec<'_>, Vec<NameAndId>) -> CommandOutcome + Send + 'static,
) -> CommandOutcome {
    let target = context.argument::<GameProfileTarget>(name)?.clone();
    let source = exec.source().clone();
    let (immediate, typed) = {
        let state = exec.state();
        let world = StateWorld::new(state);
        if let Some(selected) = target.selected_players(&source, &world) {
            (
                Some(
                    selected?
                        .into_iter()
                        .map(|(name, id)| NameAndId { id, name })
                        .collect::<Vec<NameAndId>>(),
                ),
                None,
            )
        } else {
            let GameProfileTarget::Name(typed) = target else {
                return Err(unknown_player());
            };
            if let Some(player) = world.player_by_name(&typed) {
                (
                    Some(vec![NameAndId {
                        id: player.uuid,
                        name: player.name,
                    }]),
                    None,
                )
            } else if let Some(profile) = state.admin.resolve_profile(&typed) {
                (Some(vec![NameAndId::of(&profile)]), None)
            } else {
                (None, Some(typed))
            }
        }
    };
    if let Some(profiles) = immediate {
        return body(exec, profiles);
    }
    let Some(typed) = typed else {
        return Err(unknown_player());
    };
    let (resolver, sink) = {
        let state = exec.state();
        if !state.admin.profile_needs_network(&typed) {
            return Err(unknown_player());
        }
        let Some(sink) = state.io_sink.clone() else {
            return Err(unknown_player());
        };
        (state.admin.profile_resolver(), sink)
    };
    let result = exec.pending(move |exec, completion| {
        let found = completion
            .downcast::<Option<ResolvedProfile>>()
            .map_or(None, |boxed| *boxed);
        match found {
            Some(found) => body(
                exec,
                vec![NameAndId {
                    id: found.id,
                    name: found.name,
                }],
            ),
            None => Err(unknown_player()),
        }
    });
    if let CommandResult::Pending(token) = result {
        let err_sink = Arc::clone(&sink);
        let spawned = std::thread::Builder::new()
            .name("plank-admin-profile".to_owned())
            .spawn(move || {
                let found = resolver
                    .lookup_network(&typed)
                    .map(|profile| ResolvedProfile {
                        id: profile.id,
                        name: profile.name,
                        properties: profile.properties,
                    });
                sink.complete(IoCompletion::ProfileFetched {
                    token: token.0,
                    result: found,
                });
            });
        if spawned.is_err() {
            err_sink.complete(IoCompletion::ProfileFetched {
                token: token.0,
                result: None,
            });
        }
    }
    Ok(result)
}

/// The resolved `message` argument `name` (`MessageArgument.getMessage`): selectors expanded
/// when the source may use them.
pub(super) fn message(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<TextComponent, CommandSyntaxError> {
    let message = context.argument::<ParsedMessage>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    message.resolve(&source, &StateWorld::new(state))
}

/// The online players of `entity` argument `name` (`EntityArgument.getPlayers`:
/// `argument.entity.notfound.player` when none).
pub(super) fn players(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Vec<PlayerView>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    selector.players(&source, &StateWorld::new(state))
}

/// Whether `text` is an IP address literal (Guava's `InetAddresses.isInetAddress`).
pub(super) fn is_ip_literal(text: &str) -> bool {
    text.parse::<std::net::IpAddr>().is_ok()
}

/// A translatable component without arguments.
pub(super) fn tr(key: &str) -> TextComponent {
    TextComponent::translatable(key, vec![])
}

/// A plain text translation argument (a Java string argument; numbers are passed as
/// [`TranslationArg`](plank_types::text::TranslationArg) numbers instead).
pub(super) fn arg(value: impl Into<String>) -> TextComponent {
    TextComponent::text(value)
}
