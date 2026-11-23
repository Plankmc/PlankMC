//! `/experience` and its alias `/xp` (level 2; vanilla `ExperienceCommand`, M10 design D15,
//! D43): add, set and query points and levels.
//!
//! * `add <targets> <amount> [points|levels]` (points by default): `giveExperiencePoints` or
//!   `giveExperienceLevels` for every target (a level-up sound plays at once);
//!   `commands.experience.add.<points|levels>.success.single` (amount, target) or `.multiple`
//!   (amount, number of targets); the result is the number of targets.
//! * `set <targets> <amount ≥ 0> [points|levels]`: points within the current level only (an
//!   amount at or above the points the level needs skips that target; when every target was
//!   skipped, `commands.experience.set.points.invalid`), levels as given;
//!   `commands.experience.set.<…>.success.single` / `.multiple`.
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

/// The success message `commands.experience.<action>.<type>.success.single|multiple`.
fn success(action: &str, kind: Kind, amount: i32, targets: &[PlayerView]) -> TextComponent {
    let key = format!("commands.experience.{action}.{}.success", kind.name());
    match targets {
        [only] => TextComponent::translatable_with(
            format!("{key}.single"),
            vec![
                TranslationArg::Int(amount),
                only.display_name.clone().into(),
            ],
        ),
        _ => TextComponent::translatable_with(
            format!("{key}.multiple"),
            vec![
                TranslationArg::Int(amount),
                TranslationArg::Int(count(targets.len())),
            ],
        ),
    }
}

/// `addExperience(source, targets, amount, type)`.
fn add(context: &Context, exec: &mut Exec<'_>, kind: Kind) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let amount = get_integer(context, "amount")?;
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
    }
    exec.success(success("add", kind, amount, &targets), true);
    Ok(count(targets.len()).into())
}

/// `setExperience(source, targets, amount, type)`.
fn set(context: &Context, exec: &mut Exec<'_>, kind: Kind) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let amount = get_integer(context, "amount")?;
    let mut done = 0;
    for target in &targets {
        let Some(player) = exec.state().players.get_mut(&target.connection) else {
            continue;
        };
        let experience = &mut player.living_mut().experience;
        match kind {
            Kind::Points if amount >= experience.needed() => continue,
            Kind::Points => experience.set_points(amount),
            Kind::Levels => experience.set_levels(amount),
        }
        done += 1;
    }
    if done == 0 {
        return Err(command_error_key(
            "commands.experience.set.points.invalid",
            vec![],
        ));
    }
    exec.success(success("set", kind, amount, &targets), true);
    Ok(count(targets.len()).into())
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
}
