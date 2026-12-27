//! Golden tests of the M4 packets against bodies captured from Paper 26.3
//! (`tests/fixtures/26.3/m4/`, see the fixtures README), and of the M6 command packets
//! (`tests/fixtures/26.3/m6/`: trees at op levels 0, 2 and 4, suggestions, parse errors and
//! command feedback), and of the M7/M8 packets (`tests/fixtures/26.3/m7/`: block changes,
//! sounds, signs, menus, stacks with components, item entities, the recipe book and light
//! updates), and of the M9 packets (`tests/fixtures/26.3/m9/`: `neighbor_updates` debug events,
//! the ticking state and step packets of a frozen server, a note block's block event and sound),
//! and of the M9b packets (`tests/fixtures/26.3/m9b/`: the trail particles of an eyeblossom that
//! opens and one that closes), and of the M10 packets (`tests/fixtures/26.3/m10/`: health,
//! damage, effects, experience, respawn, explosions and the other living and combat packets,
//! captured by the W0b spikes).
//! Stacks are measured and decoded with `plank-items`; stacks whose component hashes Paper
//! accepted from the scripted client pin those hashes.
//!
//! Every fixture must decode into its packet struct and re-encode to the same bytes. A few are
//! also checked field by field, and the join message is rebuilt from scratch with the
//! `plank-types` builders to pin the text component encoding (Paper's NBT key order included).
//!
//! When the research capture is available (`PLANK_REFERENCE_DIR` or `reference/` in the
//! workspace), every complete body of a modelled packet in it is checked the same way.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]
#![allow(clippy::disallowed_methods, reason = "tests of the codec itself")]

use std::fmt::Debug;
use std::path::PathBuf;

use plank_data::GameVersion;
use plank_items::components::ComponentValue;
use plank_items::hash::component_hash;
use plank_items::wire::{Reader, decode_optional_stack, encode_optional_stack};
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_nbt::Tag;
use plank_protocol::packets::play::block::{level_event, sound_source};
use plank_protocol::packets::play::command::parser_id;
use plank_protocol::packets::play::explosion::explosion_sound;
use plank_protocol::packets::play::particles::particle_randomization;
use plank_protocol::packets::play::particles::particle_type;
use plank_protocol::packets::play::recipe::recipe_book_flags;
use plank_protocol::packets::play::{
    AddEntity, ArgumentParser, BundleDelimiter, ChatTypeBound, CommandNode, CommandNodeKind,
    CommandSuggestions, Commands, DebugEvent, EntityDataValue, EntityEvent, EntityPositionSync,
    FilterMask, MoveEntityPos, MoveEntityPosRot, MoveEntityRot, PlayerChat, PlayerInfoRemove,
    PlayerInfoUpdate, PositionPath, RemoveEntities, RotateHead, SetEntityData, SystemChat,
    TickingState, TickingStep, UpdateAttributes, VecDelta, Waypoint, WaypointData, WaypointId,
    WaypointOperation, debug_subscription,
};
use plank_protocol::packets::play::{
    AddTransientBlock, Cooldown, DamageEvent, Explode, HurtAnimation, PlayerCombatEnd,
    PlayerCombatEnter, PlayerCombatKill, ProjectilePower, RemoveMobEffect, Respawn, SetCamera,
    SetExperience, SetHealth, SoundEntity, TeleportEntity, UpdateMobEffect,
};
use plank_protocol::packets::play::{
    BlockChangedAck, BlockDestruction, BlockEntityData, BlockEvent, BlockUpdate, ContainerClose,
    ContainerSetContent, ContainerSetData, ContainerSetSlot, LevelEvent, LightUpdate, OpenScreen,
    OpenSignEditor, PlaceGhostRecipe, RecipeBookAdd, RecipeBookRemove, RecipeBookSettings,
    SectionBlocksUpdate, SetCursorItem, SetEntityMotion, SetEquipment, SetPlayerInventory,
    SignSide, Sound, SwingAnimation, TakeItemEntity, UpdateRecipes,
};
use plank_protocol::packets::play::{LevelParticles, ParticleOptions};
use plank_protocol::types::{EncodedStack, LpVec3, VarInt, install_component_value_length};
use plank_protocol::version::{VersionAdapter, VersionTranslate};
use plank_protocol::{Decode, Encode, decode_exact};
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};
use plank_types::{BlockPos, GameProfile, Identifier, SectionPos, TextComponent, Vec3};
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

/// [`round_trip`] as `version` encodes the bytes, for a packet whose wire form differs by
/// version: the captured bytes stay the golden.
fn round_trip_in<T: Decode + Encode + Debug>(version: GameVersion, bytes: &[u8], what: &str) -> T {
    use plank_protocol::types::{with_packet_encode_version, with_stack_decode_version};

    let value = with_stack_decode_version(Some(version), || decode_exact::<T>(bytes))
        .unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(
        with_packet_encode_version(Some(version), || encode(&value)),
        bytes,
        "{what}: re-encoding differs ({value:?})"
    );
    value
}

