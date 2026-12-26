//! `/advancement (grant|revoke) <targets> (only|from|until|through) <advancement>` and
//! `/advancement (grant|revoke) <targets> everything` (level 2; vanilla `AdvancementCommands`).
//!
//! The mode selects the advancements:
//!
//! * `only`: the advancement;
//! * `from`: it and every descendant;
//! * `until`: its ancestors (nearest first) and it;
//! * `through`: its ancestors, it and every descendant;
//! * `everything`: every advancement.
//!
//! Granting awards every unfinished criterion (which grants the rewards), revoking every
//! obtained one. The response is vanilla's: the number of advancements or players changed,
//! with the failure key when nothing changed. The criterion variant of the vanilla command
//! (`only <advancement> <criterion>`) is not registered.

use plank_brigadier::arguments::greedy_string;
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::advancement::{AdvancementIdx, AdvancementManager};
use plank_types::text::TranslationArg;
use plank_types::{Identifier, TextComponent};

use super::admin_common::players;
use crate::game::advancements::{advancement_name, select, set_advancement, set_criterion};
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{EntityArgument, ResourceKeyArgument, ResourceRef};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `grant` or `revoke`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Grant,
    Revoke,
}

impl Action {
    const fn name(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Revoke => "revoke",
        }
    }

    const fn grant(self) -> bool {
        matches!(self, Self::Grant)
    }
}

/// The advancement selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Only,
    From,
    Until,
    Through,
    Everything,
}

impl Mode {
    const fn name(self) -> &'static str {
        match self {
            Self::Only => "only",
            Self::From => "from",
            Self::Until => "until",
            Self::Through => "through",
            Self::Everything => "everything",
        }
    }
}

fn advancement_id() -> Identifier {
    Identifier::minecraft("advancement").unwrap_or_else(|_| unreachable!("a valid registry id"))
}

/// The advancement getter: 26.3's `ResourceKeyArgument.getAdvancement` answers
/// `advancement.advancementNotFound` for an unknown id; 26.4's checked resource refuses
/// it while parsing, so its getter never sees one (the same key is kept as the fallback).
fn advancement_argument(context: &Context) -> Result<AdvancementIdx, CommandSyntaxError> {
    let key = context.argument::<ResourceRef>("advancement")?;
    AdvancementManager::vanilla()
        .by_id(key.id.as_str())
        .ok_or_else(|| {
            if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
                command_error_key(
                    "argument.resource.not_found",
                    vec![
                        TextComponent::text(key.id.as_str()),
                        TextComponent::text("minecraft:advancement"),
                    ],
                )
            } else {
                command_error_key(
                    "advancement.advancementNotFound",
                    vec![TextComponent::text(key.id.as_str())],
                )
            }
        })
}

fn branch(registry: &mut CommandRegistry, action: Action) -> Builder {
    let mut targets = argument("targets", EntityArgument::players());
    for mode in [Mode::Only, Mode::From, Mode::Until, Mode::Through] {
        let mut selection = argument(
            "advancement",
            ResourceKeyArgument::new(advancement_id()).resource_in_26_4(),
        )
        .runs(registry, move |context, exec| {
            let targets = players(context, exec, "targets")?;
            let advancement = advancement_argument(context)?;
            run(exec, &targets, action, mode, &[advancement])
        });
        if mode == Mode::Only {
            let criterion = argument("criterion", greedy_string())
                .suggests(|context, mut builder| {
                    if let Ok(reference) = context.argument::<ResourceRef>("advancement")
                        && let Some(advancement) = AdvancementManager::vanilla()
                            .by_id(reference.id.as_str())
                            .and_then(|a| AdvancementManager::vanilla().get(a))
                    {
                        for criterion in &advancement.criteria {
                            builder.suggest(criterion.name.clone());
                        }
                    }
                    Ok(builder.build())
                })
                .runs(registry, move |context, exec| {
                    let targets = players(context, exec, "targets")?;
                    let advancement = advancement_argument(context)?;
                    let criterion = plank_brigadier::arguments::get_string(context, "criterion")?;
                    run_criterion(exec, &targets, action, advancement, &criterion)
                });
            selection = selection.then(criterion);
        }
        targets = targets.then(literal(mode.name()).then(selection));
    }
    let everything = literal("everything").runs(registry, move |context, exec| {
        let targets = players(context, exec, "targets")?;
        let all: Vec<AdvancementIdx> = (0..AdvancementManager::vanilla().len()).collect();
        run(exec, &targets, action, Mode::Everything, &all)
    });
    literal(action.name()).then(targets.then(everything))
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let grant = branch(registry, Action::Grant);
    let revoke = branch(registry, Action::Revoke);
    registry.register(
        literal("advancement")
            .requires(Requirement::Level(LEVEL))
            .then(grant)
            .then(revoke),
    );
}

