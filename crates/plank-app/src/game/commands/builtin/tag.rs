//! `/tag <targets> add|remove <name>` and `/tag <targets> list` (level 2; vanilla
//! `TagCommand`): the scoreboard tags of players and entities, counted with a
//! `CommandResponseTracker` (the add/remove failures are errors when nothing changed).

use std::collections::BTreeSet;

use plank_brigadier::arguments::word;
use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;
use plank_types::text::{NamedColor, TextColor, TranslationArg};

use super::admin_common::{SnapshotWorld, suggestion_snapshot};
use super::list::format_list;
use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{EntityArgument, EntitySelector};
use crate::game::commands::level_change::{target_level, with_level};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let add = literal("add").then(argument("name", word()).runs(registry, |context, exec| {
        let name = context.argument::<String>("name")?.clone();
        change(context, exec, &name, true)
    }));
    let remove = literal("remove").then(
        argument("name", word())
            .suggests(
                |context: &plank_brigadier::CommandContext<
                    crate::game::commands::CommandSource,
                >,
                 mut builder| {
                    // `SharedSuggestionProvider.suggest(getTags(getEntities(targets)))` (26.4's
                    // server-only provider reads the suggested entities the same way).
                    if let Ok(selector) = context.argument::<EntitySelector>("targets")
                        && let Some(snapshot) = suggestion_snapshot()
                    {
                        let world = SnapshotWorld {
                            players: snapshot.player_views.clone(),
                            levels: snapshot.level_ids.clone(),
                        };
                        let source = context.source().clone();
                        if let Ok(targets) =
                            selector.targets(&source, &world, &snapshot.entity_views)
                        {
                            let mut tags = BTreeSet::new();
                            for target in &targets {
                                tags.extend(target_tags(target).into_iter().map(str::to_owned));
                            }
                            for tag in tags {
                                builder.suggest(tag);
                            }
                        }
                    }
                    Ok(builder.build())
                },
            )
            .runs(registry, |context, exec| {
                let name = context.argument::<String>("name")?.clone();
                change(context, exec, &name, false)
            }),
    );
    let list = literal("list").runs(registry, list_tags);
    let targets = argument("targets", EntityArgument::entities())
        .then(add)
        .then(remove)
        .then(list);
    registry.register(
        literal("tag")
            .requires(Requirement::Level(LEVEL))
            .then(targets),
    );
}

/// The tags of `target` as the selector saw it.
fn target_tags(target: &SelectorTarget) -> Vec<&str> {
    match target {
        SelectorTarget::Player(player) => player.tags.iter().map(String::as_str).collect(),
        SelectorTarget::Entity(entity) => entity.tags.iter().map(String::as_str).collect(),
    }
}

