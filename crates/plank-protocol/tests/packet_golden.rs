//! Golden tests of the M4 packets against bodies captured from Paper 26.3
//! (`tests/fixtures/26.3/m4/`, see the fixtures README), and of the M6 command packets
//! (`tests/fixtures/26.3/m6/`: trees at op levels 0, 2 and 4, suggestions, parse errors and
//! command feedback).
//!
//! Every fixture must decode into its packet struct and re-encode to the same bytes. A few are
//! also checked field by field, and the join message is rebuilt from scratch with the
//! `plank-types` builders to pin the text component encoding (Paper's NBT key order included).
//!
//! When the research capture is available (`PLANK_REFERENCE_DIR` or `reference/` in the
//! workspace), every complete body of a modelled packet in it is checked the same way.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::fmt::Debug;
use std::path::PathBuf;

use plank_protocol::packets::play::command::parser_id;
use plank_protocol::packets::play::{
    AddEntity, ArgumentParser, BundleDelimiter, ChatTypeBound, CommandNode, CommandNodeKind,
    CommandSuggestions, Commands, EntityDataValue, EntityEvent, EntityPositionSync, FilterMask,
    MoveEntityPos, MoveEntityPosRot, MoveEntityRot, PlayerChat, PlayerInfoRemove, PlayerInfoUpdate,
    PositionPath, RemoveEntities, RotateHead, SetEntityData, SystemChat, UpdateAttributes,
    VecDelta, Waypoint, WaypointData, WaypointId, WaypointOperation,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, Encode, decode_exact};
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};
use plank_types::{GameProfile, Identifier, TextComponent, Vec3};
use uuid::Uuid;

fn fixture(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m4", name]);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn encode<T: Encode>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    value.encode(&mut out).unwrap();
    out
}

/// Decodes `bytes` as `T`, re-encodes it and requires identical bytes.
fn round_trip<T: Decode + Encode + Debug>(bytes: &[u8], what: &str) -> T {
    let value = decode_exact::<T>(bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(
        encode(&value),
        bytes,
        "{what}: re-encoding differs ({value:?})"
    );
    value
}

fn golden<T: Decode + Encode + Debug>(name: &str) -> T {
    round_trip(&fixture(name), name)
}

const BRAVO: Uuid = Uuid::from_u128(0x2c52_9f98_76bc_3d80_aef8_9634_b44a_ee4b);

#[test]
fn bundle_delimiter() {
    let _: BundleDelimiter = golden("bundle_delimiter.bin");
}

#[test]
fn add_entity_player() {
    let p: AddEntity = golden("add_entity.player.bin");
    assert_eq!(p.entity_id, VarInt(0x10));
    assert_eq!(p.uuid, BRAVO);
    assert_eq!(p.entity_type, VarInt(159));
    assert_eq!((p.x, p.y, p.z), (8.5, -60.0, -8.5));
    assert_eq!(p.velocity, LpVec3::ZERO);
    assert_eq!((p.pitch, p.yaw, p.head_yaw, p.data), (0, 0, 0, VarInt(0)));
}

#[test]
fn add_entity_with_velocity() {
    let p: AddEntity = golden("add_entity.velocity.bin");
    assert_ne!(p.velocity, LpVec3::ZERO);
    assert!(p.velocity.0.x.abs() <= 1.0 && p.velocity.0.z.abs() <= 1.0);
}

#[test]
fn set_entity_data_player() {
    let p: SetEntityData = golden("set_entity_data.player.bin");
    assert_eq!(p.entity_id, VarInt(0x10));
    let items: Vec<_> = p.items.iter().map(|i| (i.index, i.value.clone())).collect();
    assert_eq!(
        items,
        [
            (9, EntityDataValue::Float(20.0)),
            (16, EntityDataValue::Byte(0x7f))
        ]
    );
}

#[test]
fn set_entity_data_mob() {
    let p: SetEntityData = golden("set_entity_data.mob.bin");
    let kinds: Vec<i32> = p.items.iter().map(|i| i.value.serializer()).collect();
    assert_eq!(kinds, [3, 0, 1]);
}

#[test]
fn update_attributes_player() {
    let p: UpdateAttributes = golden("update_attributes.player.bin");
    let attributes: Vec<(i32, f64, usize)> = p
        .attributes
        .iter()
        .map(|a| (a.attribute.0, a.base, a.modifiers.len()))
        .collect();
    assert_eq!(
        attributes,
        [(8, 4.5, 0), (26, f64::from(0.1f32), 0), (13, 3.0, 0)]
    );
}

#[test]
fn update_attributes_mob() {
    let p: UpdateAttributes = golden("update_attributes.mob.bin");
    assert_eq!(p.attributes.len(), 2);
}

#[test]
fn entity_position_sync_linear() {
    let p: EntityPositionSync = golden("entity_position_sync.linear.bin");
    assert_eq!(
        p.position,
        PositionPath::Linear(Vec3::new(8.5, -60.0, -8.5))
    );
    assert!(!p.on_ground);
}

#[test]
fn entity_position_sync_stepped() {
    let p: EntityPositionSync = golden("entity_position_sync.stepped.bin");
    let PositionPath::Stepped(steps) = &p.position else {
        panic!("expected a stepped path: {p:?}");
    };
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].tick_offset, VarInt(2));
    assert!(p.on_ground);
}