/// [`golden`] through [`round_trip_in`].
fn golden_in<T: Decode + Encode + Debug>(version: GameVersion, name: &str) -> T {
    round_trip_in(version, &fixture(name), name)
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
    let p: EntityPositionSync = golden_in(GameVersion::V26_3, "entity_position_sync.linear.bin");
    assert_eq!(
        p.position,
        PositionPath::Linear(Vec3::new(8.5, -60.0, -8.5))
    );
    assert!(!p.on_ground);
}

#[test]
fn entity_position_sync_stepped() {
    let p: EntityPositionSync = golden_in(GameVersion::V26_3, "entity_position_sync.stepped.bin");
    let PositionPath::Stepped { steps, .. } = &p.position else {
        panic!("expected a stepped path: {p:?}");
    };
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].tick_offset, VarInt(2));
    assert!(p.on_ground);
}

#[test]
fn move_entity_pos_player() {
    let p: MoveEntityPos = golden_in(GameVersion::V26_3, "move_entity_pos.player.bin");
    let VecDelta::Stepped { steps, .. } = &p.delta else {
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
    let p: MoveEntityPosRot = golden_in(GameVersion::V26_3, "move_entity_pos_rot.bin");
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

/// Decodes a 26.3 `commands` fixture into canonical parser ids and checks that re-encoding it
/// and translating back to 26.3 reproduces the captured bytes.
fn golden_commands_m6(name: &str) -> Commands {
    let bytes = fixture_m6(name);
    let mut input = bytes.as_slice();
    let mut tree = Commands::decode_for(GameVersion::V26_3, &mut input)
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(input.is_empty(), "{name}: trailing bytes");
    let adapter = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
    tree.translate(&adapter.ids_to_canonical())
        .unwrap_or_else(|e| panic!("{name}: translating: {e}"));
    let mut body = Vec::new();
    tree.encode(&mut body).unwrap();
    let mut full = Vec::new();
    VarInt(plank_protocol::ids::play::clientbound::COMMANDS)
        .encode(&mut full)
        .unwrap();
    full.extend_from_slice(&body);
    let back = adapter
        .clientbound(plank_protocol::State::Play, &full)
        .unwrap_or_else(|e| panic!("{name}: back to 26.3: {e}"));
    let (_, back_body) = plank_protocol::frame::split_packet_id(&back).unwrap();
    // The 26.3 tree comes back byte for byte: the adapter picks the merged 26.3 parser from
    // the registry each argument names.
    assert_eq!(back_body, bytes, "{name}: re-encoding differs");
    // The translated back tree is the same canonical tree (all fields preserved).
    let mut again_input = back_body;
    let mut again = Commands::decode_for(GameVersion::V26_3, &mut again_input).unwrap();
    assert!(
        again_input.is_empty(),
        "{name}: trailing bytes after re-encoding"
    );
    again.translate(&adapter.ids_to_canonical()).unwrap();
    assert_eq!(again, tree, "{name}: canonical tree changed");
    tree
}

/// The 26.3 name of registry entry `id` (captures are 26.3 wire bytes).
fn name_26_3(registry: &str, id: i32) -> Option<&'static str> {
    plank_data::translation::entry_name(registry, GameVersion::V26_3, id)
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
    let tree: Commands = golden_commands_m6("commands.op0.bin");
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
    let op2: Commands = golden_commands_m6("commands.op2.bin");
    let op4: Commands = golden_commands_m6("commands.op4.bin");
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
            // M10: the join's health and experience bars.
            "set_health" => drop(round_trip::<SetHealth>(&bytes, &what)),
            "set_experience" => drop(round_trip::<SetExperience>(&bytes, &what)),
            _ => continue,
        }
        checked += 1;
    }
    assert!(checked > 600, "only {checked} bodies checked");
}

// ---------------------------------------------------------------------------------------------
// M7/M8: block, inventory, recipe and light packets (`tests/fixtures/26.3/m7/`, Paper 26.3-252)
// ---------------------------------------------------------------------------------------------

/// The `ComponentValueLength` measure, read with the `plank-items` stream codecs (the same as
/// the testkit's `stacks::component_value_length`, repeated because the testkit depends on
/// this crate).
fn measure(component_type: i32, value: &[u8]) -> Option<usize> {
    // The captures are 26.3 wire: map the component type id to its canonical entry.
    let id = plank_data::translation::map_id(
        "minecraft:data_component_type",
        component_type,
        GameVersion::V26_3,
        GameVersion::V26_4,
    )?;
    let ty = ComponentType::from_raw(u32::try_from(id).ok()?)?;
    let mut reader = Reader::new(value);
    reader.nested(|r| ComponentValue::read_wire(ty, r)).ok()?;
    Some(value.len() - reader.remaining().len())
}

/// Installs [`measure`] for the `Decode` impls of stack-carrying packets (idempotent).
fn install_measure() {
    let _ = install_component_value_length(measure);
}

fn fixture_m7(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m7", name]);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn golden_m7<T: Decode + Encode + Debug>(name: &str) -> T {
    install_measure();
    round_trip(&fixture_m7(name), name)
}

