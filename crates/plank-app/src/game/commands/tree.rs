//! The clientbound `commands` packet, cached per op level (M6 D5).
//!
//! Vanilla builds a filtered copy of the dispatcher tree per player (`Commands.sendCommands`
//! with `fillUsableCommands`) and numbers it breadth-first (`ClientboundCommandsPacket
//! .enumerateNodes`). Every requirement Plank registers is a permission level, so the copy only
//! depends on the op level: it is built and encoded once per level 0-4.
//!
//! Faithful details:
//!
//! * the copy keeps only children the source can use, in insertion order; a redirect is
//!   remapped to the copy of its target if that target was converted *earlier* in the fill
//!   order, otherwise the copy loses it (vanilla's `converted.get(...)` returning null);
//! * numbering is BFS from the root: a node gets the next id when first dequeued, then its
//!   children and its redirect target are enqueued; nodes are keyed by Brigadier's structural
//!   equality, so a node equal to an already numbered one reuses that id;
//! * flags: executable (has a command), redirect, custom suggestions (argument nodes with a
//!   provider are announced by the provider's name if it was registered with
//!   [`named_provider`], vanilla's `SuggestionProviders.register` wrappers such as
//!   `minecraft:summonable_entities`, otherwise as `minecraft:ask_server`, the id vanilla uses
//!   for every unnamed provider; a `dimension` argument without a provider is announced as
//!   `minecraft:ask_server` too, as Paper does), restricted (the requirement fails at level 0).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use plank_brigadier::{
    CommandContext, CommandSyntaxError, CommandTree, NodeId, NodeKind, SuggestionProvider,
    Suggestions, SuggestionsBuilder,
};
use plank_ports::LevelId;
use plank_protocol::encode_packet;
use plank_protocol::packets::play::command::{
    ArgumentParser, CommandNode, CommandNodeKind, Commands, Suggestions as WireSuggestions,
};
use plank_protocol::types::VarInt;
use plank_types::{Identifier, Vec3};
use tracing::warn;

use super::{CommandSource, Dispatcher, MAX_PERMISSION_LEVEL, PermissionSet, Sender};

/// The suggestion provider id the client answers by asking the server.
pub const ASK_SERVER: &str = "ask_server";

/// The named suggestion providers, in registration order (vanilla `SuggestionProviders`'
/// registered wrappers). A name is registered once for the life of the process, so every
/// dispatcher built afterwards shares the same provider and the packet can recognise it.
static NAMED_PROVIDERS: Mutex<Vec<(Identifier, SuggestionProvider<CommandSource>)>> =
    Mutex::new(Vec::new());