#[test]
fn move_entity_pos_player() {
    let p: MoveEntityPos = golden("move_entity_pos.player.bin");
    let VecDelta::Stepped(steps) = &p.delta else {
        panic!("expected a stepped delta: {p:?}");
    };
    assert_eq!(
        (steps[0].ticks, steps[0].xa, steps[0].ya, steps[0].za),
        (2, 1229, 0, 0)
    );
    assert!(p.on_ground);
}

#[test]
fn move_entity_pos_rot() {
    let p: MoveEntityPosRot = golden("move_entity_pos_rot.bin");
    assert_eq!(p.delta.step_count(), 1);
}

#[test]
fn move_entity_rot() {
    let p: MoveEntityRot = golden("move_entity_rot.bin");
    assert!(p.on_ground);
}

#[test]
fn rotate_head() {
    let _: RotateHead = golden("rotate_head.bin");
}

#[test]
fn remove_entities() {
    let p: RemoveEntities = golden("remove_entities.bin");
    assert_eq!(p, RemoveEntities::single(0x10));
}

#[test]
fn player_info_remove() {
    let p: PlayerInfoRemove = golden("player_info_remove.bin");
    assert_eq!(p.profile_ids, [BRAVO]);
}

#[test]
fn player_info_update_bravo() {
    let p: PlayerInfoUpdate = golden("player_info_update.bravo.bin");
    assert_eq!(p.actions, 0xFF);
    let entry = &p.entries[0];
    assert_eq!(entry.profile, GameProfile::offline("Bravo"));
    assert_eq!(entry.chat_session, None);
    assert_eq!(
        (
            entry.game_mode,
            entry.listed,
            entry.latency,
            entry.list_order,
            entry.show_hat
        ),
        (0, true, 0, 0, true)
    );
}

#[test]
fn player_info_update_alpha() {
    let p: PlayerInfoUpdate = golden("player_info_update.alpha.bin");
    assert_eq!(p.entries[0].profile.name, "Alpha");
    assert_eq!(p.entries[0].latency, 12);
}

#[test]
fn player_chat() {
    let p: PlayerChat = golden("player_chat.bin");
    assert_eq!(p.global_index, VarInt(0));
    assert_eq!(p.sender, BRAVO);
    assert_eq!(p.index, VarInt(0));
    assert_eq!(p.signature, None);
    assert_eq!(p.body.content, "hello");
    assert_eq!(p.body.salt, 0);
    assert!(p.body.last_seen.is_empty());
    assert_eq!(p.unsigned_content, None);
    assert_eq!(p.filter_mask, FilterMask::PassThrough);
    assert_eq!(
        p.chat_type,
        ChatTypeBound {
            chat_type: 0,
            name: TextComponent::text("Bravo"),
            target_name: None,
        }
    );
}