fn run_criterion(
    exec: &mut Exec<'_>,
    targets: &[PlayerView],
    action: Action,
    advancement: AdvancementIdx,
    criterion: &str,
) -> CommandOutcome {
    let announce = exec
        .state_ref()
        .game_rules()
        .get_bool("show_advancement_messages");
    let manager = AdvancementManager::vanilla();
    let Some(advancement_data) = manager.get(advancement) else {
        return Err(command_error_key("advancement.advancementNotFound", vec![]));
    };
    if advancement_data.criterion(criterion).is_none() {
        return Err(command_error_key(
            "commands.advancement.criterionNotFound",
            vec![
                advancement_name(advancement_data),
                TextComponent::text(criterion.to_owned()),
            ],
        ));
    }
    let mut changed_targets: Vec<&PlayerView> = Vec::new();
    for target in targets {
        let changed = match exec.state().players.get_mut(&target.connection) {
            Some(player) => set_criterion(player, advancement, criterion, action.grant(), announce),
            None => false,
        };
        // The announcement goes out with the award, before the command's answer.
        exec.state()
            .send_pending_advancement_messages(target.connection);
        if changed {
            changed_targets.push(target);
        }
    }
    let name = advancement_name(advancement_data);
    let key = |suffix: &str| format!("commands.advancement.{}.{suffix}", action.name());
    if changed_targets.is_empty() {
        let failure = match (action, targets.len() == 1) {
            (Action::Grant, true) => "commands.advancement.grant.criterion.to.one.failure",
            (Action::Grant, false) => "commands.advancement.grant.criterion.to.many.failure",
            (Action::Revoke, true) => "commands.advancement.revoke.criterion.to.one.failure",
            (Action::Revoke, false) => "commands.advancement.revoke.criterion.to.many.failure",
        };
        return Err(command_error_key_with(
            failure,
            vec![
                TranslationArg::Component(TextComponent::text(criterion.to_owned())),
                TranslationArg::Component(name),
                if targets.len() == 1 {
                    TranslationArg::Component(targets[0].display_name.clone())
                } else {
                    TranslationArg::Int(i32::try_from(targets.len()).unwrap_or(i32::MAX))
                },
            ],
        ));
    }
    let message = if changed_targets.len() == 1 {
        TextComponent::translatable_with(
            key("criterion.to.one.success"),
            vec![
                TranslationArg::Component(TextComponent::text(criterion.to_owned())),
                TranslationArg::Component(name),
                TranslationArg::Component(changed_targets[0].display_name.clone()),
            ],
        )
    } else {
        TextComponent::translatable_with(
            key("criterion.to.many.success"),
            vec![
                TranslationArg::Component(TextComponent::text(criterion.to_owned())),
                TranslationArg::Component(name),
                TranslationArg::Int(i32::try_from(changed_targets.len()).unwrap_or(i32::MAX)),
            ],
        )
    };
    exec.success(message, true);
    Ok(i32::try_from(changed_targets.len())
        .unwrap_or(i32::MAX)
        .into())
}