/// `SuggestionProviders.register`: the provider announced on the wire as `name` (a
/// `minecraft:` id the client knows, such as `summonable_entities`) instead of
/// `minecraft:ask_server`. The first registration of a name wins; later calls return it.
/// The server still answers suggestion requests for the node with the provider.
pub fn named_provider(
    name: &str,
    provider: impl Fn(
        &CommandContext<CommandSource>,
        SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError>
    + Send
    + Sync
    + 'static,
) -> SuggestionProvider<CommandSource> {
    let mut named = NAMED_PROVIDERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Ok(id) = Identifier::minecraft(name) else {
        warn!("invalid suggestion provider name `{name}`; it is announced as ask_server");
        return Arc::new(provider);
    };
    if let Some((_, existing)) = named.iter().find(|(n, _)| *n == id) {
        return Arc::clone(existing);
    }
    let shared: SuggestionProvider<CommandSource> = Arc::new(provider);
    named.push((id, Arc::clone(&shared)));
    shared
}

/// `SuggestionProviders.getName`: the registered name of `provider`, or
/// `minecraft:ask_server`.
fn provider_name(provider: &SuggestionProvider<CommandSource>) -> Option<Identifier> {
    let named = NAMED_PROVIDERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    named
        .iter()
        .find(|(_, p)| Arc::ptr_eq(p, provider))
        .map(|(id, _)| id.clone())
        .or_else(|| Identifier::minecraft(ASK_SERVER).ok())
}

/// The encoded `commands` packet for each op level.
#[derive(Debug, Clone, Default)]
pub struct TreeCache {
    packets: Vec<Bytes>,
}

impl TreeCache {
    /// Encodes the tree of `dispatcher` for levels 0-4.
    pub fn build(dispatcher: &Dispatcher) -> Self {
        let packets = (0..=MAX_PERMISSION_LEVEL)
            .map(
                |level| match encode_packet(&commands_packet(dispatcher, level)) {
                    Ok(bytes) => Bytes::from(bytes),
                    Err(e) => {
                        warn!("failed to encode the command tree for level {level}: {e}");
                        Bytes::new()
                    }
                },
            )
            .collect();
        Self { packets }
    }

    /// The packet for `level` (clamped to 4); empty if never built.
    pub fn packet(&self, level: u8) -> Bytes {
        let index = usize::from(level.min(MAX_PERMISSION_LEVEL));
        self.packets.get(index).cloned().unwrap_or_default()
    }
}

/// A source with only a permission level, used to evaluate requirements.
fn level_source(level: u8) -> CommandSource {
    let mut source = CommandSource::console(LevelId::OVERWORLD, Vec3::new(0.0, 0.0, 0.0));
    source.sender = Sender::Null;
    source.permissions = PermissionSet::level_based(level);
    source
}

/// The `commands` packet a player with op level `level` receives.
pub fn commands_packet(dispatcher: &Dispatcher, level: u8) -> Commands {
    let tree = dispatcher.tree();
    let source = level_source(level);
    let mut copy: CommandTree<CommandSource> = CommandTree::new();
    let mut converted: HashMap<NodeId, NodeId> = HashMap::new();
    let copy_root = copy.root();
    converted.insert(tree.root(), copy_root);
    fill_usable(
        tree,
        tree.root(),
        &mut copy,
        copy_root,
        &source,
        &mut converted,
    );
    encode_tree(&copy)
}

/// `Commands.fillUsableCommands`.
fn fill_usable(
    original_tree: &CommandTree<CommandSource>,
    source_node: NodeId,
    copied_tree: &mut CommandTree<CommandSource>,
    copy_parent: NodeId,
    viewer: &CommandSource,
    already_copied: &mut HashMap<NodeId, NodeId>,
) {
    for &child_id in original_tree.node(source_node).children() {
        let child_node = original_tree.node(child_id);
        if !child_node.can_use(viewer) || !sendable(child_node) {
            continue;
        }
        let Some(mut draft) = original_tree.create_builder(child_id) else {
            continue;
        };
        if let Some(redirect_source) = draft.redirect_target() {
            let forward_modifier = draft.redirect_modifier().cloned();
            let fork_forwarding = draft.is_fork();
            draft = draft.forward(
                already_copied.get(&redirect_source).copied(),
                forward_modifier,
                fork_forwarding,
            );
        }
        let copied_node = copied_tree.build(draft);
        already_copied.insert(child_id, copied_node);
        // The copy has at most one child per name, so this never merges.
        let _ = copied_tree.add_child(copy_parent, copied_node);
        if !child_node.children().is_empty() {
            fill_usable(
                original_tree,
                child_id,
                copied_tree,
                copied_node,
                viewer,
                already_copied,
            );
        }
    }
}

/// Whether a node can be described in the packet: argument types need a wire form known to
/// the `minecraft:command_argument_type` registry.
fn sendable(node: &plank_brigadier::CommandNode<CommandSource>) -> bool {
    match node.argument_type() {
        None => true,
        Some(argument_type) => {
            let known = argument_type
                .wire()
                .is_some_and(|wire| parser_id(&wire.parser).is_some());
            if !known {
                warn!(
                    "command argument `{}` has no network form; it is not sent to clients",
                    node.name()
                );
            }
            known
        }
    }
}

/// The network id of an argument parser.
fn parser_id(name: &str) -> Option<i32> {
    plank_data::registry::static_registry("minecraft:command_argument_type")?
        .id_of(name)
        .and_then(|id| i32::try_from(id).ok())
}

/// `ClientboundCommandsPacket`: BFS numbering with structural dedup, then one entry per id.
fn encode_tree(copy: &CommandTree<CommandSource>) -> Commands {
    // Numbered nodes in id order, and the id of every node seen.
    let mut order: Vec<NodeId> = Vec::new();
    let mut ids: HashMap<NodeId, i32> = HashMap::new();
    // Numbered nodes grouped by name, to find structurally equal ones quickly.
    let mut by_name: HashMap<&str, Vec<NodeId>> = HashMap::new();
    let mut queue: VecDeque<NodeId> = VecDeque::from([copy.root()]);
    while let Some(id) = queue.pop_front() {
        if ids.contains_key(&id) {
            continue;
        }
        let node = copy.node(id);
        let equal = by_name
            .get(node.name())
            .and_then(|candidates| candidates.iter().find(|&&c| copy.nodes_equal(c, id)))
            .copied();
        if let Some(existing) = equal {
            let existing_id = ids[&existing];
            ids.insert(id, existing_id);
            continue;
        }
        let next = i32::try_from(order.len()).unwrap_or(i32::MAX);
        ids.insert(id, next);
        order.push(id);
        by_name.entry(node.name()).or_default().push(id);
        queue.extend(node.children().iter().copied());
        if let Some(redirect) = node.redirect() {
            queue.push_back(redirect);
        }
    }

    let nodes = order
        .iter()
        .map(|&id| {
            let node = copy.node(id);
            let kind = match node.kind() {
                NodeKind::Root => CommandNodeKind::Root,
                NodeKind::Literal(literal) => CommandNodeKind::Literal {
                    name: literal.literal().to_owned(),
                },
                NodeKind::Argument(argument) => {
                    let wire = argument.argument_type().wire();
                    // Paper (`serverSideDimensionSuggestions`, on by default) has the server
                    // suggest the loaded dimensions: the node is announced as ask_server.
                    let dimension = wire
                        .as_ref()
                        .is_some_and(|wire| wire.parser == "minecraft:dimension");
                    let parser = wire.map_or_else(
                        || ArgumentParser::plain(0),
                        |wire| ArgumentParser {
                            id: parser_id(&wire.parser).unwrap_or(0),
                            properties: wire.properties,
                        },
                    );
                    CommandNodeKind::Argument {
                        name: argument.name().to_owned(),
                        parser,
                        suggestions: argument
                            .custom_suggestions()
                            .and_then(provider_name)
                            .map(WireSuggestions::Named)
                            .or_else(|| {
                                dimension
                                    .then(|| Identifier::minecraft(ASK_SERVER).ok())
                                    .flatten()
                                    .map(WireSuggestions::Named)
                            }),
                    }
                }
            };
            CommandNode {
                kind,
                executable: node.command().is_some(),
                // Paper marks a node restricted when its (level) requirement fails at
                // level 0; its custom (Bukkit permission) predicates count as
                // unrestricted, like `Requirement::is_restricted`.
                restricted: !node.is_root() && node.requirement().is_restricted(),
                children: node
                    .children()
                    .iter()
                    .map(|child| ids.get(child).copied().unwrap_or(0))
                    .collect(),
                redirect: node.redirect().and_then(|r| ids.get(&r).copied()),
            }
        })
        .collect();
    Commands {
        nodes,
        root_index: VarInt(0),
    }
}

impl crate::game::ServerState {
    /// Re-sends a player's op level and command tree (`sendPlayerPermissionLevel`), for op and
    /// deop of an online player (and later respawn and dimension changes).
    #[allow(dead_code, reason = "called by op and deop (W1-C, W2)")]
    pub(crate) fn send_permission_level(&mut self, connection: plank_ports::ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let uuid = player.uuid();
        let level = self.op_level(uuid);
        let tree = self.commands.tree_packet(level);
        if let Some(player) = self.players.get_mut(&connection) {
            player.send_permission_level(level, &tree);
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_brigadier::arguments::{greedy_string, integer};
    use plank_brigadier::{Requirement, argument, literal};

    use super::*;
    use crate::game::commands::CommandRegistry;

    fn names(packet: &Commands, ids: &[i32]) -> Vec<String> {
        ids.iter()
            .map(
                |&id| match &packet.nodes[usize::try_from(id).unwrap()].kind {
                    CommandNodeKind::Root => String::new(),
                    CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => {
                        name.clone()
                    }
                },
            )
            .collect()
    }

    fn root_children(packet: &Commands) -> Vec<String> {
        names(packet, &packet.nodes[0].children)
    }

    fn child<'a>(packet: &'a Commands, parent: i32, name: &str) -> (i32, &'a CommandNode) {
        let node = &packet.nodes[usize::try_from(parent).unwrap()];
        let id = *node
            .children
            .iter()
            .find(|&&c| names(packet, &[c])[0] == name)
            .unwrap_or_else(|| panic!("no child {name}"));
        (id, &packet.nodes[usize::try_from(id).unwrap()])
    }

    #[test]
    fn levels_filter_and_mark_restricted_nodes() {
        let registry = CommandRegistry::vanilla();
        let player = commands_packet(registry.dispatcher(), 0);
        let owner = commands_packet(registry.dispatcher(), 4);
        assert!(root_children(&player).contains(&"help".to_owned()));
        assert!(!root_children(&player).contains(&"stop".to_owned()));
        let (_, stop) = child(&owner, 0, "stop");
        assert!(stop.restricted && stop.executable);
        let (_, help) = child(&owner, 0, "help");
        assert!(!help.restricted);
        // Level 2 does not see owner commands.
        let gamemaster = commands_packet(registry.dispatcher(), 2);
        assert!(!root_children(&gamemaster).contains(&"stop".to_owned()));
        // The cache holds the same encoding.
        let encoded = Bytes::from(encode_packet(&owner).unwrap());
        assert_eq!(registry.tree_packet(4), encoded);
        assert_eq!(registry.tree_packet(9), encoded);
    }

    /// The `/recipe` argument carries no custom provider in 26.3 (its type filters to the
    /// learnable recipes) and the server-only one, announced as `ask_server`, in 26.4.
    #[test]
    fn recipe_argument_suggestions_follow_the_version() {
        let recipe_suggestions = |version| {
            plank_data::game_data::with_version(version, || {
                let registry = CommandRegistry::vanilla();
                let packet = commands_packet(registry.dispatcher(), 2);
                let (recipe_id, _) = child(&packet, 0, "recipe");
                let (give_id, _) = child(&packet, recipe_id, "give");
                let (targets_id, _) = child(&packet, give_id, "targets");
                let (_, node) = child(&packet, targets_id, "recipe");
                match &node.kind {
                    CommandNodeKind::Argument { suggestions, .. } => suggestions.clone(),
                    other => panic!("unexpected {other:?}"),
                }
            })
        };
        assert_eq!(
            recipe_suggestions(plank_data::GameVersion::V26_3),
            None,
            "26.3 announces no custom provider for the recipe argument"
        );
        assert_eq!(
            recipe_suggestions(plank_data::GameVersion::V26_4),
            Some(WireSuggestions::Named(
                Identifier::minecraft(ASK_SERVER).unwrap()
            )),
            "26.4 announces the server-only provider as ask_server"
        );
    }

    #[test]
    fn help_list_and_stop_have_the_vanilla_shape() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let (help_id, help) = child(&packet, 0, "help");
        assert!(help.executable && !help.restricted);
        let (_, command) = child(&packet, help_id, "command");
        assert!(command.executable && command.children.is_empty());
        match &command.kind {
            CommandNodeKind::Argument {
                parser,
                suggestions,
                ..
            } => {
                assert_eq!(parser.id, parser_id("minecraft:greedy_string").unwrap());
                assert!(
                    parser.properties.is_empty(),
                    "greedy string has no properties"
                );
                assert_eq!(*suggestions, None);
            }
            other => panic!("unexpected {other:?}"),
        }
        let (list_id, list) = child(&packet, 0, "list");
        assert!(list.executable);
        let (_, uuids) = child(&packet, list_id, "uuids");
        assert!(uuids.executable && matches!(uuids.kind, CommandNodeKind::Literal { .. }));
        let (_, stop) = child(&packet, 0, "stop");
        assert!(stop.executable && stop.restricted && stop.children.is_empty());
        let packet_zero = commands_packet(registry.dispatcher(), 0);
        let (_, help) = child(&packet_zero, 0, "help");
        assert!(!help.restricted, "nothing is restricted at level 0");
    }

    /// Compares the shape of the built-in commands with the data generator's `commands.json`
    /// when the research folder is available.
    #[test]
    fn builtins_match_the_generator_report() {
        let Some(path) = std::env::var_os("PLANK_REFERENCE_DIR")
            .map(std::path::PathBuf::from)
            .map(|dir| dir.join("m6-research").join("commands.json"))
            .filter(|path| path.is_file())
        else {
            return;
        };
        let report: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        for name in ["help", "list", "stop"] {
            let (id, _) = child(&packet, 0, name);
            assert_same_shape(&packet, id, &report["children"][name], name);
        }
    }

    fn assert_same_shape(packet: &Commands, id: i32, report: &serde_json::Value, path: &str) {
        let node = &packet.nodes[usize::try_from(id).unwrap()];
        let executable = report["executable"].as_bool().unwrap_or(false);
        assert_eq!(node.executable, executable, "{path}: executable");
        let restricted = report.get("permissions").is_some();
        assert_eq!(node.restricted, restricted, "{path}: restricted");
        match (&node.kind, report["type"].as_str()) {
            (CommandNodeKind::Literal { .. }, Some("literal")) => {}
            (CommandNodeKind::Argument { parser, .. }, Some("argument")) => {
                let expected = parser_id(report["parser"].as_str().unwrap()).unwrap();
                assert_eq!(parser.id, expected, "{path}: parser");
            }
            (kind, other) => panic!("{path}: {kind:?} vs {other:?}"),
        }
        let empty = serde_json::Map::new();
        let children = report["children"].as_object().unwrap_or(&empty);
        let mut ours = names(packet, &node.children);
        ours.sort();
        let mut theirs: Vec<String> = children.keys().cloned().collect();
        theirs.sort();
        assert_eq!(ours, theirs, "{path}: children");
        for (name, child_report) in children {
            let (child_id, _) = child(packet, id, name);
            assert_same_shape(packet, child_id, child_report, &format!("{path} {name}"));
        }
    }

    #[test]
    fn bfs_numbering_children_then_redirects() {
        let mut registry = CommandRegistry::new();
        let msg =
            registry.register(literal("msg").then(argument("n", integer()).executes(|_| Ok(1))));
        registry.register(literal("a").then(literal("b").then(literal("c"))));
        registry.register(literal("tell").redirect(msg));
        registry.register(
            literal("op")
                .requires(Requirement::Level(3))
                .then(argument("rest", greedy_string()).executes(|_| Ok(1))),
        );
        let packet = commands_packet(registry.dispatcher(), 4);
        // Root, then its children in order, then grandchildren in order.
        let order: Vec<String> = (0..packet.nodes.len())
            .map(|i| names(&packet, &[i32::try_from(i).unwrap()])[0].clone())
            .collect();
        assert_eq!(order, ["", "msg", "a", "tell", "op", "n", "b", "rest", "c"]);
        let tell = &packet.nodes[3];
        assert_eq!(tell.redirect, Some(1));
        assert!(tell.children.is_empty() && !tell.executable);
        // Only the node carrying the requirement is restricted.
        assert!(packet.nodes[4].restricted && !packet.nodes[7].restricted);
        assert!(!packet.nodes[1].restricted);
        // A redirect to a filtered-out target is dropped.
        let mut registry = CommandRegistry::new();
        let secret = registry.register(literal("secret").requires(Requirement::Level(4)));
        registry.register(literal("alias").redirect(secret));
        let packet = commands_packet(registry.dispatcher(), 0);
        assert_eq!(root_children(&packet), ["alias"]);
        assert_eq!(packet.nodes[1].redirect, None);
    }

    #[test]
    fn children_keep_their_order_when_filled() {
        let mut registry = CommandRegistry::new();
        registry.register(literal("one").then(literal("b")).then(literal("a")));
        registry.register(literal("two"));
        let packet = commands_packet(registry.dispatcher(), 0);
        // The fill visits children in tree order, depth first.
        assert_eq!(root_children(&packet), ["one", "two"]);
        let (one_id, _) = child(&packet, 0, "one");
        let one_index = usize::try_from(one_id).unwrap();
        assert_eq!(
            names(&packet, &packet.nodes[one_index].children),
            ["b", "a"]
        );
    }

    #[test]
    fn structurally_equal_nodes_share_an_id() {
        let mut registry = CommandRegistry::new();
        // Two command-less subtrees with the same shape under different parents.
        registry.register(literal("x").then(literal("leaf")));
        registry.register(literal("y").then(literal("leaf")));
        let packet = commands_packet(registry.dispatcher(), 0);
        let x = &packet.nodes[1];
        let y = &packet.nodes[2];
        assert_eq!(x.children, y.children);
        assert_eq!(packet.nodes.len(), 4);
    }

    /// One argument node per argument form the official 26.4 server sends: its path, the bytes
    /// of its argument type (registry id and properties) and of its suggestion type (empty when
    /// it has none). Plain data from the official jar, reproduced by
    /// `cargo xtask packet-oracle --serverbound --version 26.4`, which writes the whole tree to
    /// `target/packet-oracle/commands-vanilla.tsv`.
    const OFFICIAL_ARGUMENTS: &[(&str, &str, &str)] = &[
        ("fill from", "01", ""),
        ("execute if block pos block", "02", ""),
        ("fill from to block", "03", ""),
        ("gamerule pvp value", "04", ""),
        ("forceload add from", "05", ""),
        ("bossbar add id name", "06", ""),
        ("data get block target path scale", "0b00", ""),
        (
            "worldborder add distance",
            "0b03c18c9c3700000000418c9c3700000000",
            "",
        ),
        ("kill targets", "0c00", ""),
        ("damage target", "0c01", ""),
        ("msg targets", "0c02", ""),
        ("experience query target", "0c03", ""),
        ("execute anchored anchor", "0d", ""),
        ("place feature feature", "0e", ""),
        ("damage target amount", "0f0100000000", ""),
        (
            "place template template pos rotation mirror integrity",
            "0f03000000003f800000",
            "",
        ),
        (
            "playsound sound ui targets pos volume pitch",
            "0f030000000040000000",
            "",
        ),
        ("time rate rate", "0f033727c5ac447a0000", ""),
        ("execute if stopwatch id range", "10", ""),
        ("ban targets", "12", ""),
        ("op targets", "12", "00"),
        ("gamemode gamemode", "13", ""),
        ("help command", "14", ""),
        (
            "advancement grant targets only advancement criterion",
            "14",
            "00",
        ),
        ("execute positioned over heightmap", "15", ""),
        (
            "execute if score target targetObjective matches range",
            "17",
            "",
        ),
        ("trigger objective add value", "1800", ""),
        ("bossbar set id value value", "180100000000", ""),
        ("bossbar set id max max", "180100000001", ""),
        (
            "gamerule fire_spread_radius_around_player value",
            "1801ffffffff",
            "",
        ),
        (
            "gamerule max_snow_accumulation_height value",
            "18030000000000000008",
            "",
        ),
        (
            "effect give targets effect seconds amplifier",
            "180300000000000000ff",
            "",
        ),
        (
            "place jigsaw pool target max_depth",
            "18030000000100000014",
            "",
        ),
        (
            "item fill block target slots with item count",
            "18030000000100000063",
            "",
        ),
        ("transfer hostname port", "1803000000010000ffff", ""),
        (
            "effect give targets effect seconds",
            "180300000001000f4240",
            "",
        ),
        ("clear targets item", "19", ""),
        ("give targets item", "1c", ""),
        ("item modify block target slots modifier", "1e04", ""),
        ("execute if predicate predicate", "1f03", ""),
        ("me action", "21", ""),
        ("summon entity pos nbt", "22", ""),
        ("data get block target path", "23", ""),
        (
            "data modify block target targetPath set value value",
            "24",
            "",
        ),
        ("scoreboard objectives modify objective", "25", ""),
        ("trigger objective", "25", "00"),
        ("scoreboard objectives add objective criteria", "26", ""),
        (
            "scoreboard players operation targets targetObjective operation",
            "27",
            "",
        ),
        ("transfer hostname", "2a", ""),
        (
            "time query timeline",
            "2b126d696e6563726166743a74696d656c696e65",
            "00",
        ),
        (
            "attribute target attribute",
            "2b136d696e6563726166743a617474726962757465",
            "",
        ),
        (
            "advancement grant targets only advancement",
            "2b156d696e6563726166743a616476616e63656d656e74",
            "",
        ),
        (
            "damage target amount damageType",
            "2b156d696e6563726166743a64616d6167655f74797065",
            "",
        ),
        (
            "summon entity",
            "2b156d696e6563726166743a656e746974795f74797065",
            "02",
        ),
        (
            "time of clock",
            "2b156d696e6563726166743a776f726c645f636c6f636b",
            "",
        ),
        (
            "place structure structure",
            "2b1c6d696e6563726166743a776f726c6467656e2f737472756374757265",
            "",
        ),
        (
            "place jigsaw pool",
            "2b206d696e6563726166743a776f726c6467656e2f74656d706c6174655f706f6f6c",
            "",
        ),
        ("bossbar add id", "2c", ""),
        ("bossbar set id", "2c", "00"),
        ("playsound sound", "2c", "01"),
        (
            "locate biome biome",
            "2d186d696e6563726166743a776f726c6467656e2f62696f6d65",
            "",
        ),
        (
            "locate structure structure",
            "2d1c6d696e6563726166743a776f726c6467656e2f737472756374757265",
            "",
        ),
        (
            "locate poi poi",
            "2d206d696e6563726166743a706f696e745f6f665f696e7465726573745f74797065",
            "",
        ),
        ("execute rotated rot", "2f", ""),
        ("execute if score target", "3000", "00"),
        ("team leave members", "3001", "00"),
        ("scoreboard objectives setdisplay slot", "31", ""),
        ("item fill block target slots", "3205", ""),
        (
            "scoreboard objectives modify objective numberformat styled style",
            "33",
            "",
        ),
        ("execute align axes", "35", ""),
        ("team list team", "36", ""),
        ("team modify team color value", "37", ""),
        ("place template template pos rotation mirror", "38", ""),
        ("place template template pos rotation", "39", ""),
        ("time add time", "3a00", ""),
        ("time set time", "3a0100000000", ""),
        ("weather rain duration", "3a0100000001", ""),
        ("worldborder center pos", "3c01", ""),
        ("summon entity pos", "3d01", ""),
        ("team add team", "3e", ""),
        ("pardon-ip target", "3e", "00"),
    ];

    /// What `path`'s node must end with on the wire (name, argument type, suggestion type) and
    /// what Plank writes, when they differ.
    fn argument_difference(packet: &Commands, case: (&str, &str, &str)) -> Option<String> {
        use std::fmt::Write as _;

        use plank_protocol::Encode as _;

        let (path, argument, suggestion) = case;
        let mut id = 0;
        for name in path.split(' ') {
            id = child(packet, id, name).0;
        }
        let mut bytes = Vec::new();
        packet.nodes[usize::try_from(id).unwrap()]
            .encode(&mut bytes)
            .unwrap();
        let hex = bytes.iter().fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        });
        let name = path.rsplit(' ').next().unwrap();
        let name = name
            .bytes()
            .fold(format!("{:02x}", name.len()), |mut t, b| {
                let _ = write!(t, "{b:02x}");
                t
            });
        let (_, ours) = hex.split_once(&name).expect("the node carries its name");
        let official = format!("{argument}{suggestion}");
        (ours != official).then(|| format!("{path}: Plank {ours}, official {official}"))
    }

    /// A 26.4 client reads every argument node of the tree Plank sends (a wrong byte makes the
    /// whole `commands` packet unreadable, and the client leaves during the join).
    #[test]
    fn argument_nodes_have_the_official_26_4_bytes() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let wrong: Vec<String> = OFFICIAL_ARGUMENTS
            .iter()
            .filter_map(|&case| argument_difference(&packet, case))
            .collect();
        assert!(
            wrong.is_empty(),
            "{} of {} argument forms differ:\n{}",
            wrong.len(),
            OFFICIAL_ARGUMENTS.len(),
            wrong.join("\n")
        );
    }
}