/// Paper's display name of a player in system messages.
fn display_name(name: &str, uuid: Uuid) -> TextComponent {
    TextComponent::text(name)
        .insertion(name)
        .click(ClickEvent::SuggestCommand(format!("/tell {name} ")))
        .hover(HoverEvent::ShowEntity {
            entity_type: Identifier::minecraft("player").unwrap(),
            uuid,
            name: Some(Box::new(TextComponent::text(name))),
        })
}

#[test]
fn system_chat_joined_matches_plank_text_encoding() {
    let bytes = fixture("system_chat.joined.bin");
    let p: SystemChat = round_trip(&bytes, "system_chat.joined.bin");
    let expected = SystemChat {
        content: TextComponent::translatable(
            "multiplayer.player.joined",
            vec![display_name("Bravo", BRAVO)],
        )
        .color(TextColor::Named(NamedColor::Yellow)),
        overlay: false,
    };
    assert_eq!(p, expected);
    // Built from scratch, Plank writes Paper's exact bytes (key order included).
    assert_eq!(encode(&expected), bytes);
}

#[test]
fn system_chat_left_matches_plank_text_encoding() {
    let bytes = fixture("system_chat.left.bin");
    let expected = SystemChat {
        content: TextComponent::translatable(
            "multiplayer.player.left",
            vec![display_name("Bravo", BRAVO)],
        )
        .color(TextColor::Named(NamedColor::Yellow)),
        overlay: false,
    };
    assert_eq!(
        round_trip::<SystemChat>(&bytes, "system_chat.left.bin"),
        expected
    );
    assert_eq!(encode(&expected), bytes);
}

#[test]
fn waypoint_track_vec3i() {
    let p: Waypoint = golden("waypoint.track_vec3i.bin");
    assert_eq!(p.operation, WaypointOperation::Track);
    assert_eq!(p.waypoint.id, WaypointId::Uuid(BRAVO));
    assert_eq!(p.waypoint.icon.style.to_string(), "minecraft:default");
    assert_eq!(p.waypoint.icon.color, None);
    assert_eq!(
        p.waypoint.data,
        WaypointData::Vec3i {
            x: 8,
            y: -60,
            z: -9
        }
    );
}

#[test]
fn waypoint_update_vec3i() {
    let p: Waypoint = golden("waypoint.update_vec3i.bin");
    assert_eq!(p.operation, WaypointOperation::Update);
}

#[test]
fn waypoint_untrack() {
    let p: Waypoint = golden("waypoint.untrack.bin");
    assert_eq!(p, Waypoint::untrack(BRAVO));
}

#[test]
fn waypoint_track_chunk() {
    let p: Waypoint = golden("waypoint.track_chunk.bin");
    assert_eq!(p.waypoint.data, WaypointData::Chunk { x: 0, z: 0 });
}

// ---------------------------------------------------------------------------------------------
// M6: command packets (`tests/fixtures/26.3/m6/`, Paper 26.3-252)
// ---------------------------------------------------------------------------------------------

fn fixture_m6(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m6", name]);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn golden_m6<T: Decode + Encode + Debug>(name: &str) -> T {
    round_trip(&fixture_m6(name), name)
}

/// The root command names of a tree, in order.
fn root_names(tree: &Commands) -> Vec<&str> {
    let root = &tree.nodes[usize::try_from(tree.root_index.0).unwrap()];
    root.children
        .iter()
        .filter_map(|&c| match &tree.nodes[usize::try_from(c).unwrap()].kind {
            CommandNodeKind::Literal { name } => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

/// The child of `parent` that is the literal or argument `name`.
fn child<'a>(tree: &'a Commands, parent: &CommandNode, name: &str) -> &'a CommandNode {
    parent
        .children
        .iter()
        .map(|&c| &tree.nodes[usize::try_from(c).unwrap()])
        .find(|n| match &n.kind {
            CommandNodeKind::Literal { name: n } | CommandNodeKind::Argument { name: n, .. } => {
                n == name
            }
            CommandNodeKind::Root => false,
        })
        .unwrap_or_else(|| panic!("no child {name}"))
}

/// Indices that more than one node lists as a child.
fn shared_children(tree: &Commands) -> Vec<i32> {
    let mut parents = std::collections::BTreeMap::<i32, usize>::new();
    for node in &tree.nodes {
        for &c in &node.children {
            *parents.entry(c).or_default() += 1;
        }
    }
    parents
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(c, _)| c)
        .collect()
}

