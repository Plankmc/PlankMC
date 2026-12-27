//! `/setblock <pos> <block> [destroy|keep|replace|strict]` (level 2; vanilla
//! `SetBlockCommand`).
//!
//! The position must be in a loaded chunk (`argument.pos.unloaded`) and inside the build height
//! (`argument.pos.outofworld`). `keep` only places into air; `destroy` first breaks the block
//! like a player would (particles and sound, drops) and then places unless both the old and the
//! new block are air. The block is placed through the block world with vanilla's flags:
//! clients, no block-entity side effects of the replaced block (`2 | 256`), and its shape is
//! first fitted to its neighbours; `strict` places it as given with no side effects at all
//! (`2 | 816`). Unless `strict`, the neighbours are then told the block changed
//! (`updateNeighboursOnBlockSet`). Nothing placed fails with `commands.setblock.failed` (for
//! instance the same state again); otherwise `commands.setblock.success` (x, y, z) is
//! broadcast to ops and the result is 1.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::loot::drops::discard_locked_stacks;
use plank_game::world::flags::{UPDATE_LIMIT, UpdateFlags};
use plank_game::world::{BlockWorld, destroy_block, update_neighbours_on_block_set};
use plank_types::BlockPos;
use plank_types::text::{TextComponent, TranslationArg};

use crate::game::commands::arguments::{
    BlockInput, BlockPosArgument, BlockStateArgument, Coordinates,
};
use crate::game::commands::command_error_key;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Context, Exec};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// How `/setblock` treats the block already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Replace it (`replace`, the default, and `strict`).
    Replace,
    /// Only place into air (`keep`).
    Keep,
    /// Break it first (`destroy`).
    Destroy,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let mode = |registry: &mut CommandRegistry, name: &str, mode: Mode, strict: bool| {
        literal(name).runs(registry, move |context, exec| {
            set_block(context, exec, mode, strict)
        })
    };
    let destroy = mode(registry, "destroy", Mode::Destroy, false);
    let keep = mode(registry, "keep", Mode::Keep, false);
    let replace = mode(registry, "replace", Mode::Replace, false);
    let strict = mode(registry, "strict", Mode::Replace, true);
    let block = argument("block", BlockStateArgument)
        .runs(registry, |context, exec| {
            set_block(context, exec, Mode::Replace, false)
        })
        .then(destroy)
        .then(keep)
        .then(replace)
        .then(strict);
    let node = literal("setblock")
        .requires(Requirement::Level(LEVEL))
        .then(argument("pos", BlockPosArgument).then(block));
    registry.register(node);
}

