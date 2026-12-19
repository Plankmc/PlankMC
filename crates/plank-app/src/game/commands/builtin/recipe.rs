//! `/recipe (give|take) <targets> (<recipe>|*)` (level 2; vanilla `RecipeCommand`, D30).
//!
//! `<recipe>` is a `resource_key` of `minecraft:recipe` in 26.3 (an unknown or special
//! recipe fails at execution with `recipe.notFound`) and a checked `resource` in 26.4 (an
//! unknown id fails while parsing with `argument.resource.not_found`; a special recipe
//! fails at execution with the same key). `*` means every learnable recipe in registry
//! order. Each target
//! learns (or forgets) the recipes it does not know (or knows) and receives one
//! `recipe_book_add` (or `recipe_book_remove`). The value counted per player is the number of
//! **display entries** sent (`/recipe give @s *` on a fresh player counts 1746).
//!
//! Vanilla's response tracker reports, broadcast to ops: `commands.recipe.give.success.single`
//! (total, player) when exactly one player changed, else `.multiple` (total, number of such
//! players); when nothing changed the command fails with `commands.recipe.give.failed` (and
//! the `take` counterparts). The result is the total.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::recipe::{RecipeIdx, manager};
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common::players;
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{EntityArgument, ResourceKeyArgument, ResourceRef};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::recipes;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// Give or take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Give,
    Take,
}

impl Action {
    const fn name(self) -> &'static str {
        match self {
            Self::Give => "give",
            Self::Take => "take",
        }
    }
}

fn recipe_id() -> plank_types::Identifier {
    plank_types::Identifier::minecraft("recipe")
        .unwrap_or_else(|_| unreachable!("a valid registry id"))
}

/// The recipe getter: 26.3's `ResourceKeyArgument.getRecipe` (a learnable recipe, else
/// `recipe.notFound`) and 26.4's `ResourceArgument.getLearnableRecipe` (an unknown id
/// never reaches it, the parse refused it; a special recipe gets
/// `argument.resource.not_found` with the id and the registry).
fn recipe_argument(context: &Context) -> Result<RecipeIdx, CommandSyntaxError> {
    let key = context.argument::<ResourceRef>("recipe")?;
    let learnable = manager()
        .by_id(key.id.as_str())
        .filter(|&r| manager().get(r).is_some_and(|r| !r.is_special()));
    match learnable {
        Some(recipe) => Ok(recipe),
        None if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) => {
            Err(command_error_key(
                "argument.resource.not_found",
                vec![
                    TextComponent::text(key.id.as_str()),
                    TextComponent::text("minecraft:recipe"),
                ],
            ))
        }
        None => Err(command_error_key(
            "recipe.notFound",
            vec![TextComponent::text(key.id.as_str())],
        )),
    }
}

fn branch(registry: &mut CommandRegistry, action: Action) -> Builder {
    // 26.3 registers the recipe key with the learnable filter and no custom provider, so
    // the node is announced without one; 26.4 registers `SUGGEST_LEARNABLE_RECIPE`
    // (`SuggestionProviders.serverOnly`), announced as `ask_server`. The suggested ids
    // are the learnable recipes either way.
    let mut one = argument(
        "recipe",
        ResourceKeyArgument::new(recipe_id())
            .learnable_recipes()
            .resource_in_26_4(),
    );
    if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
        one = one.suggests(|_, mut builder| {
            for recipe in manager().learnable() {
                if let Some(entry) = manager().get(*recipe) {
                    builder.suggest(entry.id.clone());
                }
            }
            Ok(builder.build())
        });
    }
    let one = one.runs(registry, move |context, exec| {
        let targets = players(context, exec, "targets")?;
        let recipe = recipe_argument(context)?;
        run(exec, &targets, &[recipe], action)
    });
    let all = literal("*").runs(registry, move |context, exec| {
        let targets = players(context, exec, "targets")?;
        run(exec, &targets, manager().learnable(), action)
    });
    literal(action.name()).then(
        argument("targets", EntityArgument::players())
            .then(one)
            .then(all),
    )
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let give = branch(registry, Action::Give);
    let take = branch(registry, Action::Take);
    let node = literal("recipe")
        .requires(Requirement::Level(LEVEL))
        .then(give)
        .then(take);
    registry.register(node);
}