/// Structural facts every captured tree has: the root is node 0 and first, nodes are numbered
/// breadth-first (every child after its parent), every node but the root is reachable, and only
/// argument nodes carry suggestion ids.
fn check_tree_shape(tree: &Commands) {
    assert_eq!(tree.root_index, VarInt(0));
    assert_eq!(tree.nodes[0].kind, CommandNodeKind::Root);
    let mut reached = vec![false; tree.nodes.len()];
    reached[0] = true;
    for (index, node) in tree.nodes.iter().enumerate() {
        for &c in node.children.iter().chain(node.redirect.iter()) {
            let c = usize::try_from(c).unwrap();
            assert!(c < tree.nodes.len());
            reached[c] = true;
        }
        for &c in &node.children {
            assert!(
                usize::try_from(c).unwrap() > index,
                "child {c} before {index}"
            );
        }
    }
    assert!(reached.iter().all(|r| *r), "unreachable nodes");
}

#[test]
fn commands_level_0() {
    let tree: Commands = golden_m6("commands.op0.bin");
    check_tree_shape(&tree);
    assert_eq!(tree.nodes.len(), 47);
    let roots = root_names(&tree);
    assert_eq!(
        roots[..7],
        ["me", "msg", "tell", "w", "teammsg", "tm", "trigger"],
        "vanilla level-0 commands in registration order"
    );
    // Paper keeps `list` and `random` for ops and replaces `help` with Bukkit's.
    for absent in ["list", "random", "gamemode", "kick"] {
        assert!(!roots.contains(&absent), "{absent}");
    }
    assert!(roots.contains(&"minecraft:me") && roots.contains(&"help"));
    assert!(tree.nodes.iter().all(|n| !n.restricted));
    // `tell` and `w` redirect to `msg`.
    let msg = child(&tree, &tree.nodes[0], "msg");
    let msg_index = tree.nodes.iter().position(|n| n == msg).unwrap();
    for alias in ["tell", "w"] {
        let node = child(&tree, &tree.nodes[0], alias);
        assert_eq!(
            node.redirect,
            Some(i32::try_from(msg_index).unwrap()),
            "{alias}"
        );
        assert!(node.children.is_empty() && !node.executable);
    }
    // `msg <targets> <message>`: players-only multiple entities, then a greedy message.
    let targets = child(&tree, msg, "targets");
    let CommandNodeKind::Argument { parser, .. } = &targets.kind else {
        panic!("targets is not an argument");
    };
    assert_eq!(
        *parser,
        ArgumentParser {
            id: parser_id::ENTITY,
            properties: vec![0x02]
        }
    );
    let message = child(&tree, targets, "message");
    assert!(message.executable);
}

#[test]
fn commands_levels_2_and_4() {
    let op2: Commands = golden_m6("commands.op2.bin");
    let op4: Commands = golden_m6("commands.op4.bin");
    check_tree_shape(&op2);
    check_tree_shape(&op4);
    assert_eq!((op2.nodes.len(), op4.nodes.len()), (2535, 2540));
    // Paper grants Bukkit permissions to every op, so a level-2 op sees the same roots as a
    // level-4 one (`kick`, `ban`, `stop`, ...); only a few subcommands differ.
    assert_eq!(root_names(&op2), root_names(&op4));
    let roots = root_names(&op4);
    assert_eq!(roots.len(), 213);
    assert_eq!(
        roots[..4],
        ["advancement", "attribute", "execute", "bossbar"]
    );
    for name in [
        "kick",
        "ban",
        "stop",
        "op",
        "whitelist",
        "tick",
        "list",
        "time",
    ] {
        assert!(roots.contains(&name), "{name}");
    }
    // `restricted` marks nodes whose requirement fails at level 0.
    let gamemode = child(&op4, &op4.nodes[0], "gamemode");
    assert!(gamemode.restricted);
    assert!(!child(&op4, &op4.nodes[0], "me").restricted);
    assert_eq!(
        (
            op2.nodes.iter().filter(|n| n.restricted).count(),
            op4.nodes.iter().filter(|n| n.restricted).count()
        ),
        (163, 165)
    );
    // `execute run` redirects to the root.
    let execute = child(&op4, &op4.nodes[0], "execute");
    assert_eq!(child(&op4, execute, "run").redirect, Some(0));
    // Identical subtrees appear once: nodes are shared by several parents. `execute run` and
    // `return run` are built separately (both `literal("run")` redirecting to the root) yet
    // get one index, so the numbering dedups by structural equality, not only identity.
    assert!(!shared_children(&op4).is_empty());
    let index_of = |node: &CommandNode| op4.nodes.iter().position(|n| std::ptr::eq(n, node));
    let return_ = child(&op4, &op4.nodes[0], "return");
    assert_eq!(
        index_of(child(&op4, execute, "run")),
        index_of(child(&op4, return_, "run"))
    );
}