/// Decodes a stack with `plank-items`, re-encodes it and decodes that again: the values must
/// be equal (stacks are compared as maps, design §4). The bytes may differ where Paper writes
/// NBT compounds in hash order: a styled `custom_name` comes back with its keys in another
/// order (`bold, color, text` from Paper).
fn item_stack(stack: &EncodedStack) -> ItemStack {
    // Translating a stack reads the registries its components reference (enchantments
    // and the like are synchronized registries from the official server jars).
    plank_mojang::testing::install_registries().expect("official server jar");
    // The captures are 26.3 wire: read them in that id space, then work in canonical ids.
    let translated = plank_items::translate::optional_stack(
        stack.as_bytes(),
        GameVersion::V26_3,
        GameVersion::V26_4,
    )
    .unwrap_or_else(|e| panic!("translating {:02x?}: {e}", stack.as_bytes()));
    let decoded = decode_optional_stack(&translated)
        .unwrap_or_else(|e| panic!("decoding {:02x?}: {e}", stack.as_bytes()));
    let encoded = encode_optional_stack(&decoded).unwrap();
    assert_eq!(
        decode_optional_stack(&encoded).unwrap(),
        decoded,
        "re-encoding {decoded:?}"
    );
    // Translating the re-encoded stack back to 26.3 and reading it again is stable too.
    let back =
        plank_items::translate::optional_stack(&encoded, GameVersion::V26_4, GameVersion::V26_3)
            .unwrap();
    let again =
        plank_items::translate::optional_stack(&back, GameVersion::V26_3, GameVersion::V26_4)
            .unwrap();
    assert_eq!(decode_optional_stack(&again).unwrap(), decoded);
    decoded
}

fn item(name: &str) -> i32 {
    i32::from(ItemId::from_name(name).unwrap().raw())
}

#[test]
fn m7_block_changed_ack() {
    let p: BlockChangedAck = golden_m7("block_changed_ack.bin");
    assert_eq!(p.sequence, VarInt(1));
}

#[test]
fn m7_block_update() {
    let p: BlockUpdate = golden_m7("block_update.stone.bin");
    assert_eq!(p.pos, BlockPos::new(0, -60, 2));
    assert_eq!(p.state, VarInt(1));
}

#[test]
fn m7_section_blocks_update() {
    let p: SectionBlocksUpdate = golden_m7("section_blocks_update.door.bin");
    assert_eq!(p.section, SectionPos::new(0, -4, 0));
    assert_eq!(p.changes.len(), 2);
    let lower = p.changes[1];
    assert_eq!((lower.x, lower.y, lower.z, lower.state), (2, 4, 2, 7270));
    let p: SectionBlocksUpdate = golden_m7("section_blocks_update.fill.bin");
    assert_eq!(p.changes.len(), 9);
    assert!(p.changes.iter().all(|c| c.state == 1 && c.y == 4));
}

#[test]
fn m7_sound_at_the_clicked_block() {
    // Stone placed on top of (0, -61, 2): Paper plays the sound at the centre of the clicked
    // block, not of the placed block (0, -60, 2).
    let p: Sound = golden_m7("sound.place_stone.bin");
    assert_eq!(p.source, VarInt(sound_source::BLOCKS));
    assert_eq!((p.x, p.y, p.z), (4, -484, 20));
    assert_eq!((p.volume, p.pitch), (1.0, 0.8));
}

#[test]
fn m7_sign_editor_and_block_entity_data() {
    let p: OpenSignEditor = golden_m7("open_sign_editor.bin");
    assert_eq!(p.pos, BlockPos::new(-2, -60, 2));
    assert_eq!(p.side, SignSide::Front);
    let p: BlockEntityData = golden_m7("block_entity_data.sign.bin");
    assert_eq!(p.pos, BlockPos::new(-2, -60, 2));
    assert_eq!(p.kind, VarInt(7));
    let Some(Tag::Compound(root)) = &p.data.0 else {
        panic!("no compound: {:?}", p.data);
    };
    let Some(Tag::Compound(front)) = root.get("front_text") else {
        panic!("no front_text");
    };
    let lines = ["Hello", "Plank", "", "M7"].map(|s| Tag::String(s.to_owned()));
    assert_eq!(front.get("messages"), Some(&Tag::List(lines.to_vec())));
}

#[test]
fn m7_build_limit_overlay() {
    let p: SystemChat = golden_m7("system_chat.build_too_high.bin");
    assert!(p.overlay);
}

#[test]
fn m7_level_events() {
    let p: LevelEvent = golden_m7("level_event.break_stone.bin");
    assert_eq!(p.event, level_event::PARTICLES_AND_SOUND_DESTROY_BLOCK);
    assert_eq!(
        (p.pos, p.data, p.global),
        (BlockPos::new(1, -60, 2), 1, false)
    );
    let p: LevelEvent = golden_m7("level_event.destroy_progress.bin");
    assert_eq!(p.event, level_event::PARTICLES_DESTROY_PROGRESS);
}

#[test]
fn m7_block_destruction() {
    let p: BlockDestruction = golden_m7("block_destruction.clear.bin");
    assert_eq!((p.entity_id, p.pos), (VarInt(1), BlockPos::new(3, -60, -3)));
    assert_eq!(p.progress, 255);
}

#[test]
fn m7_block_events() {
    let p: BlockEvent = golden_m7("block_event.chest_open.bin");
    assert_eq!(p.pos, BlockPos::new(-2, -60, -2));
    assert_eq!((p.b0, p.b1), (1, 1));
}