/// `BlockPosArgument.getLoadedBlockPos(context, name)`: the position's chunk must be loaded
/// and held by a ticket (`hasChunkAt`), in the level the command runs in.
pub(super) fn loaded_block_pos(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<BlockPos, CommandSyntaxError> {
    let coordinates = *context.argument::<Coordinates>(name)?;
    let source = exec.source().clone();
    let pos = coordinates.block_pos(&source, &StateWorld::new(exec.state()));
    if !exec.state().world.chunks.is_held(pos.chunk()) {
        return Err(BlockPosArgument::not_loaded());
    }
    let world = exec.state().level_blocks();
    if !world.in_world_bounds(pos) {
        return Err(BlockPosArgument::out_of_world());
    }
    Ok(pos)
}

/// The flags commands place blocks with: clients, and either no block-entity side effects
/// (`2 | 256`) or, `strict`, no side effects at all (`2 | 816`).
pub(super) fn place_flags(strict: bool) -> UpdateFlags {
    UpdateFlags::CLIENTS
        | if strict {
            UpdateFlags::SKIP_ALL_SIDE_EFFECTS
        } else {
            UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS
        }
}

fn failed() -> CommandSyntaxError {
    command_error_key("commands.setblock.failed", Vec::new())
}

fn set_block(context: &Context, exec: &mut Exec<'_>, mode: Mode, strict: bool) -> CommandOutcome {
    let pos = loaded_block_pos(context, exec, "pos")?;
    let input = context.argument::<BlockInput>("block")?.clone();
    place(exec, pos, &input, mode, strict)?;
    exec.success(
        TextComponent::translatable_with(
            "commands.setblock.success",
            vec![
                TranslationArg::Int(pos.x),
                TranslationArg::Int(pos.y),
                TranslationArg::Int(pos.z),
            ],
        ),
        true,
    );
    Ok(1.into())
}

/// The block work of `setBlock`.
fn place(
    exec: &mut Exec<'_>,
    pos: BlockPos,
    input: &BlockInput,
    mode: Mode,
    strict: bool,
) -> Result<(), CommandSyntaxError> {
    // Vanilla refuses before looking at the mode: nothing is destroyed in a debug level.
    if exec.state().world.is_debug() {
        return Err(failed());
    }
    let mut world = exec.state().level_blocks();
    if mode == Mode::Keep && !plank_data::blocks::is_air(world.state(pos)) {
        return Err(failed());
    }
    let place_needed = if mode == Mode::Destroy {
        discard_locked_stacks(&mut world, pos);
        destroy_block(&mut world, pos, true, None, UPDATE_LIMIT);
        !plank_data::blocks::is_air(input.state) || !plank_data::blocks::is_air(world.state(pos))
    } else {
        true
    };
    let old = world.state(pos);
    if place_needed && !input.place(&mut world, pos, place_flags(strict)) {
        return Err(failed());
    }
    if !strict {
        update_neighbours_on_block_set(&mut world, pos, old);
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod test_support {
    //! A running server with one op player for the block and item command tests.

    use std::sync::Arc;
    use std::time::Instant;

    use plank_ports::testing::MemoryStorage;
    use plank_ports::{JoinRequest, NameAndId, Outbound, SpawnPoint, WorldInfo};
    use plank_protocol::Decode;
    use plank_protocol::packets::play::SystemChat;
    use plank_protocol::types::VarInt;
    use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, TextComponent};

    use crate::game::tests::{Channel, Recorder, pump, state_with};
    use crate::game::{Inbound, ServerState};

    /// The server, its storage and inbox, and the op player's (connection 1, `Alex`) packets.
    pub struct Server {
        pub state: ServerState,
        pub storage: Arc<MemoryStorage>,
        pub channel: Channel,
        pub alex: Recorder,
    }

    fn info() -> WorldInfo {
        plank_mojang::testing::install_registries().expect("official server jar");
        WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        )
    }

    /// A server with `Alex` (connection 1) joined, an op at level 4, the chunks around spawn
    /// loaded (empty: air everywhere) and the recorded packets cleared.
    pub fn server() -> Server {
        let (mut state, storage, channel) = state_with(2, |_| {}, info());
        let alex = join(&mut state, &storage, &channel, 1, "Alex");
        for _ in 0..2 {
            pump(&mut state, &storage, &channel);
            state.tick(Instant::now());
        }
        assert!(state.players[&1].is_chunk_sent(ChunkPos::new(0, 0)));
        assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
        alex.0.lock().unwrap().clear();
        Server {
            state,
            storage,
            channel,
            alex,
        }
    }

    /// Joins another player.
    pub fn join(
        state: &mut ServerState,
        storage: &MemoryStorage,
        channel: &Channel,
        connection: u64,
        name: &str,
    ) -> Recorder {
        let recorder = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(name),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(recorder.clone()),
            }),
            Instant::now(),
        );
        pump(state, storage, channel);
        recorder
    }

    impl Server {
        /// Runs `command` as `Alex`.
        pub fn run(&mut self, command: &str) {
            self.state.player_command(1, command);
        }

        /// The system chat components `Alex` received, then clears the recording.
        pub fn chats(&self) -> Vec<TextComponent> {
            let mut recorded = self.alex.0.lock().unwrap();
            let chats = recorded
                .iter()
                .filter_map(|m| match m {
                    Outbound::Packet(bytes) => {
                        let mut body: &[u8] = bytes;
                        let id = VarInt::decode(&mut body).ok()?.0;
                        (id == plank_protocol::ids::play::clientbound::SYSTEM_CHAT)
                            .then(|| SystemChat::decode(&mut body).ok())
                            .flatten()
                            .map(|chat| chat.content)
                    }
                    _ => None,
                })
                .collect();
            recorded.clear();
            chats
        }

        /// The translation key of the only chat `Alex` received.
        pub fn only_key(&self) -> String {
            let chats = self.chats();
            assert_eq!(chats.len(), 1, "{chats:?}");
            key(&chats[0])
        }

        /// The state at `pos`.
        pub fn block(&mut self, pos: BlockPos) -> u16 {
            use plank_game::world::BlockWorld;
            self.state.level_blocks().state(pos)
        }
    }

    /// A failure's message: failures arrive wrapped (`empty().append(message)`, red), parse
    /// errors as `empty()` with the message, a newline and the context.
    fn unwrap(component: &TextComponent) -> &TextComponent {
        match (&component.content, component.extra.as_slice()) {
            (plank_types::text::Content::Text(text), [inner, ..]) if text.is_empty() => inner,
            _ => component,
        }
    }

    /// The translation key of a component, a failure's unwrapped (empty for literal text).
    pub fn key(component: &TextComponent) -> String {
        match &unwrap(component).content {
            plank_types::text::Content::Translatable { key, .. } => key.clone(),
            _ => String::new(),
        }
    }

    /// The translation arguments of a component (a failure's unwrapped), rendered.
    pub fn args(component: &TextComponent) -> Vec<String> {
        match &unwrap(component).content {
            plank_types::text::Content::Translatable { args, .. } => args
                .iter()
                .map(crate::game::commands::feedback::render_arg)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The default state of `name`.
    pub fn state_of(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use plank_game::world::BlockWorld;
    use plank_game::world::events::WorldEvent;
    use plank_types::BlockPos;

    use super::test_support::{args, server, state_of};

    #[test]
    fn places_and_reports_the_position() {
        let mut server = server();
        server.run("setblock 1 -60 2 stone");
        let chats = server.chats();
        assert_eq!(chats.len(), 1);
        assert_eq!(
            super::test_support::key(&chats[0]),
            "commands.setblock.success"
        );
        assert_eq!(args(&chats[0]), ["1", "-60", "2"]);
        assert_eq!(
            server.block(BlockPos::new(1, -60, 2)),
            state_of("minecraft:stone")
        );
        // The same state again places nothing.
        server.run("setblock 1 -60 2 stone replace");
        assert_eq!(server.only_key(), "commands.setblock.failed");
    }

    #[test]
    fn properties_and_relative_positions() {
        let mut server = server();
        let feet = server.state.players[&1].pos();
        server.run("setblock ~1 ~ ~ oak_stairs[facing=east,half=top]");
        assert_eq!(server.only_key(), "commands.setblock.success");
        #[allow(clippy::cast_possible_truncation)]
        let pos = BlockPos::new(
            feet.x.floor() as i32 + 1,
            feet.y.floor() as i32,
            feet.z.floor() as i32,
        );
        let state = server.block(pos);
        assert_eq!(
            plank_data::blocks::property_of(state, "facing"),
            Some("east")
        );
        assert_eq!(plank_data::blocks::property_of(state, "half"), Some("top"));
    }

    #[test]
    fn keep_only_places_into_air() {
        let mut server = server();
        server.run("setblock 0 -59 0 dirt keep");
        assert_eq!(server.only_key(), "commands.setblock.success");
        server.run("setblock 0 -59 0 stone keep");
        assert_eq!(server.only_key(), "commands.setblock.failed");
        assert_eq!(
            server.block(BlockPos::new(0, -59, 0)),
            state_of("minecraft:dirt")
        );
    }

    #[test]
    fn destroy_breaks_with_particles_and_drops_first() {
        let mut server = server();
        server.run("setblock 2 -60 2 glass");
        server.chats();
        server
            .state
            .block_changes
            .context
            .events
            .drain()
            .for_each(drop);
        server.run("setblock 2 -60 2 stone destroy");
        assert_eq!(server.only_key(), "commands.setblock.success");
        let events: Vec<_> = server.state.block_changes.context.events.drain().collect();
        assert!(
            matches!(
                events.first(),
                Some(WorldEvent::LevelEvent { event: 2001, .. })
            ),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WorldEvent::DropResources { .. })),
            "{events:?}"
        );
        assert_eq!(
            server.block(BlockPos::new(2, -60, 2)),
            state_of("minecraft:stone")
        );
        // Destroying air into air places nothing and still succeeds.
        server.run("setblock 3 -60 3 air destroy");
        assert_eq!(server.only_key(), "commands.setblock.success");
    }

    #[test]
    fn block_entity_data_is_merged() {
        let mut server = server();
        server.run("setblock 0 -60 3 chest{CustomName:\"Box\"}");
        assert_eq!(server.only_key(), "commands.setblock.success");
        {
            let world = server.state.level_blocks();
            let entity = world.block_entity(BlockPos::new(0, -60, 3)).unwrap();
            assert!(entity.nbt.get("CustomName").is_some());
            assert_eq!(entity.nbt.string("id"), Some("minecraft:chest"));
        }
        // Data alone changes the block entity: success with the same state.
        server.run("setblock 0 -60 3 chest{CustomName:\"Other\"}");
        assert_eq!(server.only_key(), "commands.setblock.success");
        server.run("setblock 0 -60 3 chest{CustomName:\"Other\"}");
        assert_eq!(server.only_key(), "commands.setblock.failed");
    }

    #[test]
    fn new_block_entities_get_vanilla_default_keys() {
        let mut server = server();
        let chest = BlockPos::new(0, -60, 4);
        server.run("setblock 0 -60 4 chest");
        assert_eq!(server.only_key(), "commands.setblock.success");
        let nbt = {
            let world = server.state.level_blocks();
            world.block_entity(chest).unwrap().nbt.clone()
        };
        let mut keys: Vec<&str> = nbt.iter().map(|(key, _)| key).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["Items", "components", "id", "x", "y", "z"]);
        assert_eq!(nbt.list("Items"), Some(&[][..]));
        // Every block entity saves its (here empty) components (M9b D23).
        assert_eq!(
            nbt.compound("components"),
            Some(&plank_nbt::Compound::new())
        );
        // A fresh chest already saves `Items: []`: loading the same data changes nothing.
        server.run("setblock 0 -60 4 chest{Items:[]}");
        assert_eq!(server.only_key(), "commands.setblock.failed");
        // A sign gets its two empty sides, a hopper its cooldown, through /fill too.
        server.run("setblock 1 -60 4 oak_sign");
        server.chats();
        {
            let world = server.state.level_blocks();
            let sign = &world.block_entity(BlockPos::new(1, -60, 4)).unwrap().nbt;
            assert!(sign.get("front_text").is_some() && sign.get("back_text").is_some());
            assert!(sign.get("is_waxed").is_some());
        }
        server.run("fill 2 -60 4 3 -60 4 hopper");
        server.chats();
        let world = server.state.level_blocks();
        let hopper = &world.block_entity(BlockPos::new(3, -60, 4)).unwrap().nbt;
        assert_eq!(hopper.int("TransferCooldown"), Some(-1));
        assert_eq!(hopper.list("Items"), Some(&[][..]));
    }

    #[test]
    fn unloaded_and_out_of_world_positions() {
        let mut server = server();
        server.run("setblock 10000 -60 0 stone");
        assert_eq!(server.only_key(), "argument.pos.unloaded");
        server.run("setblock 0 400 0 stone");
        assert_eq!(server.only_key(), "argument.pos.outofworld");
    }

    #[test]
    fn strict_skips_shape_and_neighbour_updates() {
        let mut server = server();
        server.run("setblock 4 -60 4 stone strict");
        assert_eq!(server.only_key(), "commands.setblock.success");
        assert_eq!(
            server.block(BlockPos::new(4, -60, 4)),
            state_of("minecraft:stone")
        );
    }

    #[test]
    fn parse_errors_name_the_block() {
        let mut server = server();
        server.run("setblock 0 -60 0 nope");
        let chats = server.chats();
        assert_eq!(
            super::test_support::key(&chats[0]),
            "argument.block.id.invalid"
        );
        server.run("setblock 0 -60 0 #logs");
        let chats = server.chats();
        assert_eq!(
            super::test_support::key(&chats[0]),
            "argument.block.tag.disallowed"
        );
    }

    /// Block entity data follows the running version: a 26.3 container locks a 26.4-only
    /// stack (an empty client view) while 26.4 reads it, through `/setblock` and `/fill`.
    #[test]
    fn block_entity_data_names_follow_the_running_version() {
        use plank_game::container::block_entity::ContainerContents;

        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run(
                    "setblock 0 -60 3 chest{Items:[{Slot:0b,id:\"minecraft:ice_ball\",count:1}]}",
                );
                assert_eq!(
                    super::test_support::key(&server.chats()[0]),
                    "commands.setblock.success",
                    "{version}"
                );
                server.run(
                    "fill 2 -60 3 3 -60 3 chest{Items:[{Slot:0b,id:\"minecraft:ice_ball\",count:1}]}",
                );
                assert_eq!(
                    super::test_support::key(&server.chats()[0]),
                    "commands.fill.success",
                    "{version}"
                );
                for x in [0, 2, 3] {
                    let nbt = {
                        let world = server.state.level_blocks();
                        world
                            .block_entity(BlockPos::new(x, -60, 3))
                            .unwrap()
                            .nbt
                            .clone()
                    };
                    let (contents, locked) = ContainerContents::decode(&nbt, 27);
                    if version == plank_data::GameVersion::V26_3 {
                        assert_eq!(locked, 1, "{x}");
                        let slot = &contents.slots()[0];
                        assert!(slot.is_locked(), "{x}");
                        assert!(slot.client_view().is_empty(), "{x}");
                    } else {
                        assert_eq!(locked, 0, "{x}");
                        assert_eq!(
                            contents.slots()[0].stack().map(|s| s.item().name()),
                            Some("minecraft:ice_ball"),
                            "{x}"
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn needs_gamemaster_level() {
        let mut server = server();
        let uuid = plank_types::GameProfile::offline("Alex").id;
        let _ = server.state.admin.deop(uuid, &[]);
        server.run("setblock 0 -60 0 stone");
        let chats = server.chats();
        assert!(!chats.is_empty());
        assert_ne!(
            super::test_support::key(&chats[0]),
            "commands.setblock.success"
        );
        assert_eq!(server.block(BlockPos::new(0, -60, 0)), 0);
    }
}

#[cfg(test)]
mod shape {
    use plank_protocol::packets::play::command::{CommandNodeKind, Commands};

    use crate::game::commands::CommandRegistry;
    use crate::game::commands::tree::commands_packet;

    /// The data generator's `commands.json` for `/clear`, `/fill`, `/give` and `/setblock`:
    /// every node as (path, parser or `literal`, executable). Only the roots carry the level-2
    /// requirement.
    const EXPECTED: [(&str, &str, bool); 30] = [
        ("clear", "literal", true),
        ("clear targets", "minecraft:entity", true),
        ("clear targets item", "minecraft:item_predicate", true),
        ("clear targets item maxCount", "minecraft:integer", true),
        ("fill", "literal", false),
        ("fill from", "minecraft:block_pos", false),
        ("fill from to", "minecraft:block_pos", false),
        ("fill from to block", "minecraft:block_state", true),
        ("fill from to block destroy", "literal", true),
        ("fill from to block hollow", "literal", true),
        ("fill from to block keep", "literal", true),
        ("fill from to block outline", "literal", true),
        ("fill from to block replace", "literal", true),
        (
            "fill from to block replace filter",
            "minecraft:block_predicate",
            true,
        ),
        ("fill from to block replace filter destroy", "literal", true),
        ("fill from to block replace filter hollow", "literal", true),
        ("fill from to block replace filter outline", "literal", true),
        ("fill from to block replace filter strict", "literal", true),
        ("fill from to block strict", "literal", true),
        ("give", "literal", false),
        ("give targets", "minecraft:entity", false),
        ("give targets item", "minecraft:item_stack", true),
        ("give targets item count", "minecraft:integer", true),
        ("setblock", "literal", false),
        ("setblock pos", "minecraft:block_pos", false),
        ("setblock pos block", "minecraft:block_state", true),
        ("setblock pos block destroy", "literal", true),
        ("setblock pos block keep", "literal", true),
        ("setblock pos block replace", "literal", true),
        ("setblock pos block strict", "literal", true),
    ];

    fn walk(packet: &Commands, id: i32, path: &str, out: &mut Vec<(String, String, bool)>) {
        let node = &packet.nodes[usize::try_from(id).unwrap()];
        let (name, kind) = match &node.kind {
            CommandNodeKind::Root => unreachable!(),
            CommandNodeKind::Literal { name } => (name.clone(), "literal".to_owned()),
            CommandNodeKind::Argument {
                name,
                parser,
                suggestions,
            } => {
                // These arguments are completed by the client itself.
                assert_eq!(*suggestions, None, "{path} {name}");
                let parser =
                    plank_data::registry::static_registry("minecraft:command_argument_type")
                        .and_then(|r| r.entry(u32::try_from(parser.id).ok()?))
                        .unwrap()
                        .to_owned();
                (name.clone(), parser)
            }
        };
        let path = if path.is_empty() {
            name
        } else {
            format!("{path} {name}")
        };
        assert_eq!(node.restricted, !path.contains(' '), "{path}: restricted");
        out.push((path.clone(), kind, node.executable));
        for child in &node.children {
            walk(packet, *child, &path, out);
        }
    }

    #[test]
    fn trees_match_the_generator_report() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let mut nodes = Vec::new();
        for root in &packet.nodes[0].children {
            let name = match &packet.nodes[usize::try_from(*root).unwrap()].kind {
                CommandNodeKind::Literal { name } => name.clone(),
                _ => continue,
            };
            if ["clear", "fill", "give", "setblock"].contains(&name.as_str()) {
                walk(&packet, *root, "", &mut nodes);
            }
        }
        nodes.sort();
        let expected: Vec<(String, String, bool)> = EXPECTED
            .iter()
            .map(|(p, k, e)| ((*p).to_owned(), (*k).to_owned(), *e))
            .collect();
        assert_eq!(nodes, expected);
        // Level 1 sees none of them.
        let packet = commands_packet(registry.dispatcher(), 1);
        for root in &packet.nodes[0].children {
            if let CommandNodeKind::Literal { name } =
                &packet.nodes[usize::try_from(*root).unwrap()].kind
            {
                assert!(!["clear", "fill", "give", "setblock"].contains(&name.as_str()));
            }
        }
    }

    #[test]
    fn registration_follows_vanilla_order() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let roots: Vec<String> = packet.nodes[0]
            .children
            .iter()
            .filter_map(
                |id| match &packet.nodes[usize::try_from(*id).unwrap()].kind {
                    CommandNodeKind::Literal { name } => Some(name.clone()),
                    _ => None,
                },
            )
            .collect();
        let position = |name: &str| roots.iter().position(|r| r == name).unwrap();
        assert!(position("clear") < position("defaultgamemode"));
        assert!(position("me") < position("fill") && position("fill") < position("gamemode"));
        assert!(position("gamerule") < position("give") && position("give") < position("help"));
        assert!(
            position("version") < position("setblock")
                && position("setblock") < position("setworldspawn")
        );
    }
}