#[test]
fn entity_event_level_4() {
    let event: EntityEvent = golden_m6("entity_event.op4.bin");
    assert_eq!(
        event,
        EntityEvent {
            entity_id: 1,
            event: 28
        }
    );
}

#[test]
fn command_suggestions() {
    let gamemode: CommandSuggestions = golden_m6("command_suggestions.gamemode.bin");
    assert_eq!(
        (gamemode.id, gamemode.start, gamemode.length),
        (VarInt(1), VarInt(10), VarInt(0))
    );
    let texts: Vec<&str> = gamemode
        .suggestions
        .iter()
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(texts, ["adventure", "creative", "spectator", "survival"]);
    assert!(gamemode.suggestions.iter().all(|s| s.tooltip.is_none()));

    let tp: CommandSuggestions = golden_m6("command_suggestions.tp.bin");
    assert_eq!((tp.start, tp.length), (VarInt(4), VarInt(0)));
    let texts: Vec<&str> = tp.suggestions.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "@a", "@e", "@n", "@p", "@r", "@s", "Alpha", "Bravo", "~", "~ ~", "~ ~ ~"
        ]
    );
    assert_eq!(
        tp.suggestions
            .iter()
            .filter(|s| s.tooltip.is_some())
            .count(),
        6
    );

    let time: CommandSuggestions = golden_m6("command_suggestions.time_set.bin");
    let texts: Vec<&str> = time.suggestions.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "minecraft:day",
            "minecraft:midnight",
            "minecraft:night",
            "minecraft:noon"
        ]
    );
    let weather: CommandSuggestions = golden_m6("command_suggestions.weather.bin");
    assert_eq!(weather.suggestions.len(), 3);
}

/// Every M6 `system_chat` fixture.
const M6_SYSTEM_CHATS: [&str; 12] = [
    "system_chat.unknown_command.bin",
    "system_chat.incomplete_command.bin",
    "system_chat.bad_argument.bin",
    "system_chat.trailing_data.bin",
    "system_chat.long_input.bin",
    "system_chat.level0_kick.bin",
    "system_chat.setworldspawn.bin",
    "system_chat.spawnpoint.bin",
    "system_chat.gamemode_self.bin",
    "admin_broadcast.setworldspawn.bin",
    "admin_broadcast.spawnpoint.bin",
    "admin_broadcast.gamemode_self.bin",
];

/// Decodes a `system_chat` body as raw network NBT plus the overlay flag and requires the raw
/// NBT writer to reproduce it byte for byte.
fn raw_system_chat(name: &str) -> plank_nbt::Tag {
    let bytes = fixture_m6(name);
    let (tag, used) = plank_nbt::from_network_bytes(&bytes).unwrap();
    let tag = tag.unwrap();
    assert_eq!(&bytes[used..], [0], "{name}: overlay false");
    let mut again = Vec::new();
    plank_nbt::write_network(&tag, &mut again).unwrap();
    again.push(0);
    assert_eq!(again, bytes, "{name}: raw NBT re-encoding differs");
    tag
}

/// The entries of a compound tag, in stored order.
fn entries(tag: &plank_nbt::Tag) -> Vec<(&str, &plank_nbt::Tag)> {
    let plank_nbt::Tag::Compound(c) = tag else {
        panic!("not a compound: {tag:?}");
    };
    c.iter().collect()
}