fn run(
    exec: &mut Exec<'_>,
    targets: &[PlayerView],
    action: Action,
    mode: Mode,
    selected: &[AdvancementIdx],
) -> CommandOutcome {
    // The mode expands a single named advancement; `everything` passes the whole list.
    let list: Vec<AdvancementIdx> = if mode == Mode::Everything {
        selected.to_vec()
    } else {
        selected.first().map_or_else(Vec::new, |&a| {
            select(
                a,
                matches!(mode, Mode::From | Mode::Through),
                matches!(mode, Mode::Until | Mode::Through),
            )
        })
    };
    // `grant ... everything` is silent: vanilla flushes the pending changes with toasts,
    // grants, then flushes the mass grant with `showAdvancements` false
    // (`AdvancementCommands.Action.perform`). `revoke ... everything` keeps the toasts.
    let silent = action == Action::Grant && mode == Mode::Everything;
    if silent {
        for target in targets {
            if let Some(player) = exec.state().players.get_mut(&target.connection)
                && let Some(packet) = player.advancements_mut().flush(true)
            {
                player.send(&packet);
            }
        }
    }
    let mut changed_targets: Vec<&PlayerView> = Vec::new();
    let mut total = 0;
    let announce = exec
        .state_ref()
        .game_rules()
        .get_bool("show_advancement_messages");
    for target in targets {
        let changed = match exec.state().players.get_mut(&target.connection) {
            Some(player) => {
                let mut changed = 0;
                for &advancement in &list {
                    if set_advancement(player, advancement, action.grant(), announce) > 0 {
                        changed += 1;
                    }
                }
                changed
            }
            None => 0,
        };
        // The announcements go out with the awards, before the command's answer.
        exec.state()
            .send_pending_advancement_messages(target.connection);
        if changed != 0 {
            changed_targets.push(target);
        }
        total += changed;
    }
    if silent {
        for target in targets {
            if let Some(player) = exec.state().players.get_mut(&target.connection)
                && let Some(packet) = player.advancements_mut().flush(false)
            {
                player.send(&packet);
            }
        }
    }
    let message = report(action, &list, targets, &changed_targets, total)?;
    exec.success(message, true);
    Ok(total.into())
}

/// The static failure key of a response.
fn failure_key(action: Action, single_advancement: bool, single_player: bool) -> &'static str {
    match (action, single_advancement, single_player) {
        (Action::Grant, true, true) => "commands.advancement.grant.one.to.one.failure",
        (Action::Grant, true, false) => "commands.advancement.grant.one.to.many.failure",
        (Action::Grant, false, true) => "commands.advancement.grant.many.to.one.failure",
        (Action::Grant, false, false) => "commands.advancement.grant.many.to.many.failure",
        (Action::Revoke, true, true) => "commands.advancement.revoke.one.to.one.failure",
        (Action::Revoke, true, false) => "commands.advancement.revoke.one.to.many.failure",
        (Action::Revoke, false, true) => "commands.advancement.revoke.many.to.one.failure",
        (Action::Revoke, false, false) => "commands.advancement.revoke.many.to.many.failure",
    }
}