#[test]
fn m7_menus() {
    let p: OpenScreen = golden_m7("open_screen.chest.bin");
    assert_eq!((p.container_id, p.menu_type), (VarInt(1), VarInt(2)));
    let p: OpenScreen = golden_m7("open_screen.furnace.bin");
    assert_eq!(p.menu_type, VarInt(14));
    let p: ContainerClose = golden_m7("container_close.bin");
    assert_eq!(p.container_id, VarInt(3));
    let p: ContainerSetData = golden_m7("container_set_data.furnace.bin");
    assert_eq!((p.container_id, p.id, p.value), (VarInt(2), 0, 0));
}

#[test]
fn m7_container_contents() {
    let p: ContainerSetContent = golden_m7("container_set_content.join.bin");
    assert_eq!((p.container_id, p.state_id), (VarInt(0), VarInt(1)));
    assert_eq!(p.items.len(), 46);
    assert!(p.items.iter().all(EncodedStack::is_empty));

    let p: ContainerSetContent = golden_m7("container_set_content.chest.bin");
    assert_eq!((p.container_id, p.state_id), (VarInt(1), VarInt(1)));
    assert_eq!(p.items.len(), 63);
    assert_eq!(
        item_stack(&p.items[4]),
        ItemStack::of(ItemId::from_name("oak_log").unwrap(), 7)
    );
    assert_eq!(p.items[54].item_and_count(), Some((item("stone"), 64)));

    let p: ContainerSetSlot = golden_m7("container_set_slot.offhand.bin");
    assert_eq!((p.container_id, p.slot), (VarInt(0), 45));
    assert!(p.stack.is_empty());
}

/// Stacks with components whose `plank-items` hashes Paper accepted from the scripted client
/// (no resync after a pickup and a put back; `reference/m7-research/spikes.md`): the hashes
/// are pinned.
#[test]
fn m7_container_slots_with_components_and_verified_hashes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (name, component, hash) in [
        ("damage", "damage", 645_064_431),
        ("repair_cost", "repair_cost", -499_649_379),
        ("enchantments", "enchantments", -973_988_117),
        ("custom_name", "custom_name", -1_613_705_431),
        ("custom_name_styled", "custom_name", -1_162_475_386),
        ("lore", "lore", -1_658_253_650),
        ("unbreakable", "unbreakable", -982_207_288),
        ("max_stack_size", "max_stack_size", 1_769_065_625),
        ("rarity", "rarity", -292_715_907),
        ("dyed_color", "dyed_color", 603_347_239),
        ("custom_data", "custom_data", -615_292_321),
        (
            "enchantment_glint_override",
            "enchantment_glint_override",
            -1_019_818_302,
        ),
    ] {
        let file = format!("container_set_slot.{name}.bin");
        let p: ContainerSetSlot = golden_m7(&file);
        let stack = item_stack(&p.stack);
        let ty = ComponentType::from_name(component).unwrap();
        let value = stack
            .patch()
            .entry(ty)
            .flatten()
            .unwrap_or_else(|| panic!("{file}: no {component} in {stack:?}"));
        assert_eq!(component_hash(ty, value), Some(hash), "{file}");
    }
    // A removed component: the type alone.
    let p: ContainerSetSlot = golden_m7("container_set_slot.removed_food.bin");
    let stack = item_stack(&p.stack);
    assert_eq!(stack.patch().entry(ComponentType::FOOD), Some(None));
}

/// Stacks carrying component types of wave W2-E: until `plank-items` models a type, the
/// measure cannot delimit it and the packet does not decode; once it does, the stack must
/// round-trip exactly.
#[test]
fn m7_container_slots_with_w2e_components() {
    install_measure();
    for name in [
        "potion_contents",
        "attribute_modifiers",
        "written_book_content",
        "tool",
        "fireworks",
    ] {
        let file = format!("container_set_slot.{name}.bin");
        let bytes = fixture_m7(&file);
        let ty = ComponentType::from_name(name).unwrap();
        if ty.is_modelled() {
            let p: ContainerSetSlot = round_trip(&bytes, &file);
            let stack = item_stack(&p.stack);
            assert!(stack.patch().entry(ty).is_some(), "{file}: {stack:?}");
        } else {
            assert!(decode_exact::<ContainerSetSlot>(&bytes).is_err(), "{file}");
        }
    }
}

#[test]
fn m7_cursor_and_player_inventory() {
    let p: SetCursorItem = golden_m7("set_cursor_item.bin");
    assert_eq!(p.stack.item_and_count(), Some((item("stone"), 64)));
    let p: SetPlayerInventory = golden_m7("set_player_inventory.bin");
    assert_eq!(p.slot, VarInt(0));
    assert_eq!(p.stack.item_and_count(), Some((item("stone"), 64)));
}

#[test]
fn m7_equipment() {
    let p: SetEquipment = golden_m7("set_equipment.sword_damage.bin");
    assert_eq!(p.entries.len(), 1);
    let stack = item_stack(&p.entries[0].stack);
    assert_eq!(stack.damage(), 7);
}