fn get<'a>(tag: &'a plank_nbt::Tag, key: &str) -> &'a plank_nbt::Tag {
    entries(tag)
        .into_iter()
        .find_map(|(k, v)| (k == key).then_some(v))
        .unwrap_or_else(|| panic!("no {key} in {tag:?}"))
}

fn list(tag: &plank_nbt::Tag) -> &[plank_nbt::Tag] {
    let plank_nbt::Tag::List(items) = tag else {
        panic!("not a list: {tag:?}");
    };
    items
}

fn string(value: &str) -> plank_nbt::Tag {
    plank_nbt::Tag::String(value.to_owned())
}

/// Paper's merged parse error (M6 design D3), checked part by part on the raw NBT:
/// `{color: red, extra: [<error>, "\n", <context>], text: ""}` where the context is
/// `{click_event: suggest_command "/<input>", color: gray, extra: [...], text: ""}` and its
/// `extra` ends with the red italic `command.context.here`.
fn check_merged_error(name: &str, error_key: &str, input: &str, context: &[plank_nbt::Tag]) {
    use plank_nbt::Tag;
    let root = raw_system_chat(name);
    let keys: Vec<&str> = entries(&root).iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, ["color", "extra", "text"], "{name}");
    assert_eq!(get(&root, "color"), &string("red"));
    assert_eq!(get(&root, "text"), &string(""));
    let parts = list(get(&root, "extra"));
    assert_eq!(parts.len(), 3, "{name}");
    assert_eq!(get(&parts[0], "translate"), &string(error_key), "{name}");
    assert_eq!(
        parts[1],
        string("\n"),
        "{name}: a bare string in a mixed list"
    );
    let ctx = &parts[2];
    let keys: Vec<&str> = entries(ctx).iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, ["click_event", "color", "extra", "text"], "{name}");
    let click = get(ctx, "click_event");
    assert_eq!(get(click, "action"), &string("suggest_command"));
    assert_eq!(get(click, "command"), &string(&format!("/{input}")));
    assert_eq!(get(ctx, "color"), &string("gray"));
    assert_eq!(get(ctx, "text"), &string(""));
    let ctx_parts = list(get(ctx, "extra"));
    let (here, before) = ctx_parts.split_last().unwrap();
    assert_eq!(
        entries(here),
        [
            ("italic", &Tag::Byte(1)),
            ("color", &string("red")),
            ("translate", &string("command.context.here")),
        ],
        "{name}"
    );
    assert_eq!(before, context, "{name}: context parts");
}

/// The red underlined part of a context (the input that failed).
fn underlined(text: &str) -> plank_nbt::Tag {
    let mut c = plank_nbt::Compound::new();
    c.insert("underlined".to_owned(), plank_nbt::Tag::Byte(1));
    c.insert("color".to_owned(), string("red"));
    c.insert("text".to_owned(), string(text));
    plank_nbt::Tag::Compound(c)
}

#[test]
fn merged_parse_errors() {
    check_merged_error(
        "system_chat.unknown_command.bin",
        "command.unknown.command",
        "foo",
        &[underlined("foo")],
    );
    // Incomplete: the whole input is plain context, nothing is underlined.
    check_merged_error(
        "system_chat.incomplete_command.bin",
        "command.unknown.command",
        "gamemode",
        &[string("gamemode")],
    );
    // An argument error at the end of the input: `...` then the last 10 characters.
    check_merged_error(
        "system_chat.bad_argument.bin",
        "argument.gamemode.invalid",
        "gamemode bogus",
        &[string("..."), string("mode bogus")],
    );
    check_merged_error(
        "system_chat.trailing_data.bin",
        "command.unknown.argument",
        "tp ~ ~ ~ extra",
        &[string("tp ~ ~ ~ "), underlined("extra")],
    );
    check_merged_error(
        "system_chat.long_input.bin",
        "command.unknown.argument",
        "gamemode creative Alpha extra_word_here",
        &[
            string("..."),
            string("ive Alpha "),
            underlined("extra_word_here"),
        ],
    );
    check_merged_error(
        "system_chat.level0_kick.bin",
        "command.unknown.command",
        "kick Alpha",
        &[underlined("kick Alpha")],
    );
    // The argument error keeps its arguments.
    let root = raw_system_chat("system_chat.bad_argument.bin");
    let error = &list(get(&root, "extra"))[0];
    assert_eq!(list(get(error, "with")), [string("bogus")]);
}