/// Vanilla's response: the success message with the changed counts, or the failure when
/// nothing changed.
fn report(
    action: Action,
    list: &[AdvancementIdx],
    targets: &[PlayerView],
    changed: &[&PlayerView],
    total: i32,
) -> Result<TextComponent, CommandSyntaxError> {
    let key = |suffix: &str| format!("commands.advancement.{}.{suffix}", action.name());
    let manager = AdvancementManager::vanilla();
    let target_count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let changed_count = i32::try_from(changed.len()).unwrap_or(i32::MAX);
    let first_name = changed
        .first()
        .map_or_else(TextComponent::default, |p| p.display_name.clone());
    if list.len() == 1 {
        let Some(advancement) = manager.get(list[0]) else {
            return Err(command_error_key("advancement.advancementNotFound", vec![]));
        };
        let name = advancement_name(advancement);
        return if total == 0 {
            Err(command_error_key_with(
                failure_key(action, true, targets.len() == 1),
                vec![
                    TranslationArg::Component(name),
                    if targets.len() == 1 {
                        TranslationArg::Component(targets[0].display_name.clone())
                    } else {
                        TranslationArg::Int(target_count)
                    },
                ],
            ))
        } else if changed.len() == 1 {
            Ok(TextComponent::translatable_with(
                key("one.to.one.success"),
                vec![
                    TranslationArg::Component(name),
                    TranslationArg::Component(first_name),
                ],
            ))
        } else {
            Ok(TextComponent::translatable_with(
                key("one.to.many.success"),
                vec![
                    TranslationArg::Component(name),
                    TranslationArg::Int(changed_count),
                ],
            ))
        };
    }
    let count = i32::try_from(list.len()).unwrap_or(i32::MAX);
    if total == 0 {
        return Err(command_error_key_with(
            failure_key(action, false, targets.len() == 1),
            vec![
                TranslationArg::Int(count),
                if targets.len() == 1 {
                    TranslationArg::Component(targets[0].display_name.clone())
                } else {
                    TranslationArg::Int(target_count)
                },
            ],
        ));
    }
    Ok(TextComponent::translatable_with(
        key(if changed.len() == 1 {
            "many.to.one.success"
        } else {
            "many.to.many.success"
        }),
        vec![
            TranslationArg::Int(count),
            if changed.len() == 1 {
                TranslationArg::Component(first_name)
            } else {
                TranslationArg::Int(changed_count)
            },
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::super::setblock::test_support::{Server, args, key, server};

    /// The `select_advancements_tab` packets Alex received, in order (each with its tab).
    fn selected_tabs(server: &Server) -> Vec<Option<plank_types::Identifier>> {
        use plank_ports::Outbound;
        use plank_protocol::Decode as _;
        use plank_protocol::types::VarInt;

        let mut recorded = server.alex.0.lock().unwrap();
        let tabs = recorded
            .iter()
            .filter_map(|message| match message {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    if id != plank_protocol::ids::play::clientbound::SELECT_ADVANCEMENTS_TAB {
                        return None;
                    }
                    plank_protocol::packets::play::SelectAdvancementsTab::decode(&mut body)
                        .ok()
                        .map(|packet| packet.tab)
                }
                _ => None,
            })
            .collect();
        recorded.clear();
        tabs
    }

    /// The `update_advancements` packets Alex received, in order.
    fn updates(server: &Server) -> Vec<plank_protocol::packets::play::UpdateAdvancements> {
        use plank_ports::Outbound;
        use plank_protocol::Decode as _;
        use plank_protocol::types::VarInt;

        // The stack component reader of the protocol adapter (installed at server startup).
        crate::install_protocol_hooks();
        let recorded = server.alex.0.lock().unwrap();
        recorded
            .iter()
            .filter_map(|message| match message {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    if id != plank_protocol::ids::play::clientbound::UPDATE_ADVANCEMENTS {
                        return None;
                    }
                    plank_protocol::packets::play::UpdateAdvancements::decode(&mut body).ok()
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn grants_and_revokes_a_named_advancement() {
        let mut server = server();
        server.run("advancement grant Alex only minecraft:story/root");
        assert_eq!(
            key(&server.chats()[0]),
            "commands.advancement.grant.one.to.one.success"
        );
        // Already done: the failure key.
        server.run("advancement grant Alex only minecraft:story/root");
        assert_eq!(
            server.only_key(),
            "commands.advancement.grant.one.to.one.failure"
        );
        server.run("advancement revoke Alex only minecraft:story/root");
        assert_eq!(
            server.only_key(),
            "commands.advancement.revoke.one.to.one.success"
        );
        server.run("advancement grant Alex only minecraft:nope");
        assert_eq!(server.only_key(), "advancement.advancementNotFound");
    }

    /// 26.3's key argument is resolved by its getter (`advancement.advancementNotFound`);
    /// 26.4's checked resource refuses an unknown id while parsing, in every mode.
    #[test]
    fn unknown_advancement_errors_follow_the_version() {
        {
            let mut server = server();
            server.run("advancement grant Alex only minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "advancement.advancementNotFound");
            assert_eq!(args(&chats[0]), ["minecraft:nope"]);
            server.run("advancement grant Alex only minecraft:story/root");
            assert_eq!(
                server.only_key(),
                "commands.advancement.grant.one.to.one.success"
            );
        }
        // The 26.4 server is built under 26.4: its advancement indexes are that
        // version's, and a 26.3 player's progress vector is shorter.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let mut server = server();
            for mode in ["only", "from", "until", "through"] {
                server.run(&format!("advancement grant Alex {mode} minecraft:nope"));
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "argument.resource.not_found",
                    "{mode} in 26.4"
                );
                assert_eq!(
                    args(&chats[0]),
                    ["minecraft:nope", "minecraft:advancement"],
                    "{mode} in 26.4"
                );
            }
            server.run("advancement grant Alex only minecraft:story/root");
            assert_eq!(
                server.only_key(),
                "commands.advancement.grant.one.to.one.success",
                "a known advancement in 26.4"
            );
        });
    }

    /// The nothing-changed failures carry the player (named) or the player count (as
    /// a number), per the tracker's any-target dispatch — rendered and typed so.
    #[test]
    fn failure_names_the_player_or_the_number() {
        use plank_types::text::{Content, TranslationArg};

        let raw_args = |server: &mut super::super::setblock::test_support::Server| {
            let chats = server.chats();
            // A failure is red-wrapped (an empty text holding the message).
            let inner = chats[0].extra.first().unwrap_or(&chats[0]);
            match &inner.content {
                Content::Translatable { args, .. } => args.clone(),
                other => panic!("{other:?}"),
            }
        };
        // One player, already granted: the failure names him.
        let mut server = server();
        server.run("advancement grant Alex only minecraft:story/root");
        server.chats();
        server.run("advancement grant Alex only minecraft:story/root");
        let failure = raw_args(&mut server);
        assert!(
            matches!(&failure[1], TranslationArg::Component(c) if crate::game::commands::feedback::render_english(c) == "Alex"),
            "{failure:?}"
        );
        // Two players: the count is a number argument, not text.
        let (mut server, _bravo) = super::super::kill::tests::two();
        server.run("advancement grant @a only minecraft:story/root crafting_table");
        server.chats();
        server.run("advancement grant @a only minecraft:story/root crafting_table");
        let failure = raw_args(&mut server);
        assert!(matches!(&failure[2], TranslationArg::Int(2)), "{failure:?}");
        // And the plain form's failure count is a number too.
        server.run("advancement revoke @a only minecraft:story/root");
        server.chats();
        server.run("advancement revoke @a only minecraft:story/root");
        let failure = raw_args(&mut server);
        assert!(matches!(&failure[1], TranslationArg::Int(2)), "{failure:?}");
    }

    #[test]
    fn everything_grants_and_revokes_the_whole_tree() {
        let mut server = server();
        server.run("advancement grant Alex everything");
        // The announcements come first, as each award sends its own; then the answer.
        let chats = server.chats();
        assert_eq!(
            key(chats.last().unwrap()),
            "commands.advancement.grant.many.to.one.success"
        );
        server.run("advancement revoke Alex everything");
        assert_eq!(
            server.only_key(),
            "commands.advancement.revoke.many.to.one.success"
        );
    }

    /// `grant ... everything` sends its mass update with `showAdvancements` false (no
    /// toasts), after flushing the earlier changes with them; every other command keeps them.
    #[test]
    fn grant_everything_flushes_without_toasts() {
        let mut server = server();
        server.run("advancement grant Alex everything");
        // The command's own flush; the tick tail then has nothing left to send.
        server.state.flush_awards();
        let sent = updates(&server);
        let flags: Vec<(bool, usize, usize)> = sent
            .iter()
            .map(|u| (u.show_advancements, u.progress.len(), u.added.len()))
            .collect();
        assert!(!sent.is_empty(), "the mass grant sends an update");
        assert!(
            sent.iter().all(|update| !update.show_advancements),
            "grant everything hides its toasts: {flags:?}"
        );
        assert!(
            sent.iter().any(|update| !update.progress.is_empty()),
            "the mass grant's progress is in the silent update: {flags:?}"
        );
        // A normal grant still shows them.
        server.run("advancement revoke Alex only minecraft:story/root");
        server.state.flush_awards();
        let sent = updates(&server);
        assert!(
            sent.iter().any(|update| update.show_advancements),
            "a named grant keeps its toasts"
        );
    }

    /// The chat announcement of a command grant follows `show_advancement_messages`
    /// (`PlayerAdvancements.award` checks it for commands too).
    #[test]
    fn grants_respect_show_advancement_messages() {
        let mut server = server();
        server.run("gamerule show_advancement_messages false");
        server.chats();
        server.run("advancement grant Alex only minecraft:story/mine_stone");
        server.state.flush_awards();
        let keys: Vec<String> = server.chats().iter().map(key).collect();
        assert!(
            keys.iter()
                .any(|k| k == "commands.advancement.grant.one.to.one.success"),
            "the grant reports success: {keys:?}"
        );
        assert!(
            !keys.iter().any(|k| k.starts_with("chat.type.advancement")),
            "no announcement under the rule: {keys:?}"
        );
        // With the rule on, the same grant announces.
        server.run("gamerule show_advancement_messages true");
        server.chats();
        server.run("advancement revoke Alex only minecraft:story/mine_stone");
        server.chats();
        server.run("advancement grant Alex only minecraft:story/mine_stone");
        server.state.flush_awards();
        let keys: Vec<String> = server.chats().iter().map(key).collect();
        assert!(
            keys.iter().any(|k| k == "chat.type.advancement.task"),
            "the announcement with the rule on: {keys:?}"
        );
    }

    /// An advancement already done (one alternative of its requirement obtained) grants
    /// nothing: the official `Action.GRANT.perform` returns false before awarding.
    #[test]
    fn granting_a_done_advancement_fails() {
        let mut server = server();
        server.run("advancement grant Alex only minecraft:adventure/kill_a_mob minecraft:zombie");
        let keys: Vec<String> = server.chats().iter().map(key).collect();
        assert_eq!(
            keys,
            [
                "chat.type.advancement.task",
                "commands.advancement.grant.criterion.to.one.success"
            ]
        );
        server.run("advancement grant Alex only minecraft:adventure/kill_a_mob");
        assert_eq!(
            server.only_key(),
            "commands.advancement.grant.one.to.one.failure"
        );
    }

    /// The failure messages name the only target player; with several they count them
    /// (`CommandResponseTracker.dispatch(ANY, ...)`).
    #[test]
    fn failure_messages_name_the_only_target() {
        let mut server = server();
        server.run("advancement grant Alex only minecraft:story/root");
        server.run("advancement grant Alex only minecraft:story/root");
        let chats = server.chats();
        let last = chats.last().unwrap();
        assert_eq!(key(last), "commands.advancement.grant.one.to.one.failure");
        assert_eq!(args(last).last().map(String::as_str), Some("Alex"));
        server.run("advancement grant Alex everything");
        server.run("advancement grant Alex everything");
        let chats = server.chats();
        let last = chats.last().unwrap();
        assert_eq!(key(last), "commands.advancement.grant.many.to.one.failure");
        assert_eq!(args(last).last().map(String::as_str), Some("Alex"));
    }

    /// Opening a root tab echoes it back as the selected tab; opening the same tab again or
    /// closing the screen sends nothing, and a tab that is not a root clears the selection.
    #[test]
    fn seen_advancements_selects_the_tab() {
        use plank_protocol::packets::play::{
            SeenAdvancements, SeenAdvancementsAction, Serverbound,
        };
        use plank_types::Identifier;

        let tab = |id: &str| Identifier::minecraft(id).unwrap();
        let open = |server: &mut Server, id: &str| {
            server.state.handle_packet(
                1,
                Serverbound::SeenAdvancements(SeenAdvancements {
                    action: SeenAdvancementsAction::OpenedTab,
                    tab: Some(tab(id)),
                }),
            );
        };
        let mut server = server();
        open(&mut server, "story/root");
        assert_eq!(selected_tabs(&server), [Some(tab("story/root"))]);
        open(&mut server, "story/root");
        let tabs = selected_tabs(&server);
        assert!(tabs.is_empty(), "the same tab again: {tabs:?}");
        open(&mut server, "story/mine_stone");
        assert_eq!(selected_tabs(&server), [None], "a non-root clears it");
        open(&mut server, "adventure/root");
        assert_eq!(selected_tabs(&server), [Some(tab("adventure/root"))]);
        server.state.handle_packet(
            1,
            Serverbound::SeenAdvancements(SeenAdvancements {
                action: SeenAdvancementsAction::ClosedScreen,
                tab: None,
            }),
        );
        assert!(selected_tabs(&server).is_empty(), "closing sends nothing");
    }
}