/// `TagCommand.addTag` / `removeTag`: the tracker counts the changes; nothing changing
/// is the failed error, the success names the only changed target or their count.
fn change(context: &Context, exec: &mut Exec<'_>, name: &str, add: bool) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    for target in &targets {
        let changed = with_level(exec, target_level(target), |exec| {
            mutate(exec.state(), target, name, add)
        });
        tracker.track(target.clone(), i32::from(changed));
    }
    if tracker.changed() == 0 {
        let key = if add {
            "commands.tag.add.failed"
        } else {
            "commands.tag.remove.failed"
        };
        return Err(command_error_key(key, Vec::new()));
    }
    let message = match tracker.only_changed() {
        Some(only) => TextComponent::translatable(
            if add {
                "commands.tag.add.success.single"
            } else {
                "commands.tag.remove.success.single"
            },
            vec![
                TextComponent::text(name.to_owned()),
                only.display_name().clone(),
            ],
        ),
        None => TextComponent::translatable_with(
            if add {
                "commands.tag.add.success.multiple"
            } else {
                "commands.tag.remove.success.multiple"
            },
            vec![
                TranslationArg::Component(TextComponent::text(name.to_owned())),
                TranslationArg::Int(i32::try_from(tracker.changed()).unwrap_or(i32::MAX)),
            ],
        ),
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// Applies one add/remove to one target in its own level. Whether it changed.
fn mutate(state: &mut ServerState, target: &SelectorTarget, name: &str, add: bool) -> bool {
    match target {
        SelectorTarget::Player(player) => {
            let Some(player) = state.players.get_mut(&player.connection) else {
                return false;
            };
            if add {
                // `Entity.addTag`: the 1024 cap of `MAX_ENTITY_TAG_COUNT` included.
                if player.tags().len() >= plank_game::entity::MAX_ENTITY_TAG_COUNT
                    || player.tags().contains(&name.to_owned())
                {
                    return false;
                }
                player.tags_mut().push(name.to_owned());
                true
            } else if let Some(at) = player.tags().iter().position(|t| t == name) {
                player.tags_mut().remove(at);
                true
            } else {
                false
            }
        }
        SelectorTarget::Entity(entity) => {
            let changed = match state.block_changes.context.entities.get_mut(entity.id) {
                Some(record) => {
                    if add {
                        record.base.add_tag(name)
                    } else {
                        record.base.remove_tag(name)
                    }
                }
                None => false,
            };
            if changed {
                state.refresh_store_records();
            }
            changed
        }
    }
}

/// The iteration order of a Java `HashSet<String>` built by inserting
/// `tags` in the given order: bins by the spread hash (`h ^ (h >>> 16)`
/// under the capacity mask), insertion order within a bin, growing from
/// capacity 16 at load factor 0.75 (a resize splits each bin into its
/// low/high halves in place, as Java 8 does). Duplicates insert nothing,
/// like `HashSet.add` on a present element.
fn java_hash_set_order(tags: &[String]) -> Vec<String> {
    fn spread(hash: u32) -> u32 {
        hash ^ (hash >> 16)
    }
    let mut capacity = 16usize;
    let mut bins: Vec<Vec<String>> = vec![Vec::new(); capacity];
    let mut size = 0usize;
    for tag in tags {
        if bins.iter().any(|bin| bin.contains(tag)) {
            continue;
        }
        let index = (spread(java_string_hash(tag)) as usize) & (capacity - 1);
        bins[index].push(tag.clone());
        size += 1;
        if size > capacity * 3 / 4 {
            let mut grown: Vec<Vec<String>> = vec![Vec::new(); capacity * 2];
            for (index, bin) in bins.into_iter().enumerate() {
                for tag in bin {
                    let spread = spread(java_string_hash(&tag)) as usize;
                    let target = if spread & capacity == 0 {
                        index
                    } else {
                        index + capacity
                    };
                    grown[target].push(tag);
                }
            }
            capacity *= 2;
            bins = grown;
        }
    }
    bins.into_iter().flatten().collect()
}

/// Java `String.hashCode` over UTF-16 code units.
fn java_string_hash(text: &str) -> u32 {
    let mut hash: u32 = 0;
    for unit in text.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    hash
}

/// `TagCommand.listTags`: the union of the targets' tags in Java `HashSet`
/// order (each target contributes its own set's order, as `addAll` walks
/// it), counted per target; the empty form follows the tracker's non-zero
/// dispatch like vanilla's.
fn list_tags(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    let mut insertion: Vec<String> = Vec::new();
    for target in &targets {
        let tags = target_tags(target);
        tracker.track(
            target.clone(),
            i32::try_from(tags.len()).unwrap_or(i32::MAX),
        );
        let owned: Vec<String> = tags.into_iter().map(str::to_owned).collect();
        for tag in java_hash_set_order(&owned) {
            if !insertion.contains(&tag) {
                insertion.push(tag);
            }
        }
    }
    let union: Vec<String> = java_hash_set_order(&insertion);
    let message = if union.is_empty() {
        match tracker.only_changed() {
            Some(only) => TextComponent::translatable(
                "commands.tag.list.single.empty",
                vec![only.display_name().clone()],
            ),
            None => TextComponent::translatable_with(
                "commands.tag.list.multiple.empty",
                vec![TranslationArg::Int(
                    i32::try_from(tracker.changed()).unwrap_or(i32::MAX),
                )],
            ),
        }
    } else {
        let list = format_list(
            union
                .iter()
                .map(|tag| {
                    TextComponent::text(tag.clone()).color(TextColor::Named(NamedColor::Green))
                })
                .collect(),
        );
        let total = TranslationArg::Int(i32::try_from(union.len()).unwrap_or(i32::MAX));
        let list = TranslationArg::Component(list);
        match tracker.only_changed() {
            Some(only) => TextComponent::translatable_with(
                "commands.tag.list.single.success",
                vec![
                    TranslationArg::Component(only.display_name().clone()),
                    total,
                    list,
                ],
            ),
            None => TextComponent::translatable_with(
                "commands.tag.list.multiple.success",
                vec![
                    TranslationArg::Int(i32::try_from(tracker.changed()).unwrap_or(i32::MAX)),
                    total,
                    list,
                ],
            ),
        }
    };
    exec.success(message, false);
    Ok(i32::try_from(union.len()).unwrap_or(i32::MAX).into())
}

/// `EntityArgument.getEntities` over the level's players and entities.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::SystemChat;

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{args, key, server};

    /// One player: add, duplicate failure, list, the `tag=` selector seeing it, remove,
    /// and the empty list — in both versions.
    #[test]
    fn add_list_remove_one_player() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("tag @s add hero");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.tag.add.success.single",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["hero", "Alex"], "{version}");

                server.run("tag @s add hero");
                assert_eq!(server.only_key(), "commands.tag.add.failed", "{version}");

                server.run("tag @s list");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.tag.list.single.success",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Alex", "1", "hero"], "{version}");

                // The selector sees the player's tag.
                server.run("tag @a[tag=hero] add sidekick");
                assert_eq!(
                    server.only_key(),
                    "commands.tag.add.success.single",
                    "{version}"
                );
                server.run("tag @s remove sidekick");
                assert_eq!(
                    server.only_key(),
                    "commands.tag.remove.success.single",
                    "{version}"
                );

                server.run("tag @s remove hero");
                assert_eq!(
                    server.only_key(),
                    "commands.tag.remove.success.single",
                    "{version}"
                );
                server.run("tag @s remove hero");
                assert_eq!(server.only_key(), "commands.tag.remove.failed", "{version}");

                server.run("tag @s list");
                let chats = server.chats();
                assert!(
                    key(&chats[0]).starts_with("commands.tag.list"),
                    "{version}: {chats:?}"
                );
                assert!(key(&chats[0]).contains("empty"), "{version}: {chats:?}");
            });
        }
    }

    /// The list comes from a Java `HashSet`: its order is the hash-bucket
    /// order, not sorted order. Tags inserted `zz` then `ab` list as
    /// `zz, ab` (sorted order would print `ab, zz`).
    #[test]
    fn list_uses_java_hash_order() {
        let mut server = server();
        server.run("tag @s add zz");
        server.run("tag @s add ab");
        server.chats();
        server.run("tag @s list");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.tag.list.single.success",
            "{chats:?}"
        );
        assert_eq!(args(&chats[0]), ["Alex", "2", "zz, ab"], "{chats:?}");
    }

    /// Several targets: the multiple forms count the changed ones, and a mixed remove
    /// names the one target that changed.
    #[test]
    fn several_targets() {
        let (mut server, _bravo) = two();
        server.run("tag @a add hero");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.tag.add.success.multiple");
        assert_eq!(args(&chats[0]), ["hero", "2"]);

        server.run("tag @a add hero");
        assert_eq!(server.only_key(), "commands.tag.add.failed");

        server.run("tag @a list");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.tag.list.multiple.success");
        assert_eq!(args(&chats[0]), ["2", "1", "hero"]);

        // Only Alex loses the tag: the single form names him.
        server.run("tag Alex remove hero");
        assert_eq!(server.only_key(), "commands.tag.remove.success.single");
        server.run("tag @a remove hero");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.tag.remove.success.single");
        assert_eq!(args(&chats[0]), ["hero", "Bravo"]);
    }

    /// A stored entity (a cow) carries tags too.
    #[test]
    fn a_mob_has_tags() {
        let mut server = server();
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("tag @e[type=minecraft:cow,limit=1] add farmer");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.tag.add.success.single");
        assert_eq!(args(&chats[0]), ["farmer", "Cow"]);
        server.run("tag @e[type=minecraft:cow,limit=1] list");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.tag.list.single.success");
        assert_eq!(args(&chats[0]), ["Cow", "1", "farmer"]);
        server.run("tag @e[type=minecraft:cow,limit=1] remove farmer");
        assert_eq!(server.only_key(), "commands.tag.remove.success.single");
    }

    /// The official cap: an entity holds at most 1024 tags (`Entity.MAX_ENTITY_TAG_COUNT`),
    /// and adding past it fails like a duplicate.
    #[test]
    fn the_tag_cap_is_1024() {
        let mut server = server();
        for i in 0..1024 {
            server.run(&format!("tag @s add t{i}"));
            server.chats();
        }
        server.run("tag @s add one_more");
        assert_eq!(server.only_key(), "commands.tag.add.failed");
        // Removing one makes room again.
        server.run("tag @s remove t0");
        assert_eq!(server.only_key(), "commands.tag.remove.success.single");
        server.run("tag @s add one_more");
        assert_eq!(server.only_key(), "commands.tag.add.success.single");
    }

    /// Without level 2 the command is not in the tree: a level-0 player gets the unknown
    /// command answer.
    #[test]
    fn level_zero_has_no_tag_command() {
        let (mut server, bravo) = two();
        server.state.player_command(2, "tag @s add hero");
        let chats = decoded::<SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