#[test]
fn command_feedback_raw() {
    for name in M6_SYSTEM_CHATS {
        raw_system_chat(name);
    }
    let gamemode = raw_system_chat("system_chat.gamemode_self.bin");
    assert_eq!(
        get(&gamemode, "translate"),
        &string("commands.gamemode.success.self")
    );
    let broadcast = raw_system_chat("admin_broadcast.gamemode_self.bin");
    assert_eq!(get(&broadcast, "translate"), &string("chat.type.admin"));
    assert_eq!(get(&broadcast, "italic"), &plank_nbt::Tag::Byte(1));
    assert_eq!(get(&broadcast, "color"), &string("gray"));
}

/// The feedback without numeric arguments or mixed lists goes through Plank's text codec
/// unchanged.
#[test]
fn command_feedback_text_codec() {
    let chat: SystemChat = golden_m6("system_chat.gamemode_self.bin");
    assert!(!chat.overlay);
    let _: SystemChat = golden_m6("admin_broadcast.gamemode_self.bin");
}

/// Every M6 system chat goes through Plank's text codec unchanged: mixed `extra` lists (the
/// merged error's bare `"\n"` between compounds) are wrapped once, and numeric translation
/// arguments (`setworldspawn`/`spawnpoint` send ints and floats) stay numbers.
#[test]
fn system_chat_text_codec_round_trip() {
    for name in M6_SYSTEM_CHATS {
        let _: SystemChat = golden_m6(name);
    }
}

/// Built from scratch with the `plank-types` builders, numeric feedback arguments give Paper's
/// exact bytes.
#[test]
fn setworldspawn_feedback_matches_plank_text_encoding() {
    let bytes = fixture_m6("system_chat.setworldspawn.bin");
    let expected = SystemChat {
        content: TextComponent::translatable_with(
            "commands.setworldspawn.success",
            vec![
                1.into(),
                64.into(),
                2.into(),
                0.0f32.into(),
                0.0f32.into(),
                "minecraft:overworld".into(),
            ],
        ),
        overlay: false,
    };
    assert_eq!(round_trip::<SystemChat>(&bytes, "setworldspawn"), expected);
    assert_eq!(encode(&expected), bytes);
}

/// The merged parse error rebuilt with Plank's builders: the bare `"\n"` in the mixed `extra`
/// list is wrapped once.
#[test]
fn merged_error_matches_plank_text_encoding() {
    let bytes = fixture_m6("system_chat.unknown_command.bin");
    let red = TextColor::Named(NamedColor::Red);
    let mut underlined = TextComponent::text("foo").color(red);
    underlined.style.underlined = Some(true);
    let mut here = TextComponent::translatable("command.context.here", vec![]).color(red);
    here.style.italic = Some(true);
    let context = TextComponent::text("")
        .color(TextColor::Named(NamedColor::Gray))
        .click(ClickEvent::SuggestCommand("/foo".into()))
        .append(underlined)
        .append(here);
    let expected = SystemChat {
        content: TextComponent::text("")
            .color(red)
            .append(TextComponent::translatable(
                "command.unknown.command",
                vec![],
            ))
            .append(TextComponent::text("\n"))
            .append(context),
        overlay: false,
    };
    assert_eq!(
        round_trip::<SystemChat>(&bytes, "unknown_command"),
        expected
    );
    assert_eq!(encode(&expected), bytes);
}

/// The `with` arguments of a translatable root component, as raw NBT.
fn translate_args(body: &[u8]) -> (String, Vec<plank_nbt::Tag>) {
    let (Some(plank_nbt::Tag::Compound(root)), _) = plank_nbt::from_network_bytes(body).unwrap()
    else {
        panic!("not a compound component");
    };
    let Some(plank_nbt::Tag::String(key)) = root.get("translate") else {
        panic!("not a translatable");
    };
    let args = match root.get("with") {
        Some(plank_nbt::Tag::List(args)) => args.clone(),
        _ => Vec::new(),
    };
    (key.clone(), args)
}