/// `giveRecipes` / `takeRecipes`.
fn run(
    exec: &mut Exec<'_>,
    targets: &[PlayerView],
    list: &[RecipeIdx],
    action: Action,
) -> CommandOutcome {
    let announce = exec
        .state_ref()
        .game_rules()
        .get_bool("show_advancement_messages");
    let mut results = Vec::with_capacity(targets.len());
    for target in targets {
        let value = match exec.state().players.get_mut(&target.connection) {
            Some(player) => match action {
                Action::Give => recipes::award(player, list, announce),
                Action::Take => recipes::take(player, list),
            },
            None => 0,
        };
        results.push((target, i32::try_from(value).unwrap_or(i32::MAX)));
    }
    let message = report(&results, action)?;
    exec.success(message, true);
    Ok(results.iter().map(|(_, v)| *v).sum::<i32>().into())
}

/// The response tracker: the success message, or the failure when nothing changed.
fn report(
    results: &[(&PlayerView, i32)],
    action: Action,
) -> Result<TextComponent, CommandSyntaxError> {
    let total: i32 = results.iter().map(|(_, v)| *v).sum();
    let name = action.name();
    if total == 0 {
        return Err(command_error_key(
            match action {
                Action::Give => "commands.recipe.give.failed",
                Action::Take => "commands.recipe.take.failed",
            },
            vec![],
        ));
    }
    let changed: Vec<&PlayerView> = results
        .iter()
        .filter(|(_, v)| *v != 0)
        .map(|(p, _)| *p)
        .collect();
    Ok(match changed.as_slice() {
        [only] => TextComponent::translatable_with(
            format!("commands.recipe.{name}.success.single"),
            vec![
                TranslationArg::Int(total),
                TranslationArg::Component(only.display_name.clone()),
            ],
        ),
        _ => TextComponent::translatable_with(
            format!("commands.recipe.{name}.success.multiple"),
            vec![
                TranslationArg::Int(total),
                TranslationArg::Int(i32::try_from(changed.len()).unwrap_or(i32::MAX)),
            ],
        ),
    })
}

#[cfg(test)]
mod tests {
    use plank_game::recipe::manager;

    use super::super::setblock::test_support::{args, key, server};

    #[test]
    fn give_and_take_count_display_entries() {
        let mut server = server();
        server.run("recipe give Alex minecraft:stick");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.recipe.give.success.single");
        assert_eq!(args(&chats[0]), ["1", "Alex"]);
        // Already known: nothing to give.
        server.run("recipe give Alex stick");
        assert_eq!(server.only_key(), "commands.recipe.give.failed");
        server.run("recipe give Alex *");
        let chats = server.chats();
        // Everything but the stick (and the crafting table of the first tick).
        let known = 1 + 1;
        let expected = manager().displays().len() - known;
        assert_eq!(args(&chats[0])[0], expected.to_string());
        server.run("recipe take Alex *");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.recipe.take.success.single");
        assert_eq!(args(&chats[0])[0], manager().displays().len().to_string());
        server.run("recipe give Alex minecraft:repair_item");
        assert_eq!(server.only_key(), "recipe.notFound");
        server.run("recipe give Alex minecraft:nope");
        assert_eq!(server.only_key(), "recipe.notFound");
    }

    /// 26.3's key argument accepts any id and its getter answers `recipe.notFound` for an
    /// unknown or a special recipe; 26.4's resource argument refuses an unknown id while
    /// parsing with `argument.resource.not_found`, and its learnable getter refuses a
    /// special recipe at execution with the same key and arguments.
    #[test]
    fn recipe_errors_follow_the_version() {
        {
            let mut server = server();
            for id in ["minecraft:nope", "minecraft:repair_item"] {
                server.run(&format!("recipe give Alex {id}"));
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "recipe.notFound", "{id} in 26.3");
                assert_eq!(args(&chats[0]), [id], "{id} in 26.3");
            }
            server.run("recipe give Alex minecraft:stick");
            assert_eq!(server.only_key(), "commands.recipe.give.success.single");
        }

        let mut server = server();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            for id in ["minecraft:nope", "minecraft:repair_item"] {
                server.run(&format!("recipe give Alex {id}"));
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "argument.resource.not_found",
                    "{id} in 26.4"
                );
                assert_eq!(args(&chats[0]), [id, "minecraft:recipe"], "{id} in 26.4");
            }
            server.run("recipe give Alex minecraft:stick");
            assert_eq!(
                server.only_key(),
                "commands.recipe.give.success.single",
                "a learnable recipe in 26.4"
            );
        });
    }
}