#[test]
fn m7_item_entities() {
    let p: AddEntity = golden_m7("add_entity.item.bin");
    assert_eq!(
        name_26_3("minecraft:entity_type", p.entity_type.0),
        Some("minecraft:item")
    );
    let p: SetEntityData = golden_m7("set_entity_data.item.bin");
    assert_eq!(p.items[0].index, 8);
    let EntityDataValue::ItemStack(stack) = &p.items[0].value else {
        panic!("{p:?}");
    };
    let raw = item_stack(stack);
    assert_eq!(raw.item(), ItemId::from_name("dirt").unwrap());
    assert_eq!(raw.count(), 1);
    let _: SetEntityMotion = golden_m7("set_entity_motion.bin");
    let p: TakeItemEntity = golden_m7("take_item_entity.bin");
    assert_eq!(p.amount, VarInt(1));
    let _: RemoveEntities = golden_m7("remove_entities.item.bin");
}

#[test]
fn m7_swing_and_hand_swap_events() {
    let _: SwingAnimation = golden_m7("swing_animation.bin");
    let p: EntityEvent = golden_m7("entity_event.swap_hands.bin");
    assert_eq!(p.event, 55);
}

#[test]
fn m7_recipe_book() {
    let p: RecipeBookSettings = golden_m7("recipe_book_settings.bin");
    assert_eq!(p, RecipeBookSettings::default());
    let p: RecipeBookAdd = golden_m7("recipe_book_add.join.bin");
    assert!(p.replace && p.entries.is_empty());
    let p: RecipeBookAdd = golden_m7("recipe_book_add.crafting_table.bin");
    assert!(!p.replace);
    assert_eq!(p.entries.len(), 1);
    assert_eq!(p.entries[0].flags, recipe_book_flags::HIGHLIGHT);
    let p: RecipeBookAdd = golden_m7("recipe_book_add.stick.bin");
    assert_eq!(p.entries[0].contents.id, VarInt(1421));
    assert_eq!(
        p.entries[0].flags,
        recipe_book_flags::NOTIFICATION | recipe_book_flags::HIGHLIGHT
    );
    let p: RecipeBookRemove = golden_m7("recipe_book_remove.bin");
    assert_eq!(p.recipes, [VarInt(1421)]);
    let p: PlaceGhostRecipe = golden_m7("place_ghost_recipe.stick.bin");
    assert_eq!(p.container_id, VarInt(4));
    let p: UpdateRecipes = golden_m7("update_recipes.bin");
    assert_eq!(p.property_sets.len(), 9);
    assert_eq!(p.stonecutter.len(), 351);
}

#[test]
fn m7_light_update() {
    // Block light of a glowstone placed in border chunk (5, 0) reaching chunk (5, -1): one
    // block-light array for light section 1 (section y -4), no sky light, no empty masks.
    let p: LightUpdate = golden_m7("light_update.neighbour.bin");
    assert_eq!((p.x, p.z), (VarInt(5), VarInt(-1)));
    assert!(p.light.sky_light.is_empty());
    assert!(p.light.sky_mask.is_empty());
    assert!(p.light.block_mask.get(1));
    assert_eq!(p.light.block_light.len(), 1);
    assert_eq!(p.light.block_light[0].0.len(), 2048);
}

// ---------------------------------------------------------------------------------------------
// M9: debug, tick and note block packets (`tests/fixtures/26.3/m9/`, Paper 26.3-256)
// ---------------------------------------------------------------------------------------------

fn golden_m9<T: Decode + Encode + Debug>(name: &str) -> T {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m9", name]);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    round_trip(&bytes, name)
}

#[test]
fn m9_debug_event_neighbor_updates() {
    // A lever click traced between ticks: the west target of the lever's six-neighbour entry.
    let p: DebugEvent = golden_m9("debug_event.neighbor_update.click.bin");
    assert_eq!(p.subscription(), debug_subscription::NEIGHBOR_UPDATES);
    assert_eq!(p.neighbor_update_pos(), Some(BlockPos::new(1, -60, -3)));
    assert_eq!(p, DebugEvent::neighbor_update(BlockPos::new(1, -60, -3)));
    // A repeater tick in a step: the lamp in front of it.
    let p: DebugEvent = golden_m9("debug_event.neighbor_update.tick.bin");
    assert_eq!(p.neighbor_update_pos(), Some(BlockPos::new(4, -60, 12)));
}

#[test]
fn m9_ticking_packets() {
    let p: TickingState = golden_m9("ticking_state.frozen.bin");
    assert_eq!(
        p,
        TickingState {
            tick_rate: 20.0,
            frozen: true
        }
    );
    let p: TickingStep = golden_m9("ticking_step.join.bin");
    assert_eq!(p.steps, VarInt(0));
    let p: TickingStep = golden_m9("ticking_step.step.bin");
    assert_eq!(p.steps, VarInt(1));
}