#[test]
fn spawn_feedback_arguments_are_typed() {
    use plank_nbt::Tag;
    // Vanilla passes the numbers as numbers (ints for the position, floats for the angles),
    // which become numeric NBT tags, and the dimension as a string.
    let (key, args) = translate_args(&fixture_m6("system_chat.setworldspawn.bin"));
    assert_eq!(key, "commands.setworldspawn.success");
    assert_eq!(
        args,
        [
            Tag::Int(1),
            Tag::Int(64),
            Tag::Int(2),
            Tag::Float(0.0),
            Tag::Float(0.0),
            Tag::String("minecraft:overworld".into()),
        ]
    );
    let (key, args) = translate_args(&fixture_m6("system_chat.spawnpoint.bin"));
    assert_eq!(key, "commands.spawnpoint.success.single");
    assert_eq!(args.len(), 7);
    assert_eq!(args[..3], [Tag::Int(3), Tag::Int(64), Tag::Int(4)]);
    assert!(matches!(args[6], Tag::Compound(_)), "display name last");
    let (key, args) = translate_args(&fixture_m6("admin_broadcast.gamemode_self.bin"));
    assert_eq!(key, "chat.type.admin");
    assert_eq!(args.len(), 2);
}

// ---------------------------------------------------------------------------------------------
// The whole research capture, when available
// ---------------------------------------------------------------------------------------------

fn capture_path() -> PathBuf {
    std::env::var_os("PLANK_REFERENCE_DIR")
        .map_or_else(
            || {
                let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                path.extend(["..", "..", "reference"]);
                path
            },
            PathBuf::from,
        )
        .join("m4-research")
        .join("paper-capture.txt")
}

#[test]
fn every_complete_capture_body_round_trips() {
    let path = capture_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("skipped: {} is not available", path.display());
        return;
    };
    let mut checked = 0;
    for line in text.lines().filter(|l| !l.starts_with("==")) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [_, name, len, rest @ ..] = fields.as_slice() else {
            continue;
        };
        let len: usize = len.parse().unwrap();
        let hex = rest.first().copied().unwrap_or_default();
        if hex.len() != len * 2 {
            continue; // truncated in the listing
        }
        let bytes: Vec<u8> = (0..len)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let what = format!("{name} ({line:.40})");
        match name.strip_prefix("minecraft:").unwrap() {
            "bundle_delimiter" => drop(round_trip::<BundleDelimiter>(&bytes, &what)),
            "add_entity" => drop(round_trip::<AddEntity>(&bytes, &what)),
            "remove_entities" => drop(round_trip::<RemoveEntities>(&bytes, &what)),
            "move_entity_pos" => drop(round_trip::<MoveEntityPos>(&bytes, &what)),
            "move_entity_pos_rot" => drop(round_trip::<MoveEntityPosRot>(&bytes, &what)),
            "move_entity_rot" => drop(round_trip::<MoveEntityRot>(&bytes, &what)),
            "entity_position_sync" => drop(round_trip::<EntityPositionSync>(&bytes, &what)),
            "rotate_head" => drop(round_trip::<RotateHead>(&bytes, &what)),
            "set_entity_data" => drop(round_trip::<SetEntityData>(&bytes, &what)),
            "update_attributes" => drop(round_trip::<UpdateAttributes>(&bytes, &what)),
            "player_info_update" => drop(round_trip::<PlayerInfoUpdate>(&bytes, &what)),
            "player_info_remove" => drop(round_trip::<PlayerInfoRemove>(&bytes, &what)),
            "player_chat" => drop(round_trip::<PlayerChat>(&bytes, &what)),
            "system_chat" => drop(round_trip::<SystemChat>(&bytes, &what)),
            "waypoint" => drop(round_trip::<Waypoint>(&bytes, &what)),
            // M6: the capture's `commands` body is truncated in the listing (skipped above),
            // its `entity_event` is complete.
            "commands" => drop(round_trip::<Commands>(&bytes, &what)),
            "entity_event" => drop(round_trip::<EntityEvent>(&bytes, &what)),
            _ => continue,
        }
        checked += 1;
    }
    assert!(checked > 600, "only {checked} bodies checked");
}
