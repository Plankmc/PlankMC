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
    ArgumentParser, CommandNode, CommandNodeKind, Commands,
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
    tree: &CommandTree<CommandSource>,
    original: NodeId,
    copy: &mut CommandTree<CommandSource>,
    target: NodeId,
    source: &CommandSource,
    converted: &mut HashMap<NodeId, NodeId>,
) {
    for &child in tree.node(original).children() {
        let node = tree.node(child);
        if !node.can_use(source) || !sendable(node) {
            continue;
        }
        let Some(mut builder) = tree.create_builder(child) else {
            continue;
        };
        if let Some(redirect) = builder.redirect_target() {
            let modifier = builder.redirect_modifier().cloned();
            let fork = builder.is_fork();
            builder = builder.forward(converted.get(&redirect).copied(), modifier, fork);
        }
        let built = copy.build(builder);
        converted.insert(child, built);
        // The copy has at most one child per name, so this never merges.
        let _ = copy.add_child(target, built);
        if !node.children().is_empty() {
            fill_usable(tree, child, copy, built, source, converted);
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

    let level_zero = level_source(0);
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
                            .or_else(|| {
                                dimension
                                    .then(|| Identifier::minecraft(ASK_SERVER).ok())
                                    .flatten()
                            }),
                    }
                }
            };
            CommandNode {
                kind,
                executable: node.command().is_some(),
                restricted: !node.is_root() && !node.requirement().test(&level_zero),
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
}