#[test]
fn m9_note_block_event_and_sound() {
    let p: BlockEvent = golden_m9("block_event.note_block.bin");
    assert_eq!(p.pos, BlockPos::new(-2, -60, 2));
    assert_eq!((p.b0, p.b1), (0, 0));
    assert_eq!(
        name_26_3("minecraft:block", p.block.0),
        Some("minecraft:note_block")
    );
    let p: Sound = golden_m9("sound.note_block.bin");
    let plank_protocol::packets::play::SoundEventRef::Registry(id) = p.sound else {
        panic!("{p:?}");
    };
    assert_eq!(
        name_26_3("minecraft:sound_event", id),
        Some("minecraft:block.note_block.basedrum")
    );
    assert_eq!(p.source, VarInt(sound_source::RECORDS));
    assert_eq!((p.x, p.y, p.z), (-12, -476, 20));
    assert_eq!(p.volume, 3.0);
    // Note 1: 2^((1 - 12) / 12) computed in double precision and rounded to a float once
    // (0.5297316); `f32::powf` gives 0.5297315 on the test host.
    #[allow(clippy::cast_possible_truncation)]
    let pitch = 2f64.powf(-11.0 / 12.0) as f32;
    assert_eq!(p.pitch, pitch);
}

// ---------------------------------------------------------------------------------------------
// M9b: the eyeblossom's trail particle (`tests/fixtures/26.3/m9b/`, Paper 26.3-257)
// ---------------------------------------------------------------------------------------------

/// Decodes a 26.3 `level_particles` fixture: its particle id is mapped from 26.3 to canonical
/// before decoding, and re-encoding translated back to 26.3 must reproduce the bytes.
fn golden_m9b(name: &str) -> LevelParticles {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m9b", name]);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut input = bytes.as_slice();
    let old_id = VarInt::decode(&mut input).unwrap().0;
    let new_id = plank_data::translation::map_id(
        "minecraft:particle_type",
        old_id,
        GameVersion::V26_3,
        GameVersion::V26_4,
    )
    .unwrap_or_else(|| panic!("{name}: particle {old_id} has no canonical id"));
    let mut canonical = Vec::new();
    VarInt(new_id).encode(&mut canonical).unwrap();
    canonical.extend_from_slice(input);
    let packet =
        decode_exact::<LevelParticles>(&canonical).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut encoded = Vec::new();
    packet.encode(&mut encoded).unwrap();
    assert_eq!(encoded, canonical, "{name}: re-encoding differs");
    let mut out = Vec::new();
    VarInt(old_id).encode(&mut out).unwrap();
    out.extend_from_slice(&encoded[1..]);
    assert_eq!(out, bytes, "{name}: 26.3 round trip");
    packet
}

/// Checks an eyeblossom's trail at the centre of `block`: one particle, no spread or speed, the
/// default randomization, and a target that is the centre moved by a velocity (x and z in
/// [-0.5, 0.5), y in [1, 2)) over a lifetime in [0.5, 1.5) whose 20-tick floor is the duration.
fn check_eyeblossom_trail(p: &LevelParticles, block: (i32, i32, i32), color: i32, duration: i32) {
    let ParticleOptions::Trail(trail) = p.particle else {
        panic!("not a trail: {p:?}");
    };
    assert_eq!(
        plank_items::registry::entry_of(
            "minecraft:particle_type",
            u32::try_from(p.particle.type_id()).unwrap()
        ),
        Some("minecraft:trail")
    );
    let centre = (
        f64::from(block.0) + 0.5,
        f64::from(block.1) + 0.5,
        f64::from(block.2) + 0.5,
    );
    assert_eq!((p.x, p.y, p.z), centre);
    assert_eq!(trail.color, color);
    assert_eq!(trail.duration, VarInt(duration));
    // The lifetime l satisfies floor(20 l) = duration.
    let low = f64::from(duration) / 20.0;
    let high = f64::from(duration + 1) / 20.0;
    let (dx, dy, dz) = (
        trail.target.x - p.x,
        trail.target.y - p.y,
        trail.target.z - p.z,
    );
    assert!(dy >= low && dy < 2.0 * high, "{dy}");
    assert!(
        dx.abs() <= 0.5 * high && dz.abs() <= 0.5 * high,
        "{dx} {dz}"
    );
    // Everything else is what `LevelParticles::single` writes.
    assert_eq!(
        *p,
        LevelParticles::single(p.particle.clone(), centre.0, centre.1, centre.2)
    );
    assert_eq!(p.randomization, VarInt(particle_randomization::DEFAULT));
}

#[test]
fn m9b_level_particles_eyeblossom() {
    // A closed eyeblossom at (4, -59, 2) opening on a random tick at time 12600.
    let p: LevelParticles = golden_m9b("level_particles.eyeblossom_open.bin");
    check_eyeblossom_trail(&p, (4, -59, 2), 0x00FC_7812, 21);
    // An open eyeblossom at (4, -60, 7) closing on a random tick at time 23500.
    let p: LevelParticles = golden_m9b("level_particles.eyeblossom_close.bin");
    check_eyeblossom_trail(&p, (4, -60, 7), 0x005F_5F5F, 22);
}

// ---------------------------------------------------------------------------------------------
// M10: living, combat and explosion packets (`tests/fixtures/26.3/m10/x<N>/`, captured by W0b)
// ---------------------------------------------------------------------------------------------

