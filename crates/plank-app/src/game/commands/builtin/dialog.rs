//! `/dialog show <targets> <dialog>` and `/dialog clear <targets>`
//! (level 2; vanilla `DialogCommand`): shows a registered or inline dialog
//! to players, or clears the one they have open. Both count their targets
//! with a `CommandResponseTracker` and broadcast the feedback to operators.

use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::{ClearDialog, DialogHolder, ShowDialog};
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::commands::arguments::world::{CommandWorld, PlayerView};
use crate::game::commands::arguments::{
    DialogArgument, DialogValue, EntityArgument, EntitySelector,
};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let show = literal("show").then(argument("targets", EntityArgument::players()).then(
        argument("dialog", DialogArgument).runs(registry, |context, exec| {
            let targets = targets(context, exec)?;
            let dialog = context.argument::<DialogValue>("dialog")?.clone();
            let holder = holder(&dialog)?;
            let mut tracker: ResponseTracker<PlayerView> = ResponseTracker::new();
            let state = exec.state();
            for target in &targets {
                if let Some(player) = state.players.get_mut(&target.connection) {
                    player.send(&ShowDialog {
                        dialog: holder.clone(),
                    });
                }
                tracker.track(target.clone(), 1);
            }
            feedback(exec, &tracker, "commands.dialog.show");
            Ok(tracker.total().into())
        }),
    ));
    let clear = literal("clear").then(argument("targets", EntityArgument::players()).runs(
        registry,
        |context, exec| {
            let targets = targets(context, exec)?;
            let mut tracker: ResponseTracker<PlayerView> = ResponseTracker::new();
            let state = exec.state();
            for target in &targets {
                if let Some(player) = state.players.get_mut(&target.connection) {
                    player.send(&ClearDialog);
                }
                tracker.track(target.clone(), 1);
            }
            feedback(exec, &tracker, "commands.dialog.clear");
            Ok(tracker.total().into())
        },
    ));
    registry.register(
        literal("dialog")
            .requires(Requirement::Level(LEVEL))
            .then(show)
            .then(clear),
    );
}

/// `EntityArgument.getPlayers` over the levels' players.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<PlayerView>, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    selector.players(&source, &StateWorld::new(exec.state()))
}

/// The holder a parsed dialog argument shows: a registry index (the synced
/// `minecraft:dialog` order of the running version) or the inline NBT.
fn holder(dialog: &DialogValue) -> Result<DialogHolder, plank_brigadier::CommandSyntaxError> {
    match dialog {
        DialogValue::Reference(id) => {
            let entries = crate::game::commands::arguments::registry_entries("minecraft:dialog")
                .unwrap_or_default();
            let index = entries
                .iter()
                .position(|entry| *entry == id.as_str())
                .unwrap_or(0);
            if entries
                .get(index)
                .is_some_and(|entry| *entry == id.as_str())
            {
                Ok(DialogHolder::Reference(
                    u32::try_from(index).unwrap_or(u32::MAX),
                ))
            } else {
                Err(command_error_key_with(
                    "argument.resource_or_id.no_such_element",
                    vec![
                        TranslationArg::Component(TextComponent::text(id.to_string())),
                        TranslationArg::Component(TextComponent::text(
                            "minecraft:dialog".to_owned(),
                        )),
                    ],
                ))
            }
        }
        DialogValue::Inline(tag) => Ok(DialogHolder::Direct(tag.clone())),
    }
}

