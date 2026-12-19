//! `/experience` and its alias `/xp` (level 2; vanilla `ExperienceCommand`, M10 design D15,
//! D43): add, set and query points and levels.
//!
//! * `add <targets> <amount> [points|levels]` (points by default): `giveExperiencePoints` or
//!   `giveExperienceLevels` for every target (a level-up sound plays at once), tracked with
//!   one each; `commands.experience.add.<points|levels>.success.single` (amount, target) or
//!   `.multiple` (amount, number of targets); the result is the number of targets.
//! * `set <targets> <amount ≥ 0> [points|levels]`: points within the current level only (an
//!   amount at or above the points the level needs leaves that target untracked; when every
//!   target was skipped, `commands.experience.set.points.invalid`), levels as given; the
//!   tracked players are the accepted ones, and the result and the `.multiple` count are
//!   theirs, not all targets'.
//! * `query <target> points|levels`: `commands.experience.query.<points|levels>` (target,
//!   value), not broadcast; the result is the value (points: `floor(progress × needed)`).
//!
//! Feedback of `add` and `set` is broadcast to ops. The next player tick sends
//! `set_experience` (levels always force one).

use plank_brigadier::arguments::{get_integer, integer, integer_min};
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{EntityArgument, EntitySelector};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `ExperienceCommand.Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Points,
    Levels,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Points => "points",
            Self::Levels => "levels",
        }
    }
}

/// `<amount>` (its bounds) with its default form and the two type literals.
fn amount_node(
    registry: &mut CommandRegistry,
    bounds: plank_brigadier::arguments::IntegerArgumentType,
    run: fn(&Context, &mut Exec<'_>, Kind) -> CommandOutcome,
) -> Builder {
    argument("amount", bounds)
        .runs(registry, move |context, exec| {
            run(context, exec, Kind::Points)
        })
        .then(literal("points").runs(registry, move |context, exec| {
            run(context, exec, Kind::Points)
        }))
        .then(literal("levels").runs(registry, move |context, exec| {
            run(context, exec, Kind::Levels)
        }))
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let add = literal("add").then(
        argument("target", EntityArgument::players()).then(amount_node(registry, integer(), add)),
    );
    let set = literal("set").then(
        argument("target", EntityArgument::players()).then(amount_node(
            registry,
            integer_min(0),
            set,
        )),
    );
    let query = literal("query").then(
        argument("target", EntityArgument::player())
            .then(
                literal("points")
                    .runs(registry, |context, exec| query(context, exec, Kind::Points)),
            )
            .then(
                literal("levels")
                    .runs(registry, |context, exec| query(context, exec, Kind::Levels)),
            ),
    );
    let node = literal("experience")
        .requires(Requirement::Level(LEVEL))
        .then(add)
        .then(set)
        .then(query);
    let experience = registry.register(node);
    registry.register(
        literal("xp")
            .requires(Requirement::Level(LEVEL))
            .redirect(experience),
    );
}

fn targets(context: &Context, exec: &mut Exec<'_>) -> Result<Vec<PlayerView>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("target")?.clone();
    let source = exec.source().clone();
    selector.players(&source, &StateWorld::new(exec.state()))
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// The success message `commands.experience.<action>.<type>.success.single|multiple`:
/// the tracker's only changed player, or the number of changed players.
fn success(
    action: &str,
    kind: Kind,
    amount: i32,
    tracker: &ResponseTracker<PlayerView>,
) -> TextComponent {
    let key = format!("commands.experience.{action}.{}.success", kind.name());
    if let Some(only) = tracker.only_changed() {
        TextComponent::translatable_with(
            format!("{key}.single"),
            vec![
                TranslationArg::Int(amount),
                only.display_name.clone().into(),
            ],
        )
    } else {
        TextComponent::translatable_with(
            format!("{key}.multiple"),
            vec![
                TranslationArg::Int(amount),
                TranslationArg::Int(count(tracker.changed())),
            ],
        )
    }
}

/// `addExperience(source, targets, amount, type)`: every player is tracked with one.
fn add(context: &Context, exec: &mut Exec<'_>, kind: Kind) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let amount = get_integer(context, "amount")?;
    let mut tracker: ResponseTracker<PlayerView> = ResponseTracker::new();
    for target in &targets {
        let state = exec.state();
        if let Some(player) = state.players.get_mut(&target.connection) {
            let experience = &mut player.living_mut().experience;
            match kind {
                Kind::Points => experience.give_points(amount),
                Kind::Levels => experience.give_levels(amount),
            }
        }
        state.play_level_up(target.connection);
        tracker.track(target.clone(), 1);
    }
    exec.success(success("add", kind, amount, &tracker), true);
    Ok(tracker.total().into())
}

/// `setExperience(source, targets, amount, type)`: a player is tracked only when the
/// set was accepted (points at or above the level's need are rejected, levels always
/// accepted), so the result and the count are the accepted players.
fn set(context: &Context, exec: &mut Exec<'_>, kind: Kind) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let amount = get_integer(context, "amount")?;
    let mut tracker: ResponseTracker<PlayerView> = ResponseTracker::new();
    for target in &targets {
        let accepted = exec
            .state()
            .players
            .get_mut(&target.connection)
            .is_some_and(|player| {
                let experience = &mut player.living_mut().experience;
                match kind {
                    Kind::Points if amount >= experience.needed() => false,
                    Kind::Points => {
                        experience.set_points(amount);
                        true
                    }
                    Kind::Levels => {
                        experience.set_levels(amount);
                        true
                    }
                }
            });
        tracker.track_changed(target.clone(), accepted);
    }
    if tracker.changed() == 0 {
        return Err(command_error_key(
            "commands.experience.set.points.invalid",
            vec![],
        ));
    }
    exec.success(success("set", kind, amount, &tracker), true);
    Ok(tracker.total().into())
}

/// `queryExperience(source, target, type)`.
fn query(context: &Context, exec: &mut Exec<'_>, kind: Kind) -> CommandOutcome {
    let selector = context.argument::<EntitySelector>("target")?.clone();
    let source = exec.source().clone();
    let target = selector.player(&source, &StateWorld::new(exec.state()))?;
    let value = exec
        .state()
        .players
        .get(&target.connection)
        .map_or(0, |player| {
            let experience = &player.living().experience;
            match kind {
                Kind::Points => experience.points_in_level(),
                Kind::Levels => experience.level,
            }
        });
    exec.success(
        TextComponent::translatable_with(
            format!("commands.experience.query.{}", kind.name()),
            vec![target.display_name.into(), TranslationArg::Int(value)],
        ),
        false,
    );
    Ok(value.into())
}

#[cfg(test)]
mod tests {
    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{args, key, server};

    #[test]
    fn xp_command_points_levels() {
        let mut server = server();
        let xp = |server: &super::super::setblock::test_support::Server| {
            let e = &server.state.players[&1].living().experience;
            (e.level, e.points_in_level(), e.total)
        };
        server.run("experience add Alex 10");
        assert_eq!(xp(&server), (1, 3, 10));
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.experience.add.points.success.single"
        );
        assert_eq!(args(&chats[0]), ["10", "Alex"]);
        // Levels keep the progress (3/9 of level 1 is 4 of level 3's 13 points).
        server.run("xp add Alex 2 levels");
        assert_eq!(xp(&server), (3, 4, 10));
        assert_eq!(
            server.only_key(),
            "commands.experience.add.levels.success.single"
        );
        server.run("xp query Alex levels");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.experience.query.levels");
        assert_eq!(args(&chats[0]), ["Alex", "3"]);
        server.run("experience query Alex points");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["Alex", "4"]);
        // Points within the level only (level 3 needs 13).
        server.run("xp set Alex 13 points");
        assert_eq!(server.only_key(), "commands.experience.set.points.invalid");
        server.run("xp set Alex 12");
        assert_eq!(xp(&server), (3, 12, 10));
        assert_eq!(
            server.only_key(),
            "commands.experience.set.points.success.single"
        );
        server.run("xp set Alex 30 levels");
        assert_eq!(xp(&server).0, 30);
        assert_eq!(
            server.only_key(),
            "commands.experience.set.levels.success.single"
        );
        server.run("xp set Alex -1 levels");
        assert_eq!(server.only_key(), "argument.integer.low");
        // Negative points go down through the levels by their needs (the total only clamps at
        // 0), and below level 0 everything resets.
        server.run("xp add Alex -1000");
        assert_eq!((xp(&server).0, xp(&server).2), (19, 0));
        server.run("xp add Alex -10000");
        assert_eq!(xp(&server), (0, 0, 0));
        assert_eq!(server.chats().len(), 2);
        server.run("xp query Nobody points");
        assert_eq!(server.only_key(), "argument.entity.notfound.player");
    }

    /// `set points` tracks only the players it accepted: a player whose level needs
    /// fewer points than the amount is skipped, so the return and the message count
    /// count Bravo alone here, in both versions.
    #[test]
    fn set_points_counts_only_accepted_players() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                let stored = |server: &super::super::setblock::test_support::Server| {
                    server
                        .state
                        .scoreboard
                        .board
                        .score("result", "#res")
                        .map(|score| score.value)
                };
                server.run("scoreboard objectives add result dummy");
                // Bravo at level 5 needs 17 points; Alex at level 0 needs 7.
                server.run("xp set Bravo 5 levels");
                server.chats();
                server.run("execute store result score #res result run xp set @a 10 points");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.experience.set.points.success.single",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0]), ["10", "Bravo"], "{version}");
                assert_eq!(stored(&server), Some(1), "{version}");
                // Setting levels is accepted for every player; adding tracks every
                // player too, whatever the amount.
                server.run("execute store result score #res result run xp set @a 3 levels");
                assert_eq!(stored(&server), Some(2), "{version}");
                server.run("execute store result score #res result run xp add @a 0 points");
                assert_eq!(stored(&server), Some(2), "{version}");
            });
        }
    }
}