/// The registry ids the M10 packet modules hard-code match the 26.3 registries.
#[test]
fn m10_registry_ids_match_the_registries() {
    let particle = |id: i32| {
        plank_items::registry::entry_of("minecraft:particle_type", u32::try_from(id).unwrap())
    };
    for (id, name) in [
        (particle_type::CRIT, "minecraft:crit"),
        (
            particle_type::DAMAGE_INDICATOR,
            "minecraft:damage_indicator",
        ),
        (particle_type::ENCHANTED_HIT, "minecraft:enchanted_hit"),
        (
            particle_type::EXPLOSION_EMITTER,
            "minecraft:explosion_emitter",
        ),
        (particle_type::EXPLOSION, "minecraft:explosion"),
        (particle_type::GUST, "minecraft:gust"),
        (
            particle_type::GUST_EMITTER_LARGE,
            "minecraft:gust_emitter_large",
        ),
        (
            particle_type::GUST_EMITTER_SMALL,
            "minecraft:gust_emitter_small",
        ),
        (particle_type::TRAIL, "minecraft:trail"),
        (particle_type::POOF, "minecraft:poof"),
        (particle_type::SMOKE, "minecraft:smoke"),
        (particle_type::SWEEP_ATTACK, "minecraft:sweep_attack"),
    ] {
        assert_eq!(particle(id), Some(name), "particle {id}");
    }
    assert_eq!(
        plank_items::registry::entry_of(
            "minecraft:sound_event",
            u32::try_from(explosion_sound::GENERIC_EXPLODE).unwrap()
        ),
        Some("minecraft:entity.generic.explode")
    );
}

/// Every body under `tests/fixtures/26.3/m10/` (any depth), with the packet name its file name
/// starts with (`<packet>.<case>.bin`).
fn m10_fixtures() -> Vec<(String, PathBuf)> {
    captured_bodies("m10")
}

/// Every body under `tests/fixtures/26.3/<folder>/` (any depth), with the packet name its file
/// name starts with (`<packet>.<case>.bin`), sorted.
fn captured_bodies(folder: &str) -> Vec<(String, PathBuf)> {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    dir.extend(["..", "..", "tests", "fixtures", "26.3", folder]);
    let mut found = Vec::new();
    let mut stack = vec![dir];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            let Some(file) = path.file_name().and_then(|f| f.to_str()) else {
                continue;
            };
            let packet = file.split('.').next().unwrap_or_default().to_owned();
            found.push((packet, path));
        }
    }
    found.sort();
    found
}

/// Decodes and re-encodes one M10 body when its packet is modelled; `false` otherwise.
fn m10_round_trip(packet: &str, bytes: &[u8], what: &str) -> bool {
    match packet {
        "set_health" => drop(round_trip::<SetHealth>(bytes, what)),
        "set_experience" => drop(round_trip::<SetExperience>(bytes, what)),
        "damage_event" => drop(round_trip::<DamageEvent>(bytes, what)),
        "hurt_animation" => drop(round_trip::<HurtAnimation>(bytes, what)),
        "entity_event" => drop(round_trip::<EntityEvent>(bytes, what)),
        "player_combat_kill" => drop(round_trip::<PlayerCombatKill>(bytes, what)),
        "player_combat_enter" => drop(round_trip::<PlayerCombatEnter>(bytes, what)),
        "player_combat_end" => drop(round_trip::<PlayerCombatEnd>(bytes, what)),
        "respawn" => drop(round_trip::<Respawn>(bytes, what)),
        "update_mob_effect" => drop(round_trip::<UpdateMobEffect>(bytes, what)),
        "remove_mob_effect" => drop(round_trip::<RemoveMobEffect>(bytes, what)),
        "explode" => drop(round_trip::<Explode>(bytes, what)),
        "add_transient_block" => drop(round_trip::<AddTransientBlock>(bytes, what)),
        "teleport_entity" => drop(round_trip::<TeleportEntity>(bytes, what)),
        "cooldown" => drop(round_trip::<Cooldown>(bytes, what)),
        "set_camera" => drop(round_trip::<SetCamera>(bytes, what)),
        "sound_entity" => drop(round_trip::<SoundEntity>(bytes, what)),
        "projectile_power" => drop(round_trip::<ProjectilePower>(bytes, what)),
        "level_particles" => drop(round_trip::<LevelParticles>(bytes, what)),
        "set_entity_motion" => drop(round_trip::<SetEntityMotion>(bytes, what)),
        "set_entity_data" => drop(round_trip::<SetEntityData>(bytes, what)),
        "update_attributes" => drop(round_trip::<UpdateAttributes>(bytes, what)),
        "add_entity" => drop(round_trip::<AddEntity>(bytes, what)),
        "remove_entities" => drop(round_trip::<RemoveEntities>(bytes, what)),
        "take_item_entity" => drop(round_trip::<TakeItemEntity>(bytes, what)),
        "system_chat" => drop(round_trip::<SystemChat>(bytes, what)),
        "sound" => drop(round_trip::<Sound>(bytes, what)),
        "level_event" => drop(round_trip::<LevelEvent>(bytes, what)),
        "game_event" => drop(round_trip::<plank_protocol::packets::play::GameEvent>(
            bytes, what,
        )),
        _ => return false,
    }
    true
}