/// The `CommandResponseTracker` feedback of the show and clear commands.
fn feedback(exec: &mut Exec<'_>, tracker: &ResponseTracker<PlayerView>, prefix: &str) {
    let message = match tracker.only() {
        Some(only) => TextComponent::translatable_with(
            format!("{prefix}.single"),
            vec![TranslationArg::Component(only.display_name.clone())],
        ),
        None => TextComponent::translatable_with(
            format!("{prefix}.multiple"),
            vec![TranslationArg::Int(tracker.total())],
        ),
    };
    exec.success(message, true);
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::{ClearDialog, DialogHolder, ShowDialog, SystemChat};

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{args, key, server};

    /// Showing a registered dialog sends its holder and the single feedback,
    /// in both versions (the dialog registry is the same three in each).
    #[test]
    fn show_reference_and_clear() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("dialog show @s minecraft:custom_options");
                let shown = decoded::<ShowDialog>(&server.alex);
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(key(&chats[0]), "commands.dialog.show.single", "{version}");
                assert_eq!(args(&chats[0]), ["Alex"], "{version}");
                assert_eq!(shown.len(), 1, "{version}: {shown:?}");
                assert_eq!(
                    shown[0].dialog,
                    DialogHolder::Reference(0),
                    "{version}: custom_options is the first dialog"
                );

                server.run("dialog clear @s");
                let cleared = decoded::<ClearDialog>(&server.alex);
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.dialog.clear.single", "{version}");
                assert_eq!(cleared.len(), 1, "{version}");

                // An inline dialog goes out direct.
                server.run("dialog show @s {type:\"minecraft:notice\",title:{text:\"Hi\"}}");
                let shown = decoded::<ShowDialog>(&server.alex);
                server.chats();
                assert_eq!(shown.len(), 1, "{version}: {shown:?}");
                assert!(
                    matches!(&shown[0].dialog, DialogHolder::Direct(tag) if matches!(tag, plank_nbt::Tag::Compound(c) if c.string("type") == Some("minecraft:notice"))),
                    "{version}: {shown:?}"
                );

                // Unknown ids and unparseable inline dialogs fail at the argument.
                server.run("dialog show @s minecraft:no_such_dialog");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "argument.resource_or_id.no_such_element",
                    "{version}"
                );
                assert_eq!(
                    args(&chats[0]),
                    ["minecraft:no_such_dialog", "minecraft:dialog"],
                    "{version}"
                );
                server.run("dialog show @s {type:\"minecraft:no_such_type\"}");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "argument.resource_or_id.failed_to_parse",
                    "{version}"
                );

                // No matching player.
                server.run("dialog show Nobody minecraft:custom_options");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "argument.entity.notfound.player",
                    "{version}"
                );
            });
        }
    }

    /// An inline dialog runs the full dialog codec validation at parse time:
    /// a missing title, a missing `no` button and an out-of-range width are
    /// refused with the codec's message and nothing is sent — in both
    /// versions (the dialog types are the same in each).
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one measured case per codec message, in a table"
    )]
    fn inline_dialogs_are_validated() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                for (command, message) in [
                    (
                        "dialog show @s {type:\"minecraft:notice\"}",
                        "No key title in MapLike[{type:\"minecraft:notice\"}]",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:confirmation\",title:\"T\",yes:{label:\"Y\"}}",
                        "No key no in MapLike[{title:\"T\",type:\"minecraft:confirmation\",yes:{label:\"Y\"}}]",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",action:{label:\"OK\",width:5000}}",
                        "Value must be within range [1;1024]: 5000",
                    ),
                    // The component codec: either(either(string, list), map).
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:5}",
                        "Failed to parse either. First: Failed to parse either. First: Not a string; Second: Not a list: 5; Second: Not a map: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:{foo:\"bar\"}}",
                        "Failed to parse either. First: Failed to parse either. First: Not a string; Second: Not a list: {foo:\"bar\"}; Second: No matching codec found",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:{text:\"T\",extra:5}}",
                        "Not a list: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:{score:{objective:\"o\"}}}",
                        "Failed to parse either. First: Failed to parse either. First: Not a string; Second: Not a list: {score:{objective:\"o\"}}; Second: No matching codec found",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",external_title:5}",
                        "Failed to parse either. First: Failed to parse either. First: Not a string; Second: Not a list: 5; Second: Not a map: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",after_action:\"bogus\"}",
                        "Unknown element name:bogus",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",after_action:5}",
                        "Not a string",
                    ),
                    // Bodies: either a list of entries or one entry.
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",body:5}",
                        "Failed to parse either. First: Not a list: 5; Second: Not a map: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",body:[5]}",
                        "Not a map: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",body:[{type:\"minecraft:item\",item:\"minecraft:nope\"}]}",
                        "Failed to parse either. First: Not a map: \"minecraft:nope\"; Second: Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: minecraft:nope",
                    ),
                    // Inputs and their controls.
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:5}",
                        "Not a list: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[5]}",
                        "Not a map: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{type:\"minecraft:boolean\",label:\"L\"}]}",
                        "No key key in MapLike[{label:\"L\",type:\"minecraft:boolean\"}]",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"bad name\",type:\"minecraft:boolean\",label:\"L\"}]}",
                        "bad name is not a valid input name",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:bogus\"}]}",
                        "Unknown registry key in ResourceKey[minecraft:root / minecraft:input_control_type]: minecraft:bogus",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:boolean\"}]}",
                        "No key label in MapLike[{key:\"k\",type:\"minecraft:boolean\"}]",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:text\",label:\"L\",max_length:0}]}",
                        "Value must be positive: 0",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:number_range\",label:\"L\",start:0,end:1,step:0}]}",
                        "Value must be positive: 0.0",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:number_range\",label:\"L\",start:\"x\",end:1}]}",
                        "Not a number",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:single_option\",label:\"L\",options:[]}]}",
                        "List must have contents",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:notice\",title:\"T\",inputs:[{key:\"k\",type:\"minecraft:single_option\",label:\"L\",options:[{display:\"D\"}]}]}",
                        "Failed to parse either. First: No key id in MapLike[{display:\"D\"}]; Second: Not a string; List must have contents",
                    ),
                    // Buttons, lists and the positive int ranges.
                    (
                        "dialog show @s {type:\"minecraft:confirmation\",title:\"T\",yes:5,no:{label:\"N\"}}",
                        "Not a map: 5",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:dialog_list\",title:\"T\",dialogs:[\"minecraft:nope\"]}",
                        "Failed to get element minecraft:nope from registry minecraft:dialog",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:server_links\",title:\"T\",columns:0}",
                        "Value must be positive: 0",
                    ),
                    (
                        "dialog show @s {type:\"minecraft:multi_action\",title:\"T\",actions:[]}",
                        "List must have contents",
                    ),
                ] {
                    server.run(command);
                    let shown = decoded::<ShowDialog>(&server.alex);
                    assert!(shown.is_empty(), "{version}: {command}: {shown:?}");
                    let chats = server.chats();
                    assert_eq!(chats.len(), 1, "{version}: {command}: {chats:?}");
                    assert_eq!(
                        key(&chats[0]),
                        "argument.resource_or_id.failed_to_parse",
                        "{version}: {command}"
                    );
                    assert_eq!(args(&chats[0]), [message], "{version}: {command}");
                }
                // A complete inline dialog still goes out.
                server.run(
                    "dialog show @s {type:\"minecraft:notice\",title:\"T\",action:{label:\"OK\"}}",
                );
                let shown = decoded::<ShowDialog>(&server.alex);
                assert_eq!(shown.len(), 1, "{version}: {shown:?}");
            });
        }
    }

    /// Several targets use the multiple forms and count them.
    #[test]
    fn several_targets() {
        let (mut server, bravo) = two();
        server.run("dialog show @a minecraft:server_links");
        let shown_alex = decoded::<ShowDialog>(&server.alex);
        let shown_bravo = decoded::<ShowDialog>(&bravo);
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0]), "commands.dialog.show.multiple");
        assert_eq!(args(&chats[0]), ["2"]);
        assert_eq!(shown_bravo.len(), 1);
        assert_eq!(shown_alex[0].dialog, DialogHolder::Reference(2));
        server.run("dialog clear @a");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.dialog.clear.multiple");
        assert_eq!(args(&chats[0]), ["2"]);
    }

    /// Without level 2 the command is not in the tree.
    #[test]
    fn level_zero_has_no_dialog_command() {
        let (mut server, bravo) = two();
        server.state.player_command(2, "dialog clear @s");
        let chats = decoded::<SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