#[test]
fn m10_every_captured_body_round_trips() {
    install_measure();
    let mut seen = std::collections::BTreeSet::new();
    for (packet, path) in m10_fixtures() {
        let bytes = std::fs::read(&path).unwrap();
        if m10_round_trip(&packet, &bytes, &path.display().to_string()) {
            seen.insert(packet);
        }
    }
    // The packets every M10 death, hurt, effect and explosion scenario produces.
    for packet in [
        "set_health",
        "damage_event",
        "hurt_animation",
        "entity_event",
        "player_combat_kill",
        "respawn",
        "update_mob_effect",
        "remove_mob_effect",
        "set_experience",
        "explode",
    ] {
        assert!(
            seen.contains(packet),
            "no M10 capture of {packet} ({seen:?})"
        );
    }
}

/// M10b W0: the projectile, shield, mace and spear spike captures (`m10b/x1`, `m10b/x2`).
#[test]
fn m10b_every_captured_body_round_trips() {
    install_measure();
    let mut seen = std::collections::BTreeSet::new();
    for (packet, path) in captured_bodies("m10b") {
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            m10_round_trip(&packet, &bytes, &path.display().to_string()),
            "{} has no round trip",
            path.display()
        );
        seen.insert(packet);
    }
    for packet in [
        "add_entity",
        "cooldown",
        "projectile_power",
        "sound_entity",
        "damage_event",
        "game_event",
    ] {
        assert!(
            seen.contains(packet),
            "no M10b capture of {packet} ({seen:?})"
        );
    }
}

#[test]
fn m10_explode_captures_use_the_default_block_particles() {
    let found: Vec<PathBuf> = m10_fixtures()
        .into_iter()
        .filter(|(packet, _)| packet == "explode")
        .map(|(_, path)| path)
        .collect();
    assert!(!found.is_empty(), "no explode capture");
    for path in found {
        let p: Explode = round_trip_in(
            GameVersion::V26_3,
            &std::fs::read(&path).unwrap(),
            &path.display().to_string(),
        );
        // A TNT explosion: the generic sound, poof and smoke, and one of the two particles.
        assert_eq!(
            p.block_particles,
            Explode::default_block_particles().to_vec()
        );
        let Some(plank_protocol::packets::play::SoundEventRef::Registry(id)) = p.explosion_sound
        else {
            panic!("sound is not a registry holder: {:?}", p.explosion_sound);
        };
        assert_eq!(
            name_26_3("minecraft:sound_event", id),
            Some("minecraft:entity.generic.explode")
        );
        assert!(
            p.explosion_particle == Some(ParticleOptions::EXPLOSION_EMITTER)
                || p.explosion_particle == Some(ParticleOptions::EXPLOSION),
            "{p:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// M11c2: the boss bar (`boss_event`, following the official codec; no Paper capture yet)
// ---------------------------------------------------------------------------------------------

/// The boss bar has no Paper capture in W0 (no boss is spawned), so the golden bodies are
/// following `ClientboundBossEventPacket`'s codec: the UUID, the operation type and the
/// operation's payload (`ADD` name/progress/color/overlay/flags, the enum ordinals as
/// `VarInt`s).
#[test]
fn m11c2_boss_event_layouts() {
    use plank_protocol::packets::play::{
        BossBarColor, BossBarOverlay, BossEvent, BossEventOperation,
    };
    let uuid = Uuid::from_u128(0x2c52_9f98_76bc_3d80_aef8_9634_b44a_ee4b);
    let id = uuid.as_bytes();
    // A plain text component: a network NBT string tag, an empty name, then the text.
    let text = |text: &str| {
        let mut nbt = vec![8, 0, u8::try_from(text.len()).unwrap()];
        nbt.extend_from_slice(text.as_bytes());
        nbt
    };
    let body = |operation: BossEventOperation, tail: Vec<u8>| {
        let mut expected = id.to_vec();
        expected.extend_from_slice(&tail);
        assert_eq!(
            encode(&BossEvent {
                id: uuid,
                operation
            }),
            expected
        );
    };
    body(
        BossEventOperation::Add {
            name: TextComponent::text("Boss"),
            progress: 0.75,
            color: BossBarColor::Purple,
            overlay: BossBarOverlay::Progress,
            darken_screen: true,
            play_boss_music: false,
            create_world_fog: true,
        },
        {
            let mut tail = vec![0];
            tail.extend(text("Boss"));
            tail.extend_from_slice(&0.75f32.to_be_bytes());
            tail.extend_from_slice(&[5, 0, 5]);
            tail
        },
    );
    body(BossEventOperation::Remove, vec![1]);
    body(BossEventOperation::UpdateProgress(0.5), {
        let mut tail = vec![2];
        tail.extend_from_slice(&0.5f32.to_be_bytes());
        tail
    });
    body(
        BossEventOperation::UpdateName(TextComponent::text("Hi")),
        [&[3][..], &text("Hi")].concat(),
    );
    body(
        BossEventOperation::UpdateStyle {
            color: BossBarColor::Red,
            overlay: BossBarOverlay::Notched20,
        },
        vec![4, 2, 4],
    );
    body(
        BossEventOperation::UpdateProperties {
            darken_screen: false,
            play_boss_music: true,
            create_world_fog: true,
        },
        vec![5, 6],
    );
    // The whole packet carries the boss_event id first.
    let bytes = plank_protocol::encode_packet(&BossEvent::remove(uuid)).unwrap();
    assert_eq!(bytes[0], 10);
    assert_eq!(bytes[1..].to_vec(), [id.as_slice(), &[1]].concat());
}
