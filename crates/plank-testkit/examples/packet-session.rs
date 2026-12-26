//! Plays real sessions against a Plank server for the packet oracle (see `tools/packet-oracle`).
//!
//! The server is the real binary in a process of its own, so it has only what the product sets
//! up: the test kit installs hooks of its own in this process. Built with the packet tap it writes
//! `<version family>/tap-<pid>.frames` (in `$PLANK_PACKET_TAP`) with each connection's bytes.
//! Three clients join it: an operator who echoes the known packs and runs a command for most
//! packets a server sends, a visitor without
//! the known pack (so every registry entry travels with its data), and a status ping.
//!
//! ```text
//! cargo xtask packet-check                 # both versions, or --version 26.3 / 26.4
//! ```
//!
//! `packet-check` builds the server, runs this program and then the oracle on what was recorded.
//! This program fails when the sessions did not receive one of the packets in `REQUIRED`, so a
//! clean check always covers them. Arguments: the version, the server binary and its log file.

#[allow(
    clippy::print_stderr,
    clippy::too_many_lines,
    reason = "a recorder reports what it did and lists each command"
)]
mod session {
    use std::io::Write as _;
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail, ensure};
    use plank_data::GameVersion;
    use plank_protocol::State;
    use plank_protocol::packets::play::block::{InteractionHand, UseItem, UseItemOn};
    use plank_protocol::packets::play::chat::{Chat, LastSeenUpdate};
    use plank_protocol::packets::play::combat::Interact;
    use plank_protocol::packets::play::entity::AddEntity;
    use plank_protocol::packets::play::inventory::{
        ClickType, ContainerClick, ServerboundContainerClose,
    };
    use plank_protocol::packets::play::{Attack, OpenScreen, Punch};
    use plank_protocol::types::{BlockHitResult, BoundedString, HashedStack, LpVec3, VarInt};
    use plank_testkit::client::decode;
    use plank_testkit::client::{KnownPacks, LoginOptions, Session, TestClient, operators_json};

    const OPERATOR: &str = "Oracle";
    const VISITOR: &str = "Visitor";
    /// Time for the packets of one command.
    const STEP: Duration = Duration::from_millis(150);

    /// Commands whose effect is a packet (or several), in an order that lets each one work.
    const COMMANDS: &[&str] = &[
        "gamemode creative",
        "gamerule send_command_feedback true",
        "time set noon",
        "weather thunder",
        "weather clear",
        "difficulty hard",
        "difficulty easy",
        "give @s diamond_sword[damage=5,custom_name=\"Named\",enchantments={sharpness:3}] 1",
        "give @s stone 64",
        "give @s potion[potion_contents={potion:\"minecraft:swiftness\"}] 1",
        "item replace entity @s armor.head with iron_helmet",
        "effect give @s speed 10 1",
        "effect give @s glowing 10 1 true",
        "effect clear @s",
        "enchant @s unbreaking 1",
        "experience add @s 100 points",
        "experience set @s 5 levels",
        "attribute @s max_health base set 30",
        "attribute @s scale modifier add plank:test 0.5 add_value",
        "title @s times 5 20 5",
        "title @s title \"Title\"",
        "title @s subtitle \"Subtitle\"",
        "title @s actionbar \"Action\"",
        "title @s clear",
        "title @s reset",
        "tellraw @s {text:\"click\",color:\"red\",click_event:{action:\"run_command\",command:\"help\"},hover_event:{action:\"show_text\",value:\"hover\"}}",
        "playsound minecraft:block.note_block.harp master @s",
        "playsound plank:custom master @s",
        "stopsound @s",
        "stopsound @s master minecraft:block.note_block.harp",
        "particle flame ~ ~1 ~ 0.1 0.1 0.1 0.01 5",
        "particle block{block_state:\"minecraft:stone\"} ~ ~1 ~ 0 0 0 0 1",
        "particle dust{color:[1.0,0.0,0.0],scale:1.0} ~ ~1 ~ 0 0 0 0 1",
        "particle item{item:\"minecraft:stone\"} ~ ~1 ~ 0 0 0 0 1",
        "bossbar add plank:bar \"Bar\"",
        "bossbar set plank:bar players @a",
        "bossbar set plank:bar color red",
        "bossbar set plank:bar value 50",
        "bossbar set plank:bar style notched_10",
        "bossbar set plank:bar name \"Renamed\"",
        "bossbar remove plank:bar",
        "scoreboard objectives add points dummy \"Points\"",
        "scoreboard objectives setdisplay sidebar points",
        "scoreboard players set @s points 5",
        "scoreboard players display name @s points \"Shown\"",
        "scoreboard players display numberformat @s points styled {color:\"red\"}",
        "scoreboard objectives modify points rendertype hearts",
        "scoreboard players reset @s",
        "scoreboard objectives remove points",
        "team add red \"Red\"",
        "team modify red color red",
        "team join red @s",
        "team modify red nametagVisibility never",
        "team leave @s",
        "team remove red",
        "worldborder center 10 10",
        "worldborder set 1000",
        "worldborder set 900 10",
        "worldborder warning distance 10",
        "worldborder warning time 20",
        "setworldspawn ~ ~ ~",
        "spawnpoint @s",
        "setblock ~2 ~ ~ chest",
        "setblock ~3 ~ ~ oak_sign",
        "setblock ~4 ~ ~ white_banner",
        "fill ~5 ~ ~ ~7 ~2 ~2 stone",
        "setblock ~2 ~ ~ air destroy",
        "advancement grant @s everything",
        "advancement revoke @s everything",
        "recipe give @s *",
        "recipe take @s *",
        "loot give @s loot minecraft:chests/simple_dungeon",
        "waypoint list",
        "say Hello",
        "me waves",
        "msg @s secret",
        "random roll 1..6",
        "tick freeze",
        "tick step 5",
        "tick unfreeze",
        "dialog show @s minecraft:server_links",
        "transfer example.org 25565 Visitor",
        "kick Nobody",
        "rotate @s 90 10",
        "tp @s ~ ~5 ~",
        "tp @s ~ ~ ~ facing 0 100 0",
        "gamemode survival",
        "gamemode spectator",
        "gamemode creative",
        "execute in minecraft:the_nether run tp @s 0 100 0",
        "execute in minecraft:the_end run tp @s 100 60 0",
        "execute in minecraft:overworld run tp @s 0 120 0",
        "damage @s 2 minecraft:magic",
        "gamemode survival",
        "damage @s 2 minecraft:lava",
        "damage @s 2 minecraft:mob_attack at ~ ~ ~",
    ];

    /// Packets the two sessions must have received: joining, chunks, movement, a fight, an
    /// explosion, a container, commands, a dimension change and a death.
    const REQUIRED: &[&str] = &[
        "login",
        "commands",
        "level_chunk_with_light",
        "player_info_update",
        "player_position",
        "update_recipes",
        "update_advancements",
        "add_entity",
        "set_entity_data",
        "update_attributes",
        "set_equipment",
        "move_entity_pos",
        "move_entity_pos_rot",
        "entity_position_sync",
        "rotate_head",
        "set_entity_motion",
        "remove_entities",
        "damage_event",
        "hurt_animation",
        "set_health",
        "explode",
        "open_screen",
        "container_set_content",
        "container_set_slot",
        "block_update",
        "block_entity_data",
        "open_book",
        "transfer",
        "respawn",
        "player_combat_kill",
        "system_chat",
        "player_chat",
        "command_suggestions",
        "update_mob_effect",
        "sound",
        "boss_event",
        "set_score",
        "set_player_team",
        "set_time",
        "keep_alive",
    ];

    /// The block the session stands in.
    fn standing(session: &Session) -> Result<(plank_types::BlockPos, [f64; 3])> {
        let at = session.position().context("no position")?;
        #[allow(clippy::cast_possible_truncation, reason = "world coordinates fit")]
        let block = |v: f64| v.floor() as i32;
        Ok((
            plank_types::BlockPos::new(block(at[0]), block(at[1]), block(at[2])),
            at,
        ))
    }

    /// Opens a chest, moves a stack with a click and closes it.
    async fn container(operator: &mut Session) -> Result<()> {
        let (feet, _) = standing(operator)?;
        let chest = plank_types::BlockPos::new(feet.x + 2, feet.y, feet.z);
        for command in [
            "setblock ~2 ~ ~ chest{Items:[{Slot:0b,id:\"minecraft:stone\",count:5},\
             {Slot:1b,id:\"minecraft:iron_pickaxe\",count:1,components:\
             {\"minecraft:damage\":7,\"minecraft:custom_name\":\"Pick\"}}]}",
            "item replace entity @s weapon.mainhand with air",
        ] {
            operator.send_command(command).await?;
            operator.pump_for(STEP).await?;
        }
        let mark = operator.mark();
        operator
            .send(&UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos: chest,
                    face: 1,
                    cursor: [0.5, 0.875, 0.5],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(1),
            })
            .await?;
        operator.pump_for(Duration::from_millis(500)).await?;
        let opened = operator
            .trace()
            .play_since_name(mark, "minecraft:open_screen")
            .next()
            .context("the chest did not open")?;
        let container_id = decode::<OpenScreen>(opened)?.container_id;
        for input in [ClickType::Pickup, ClickType::QuickMove] {
            operator
                .send(&ContainerClick {
                    container_id,
                    state_id: VarInt(0),
                    slot: 0,
                    button: 0,
                    input,
                    changed_slots: Vec::new(),
                    carried: HashedStack::EMPTY,
                })
                .await?;
            operator.pump_for(STEP).await?;
        }
        operator
            .send(&ServerboundContainerClose { container_id })
            .await?;
        operator.pump_for(STEP).await?;
        // Out of the way of the walk that follows.
        operator.send_command("setblock ~2 ~ ~ air").await?;
        operator.pump_for(STEP).await
    }

    /// Puts a written book in the main hand and uses it: the server answers with
    /// `open_book` (the packet a real client gets for a written book).
    async fn book(operator: &mut Session) -> Result<()> {
        operator
            .send_command(
                "item replace entity @s weapon.mainhand with \
                 minecraft:written_book[minecraft:written_book_content=\
                 {title:\"Tome\",author:\"Oracle\",pages:[\"Hello\"]}]",
            )
            .await?;
        operator.pump_for(STEP).await?;
        let mark = operator.mark();
        operator
            .send(&UseItem {
                hand: InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: 0.0,
                pitch: 0.0,
            })
            .await?;
        operator.pump_for(Duration::from_millis(500)).await?;
        ensure!(
            operator
                .trace()
                .play_since_name(mark, "minecraft:open_book")
                .next()
                .is_some(),
            "using a written book sent no open_book"
        );
        Ok(())
    }

    /// The last entity of `name` announced since `mark`.
    fn announced(session: &Session, mark: usize, name: &str) -> Result<VarInt> {
        // The test client hands over every packet with the engine's ids, in a 26.3 session too.
        let wanted = plank_data::registry::static_registry("minecraft:entity_type")
            .and_then(|types| types.id_of(name))
            .with_context(|| format!("entity type {name}"))?;
        let mut found = None;
        for packet in session
            .trace()
            .play_since_name(mark, "minecraft:add_entity")
        {
            let entity = decode::<AddEntity>(packet)?;
            if u32::try_from(entity.entity_type.0) == Ok(wanted) {
                found = Some(entity.entity_id);
            }
        }
        found.with_context(|| format!("no {name} was announced"))
    }

    /// A villager that keeps its one trade: both stacks have components.
    const OFFERING: &str = "{NoAI:1b,Xp:10,VillagerData:\
             {profession:\"minecraft:cleric\",level:2,type:\"minecraft:plains\"},\
             Offers:{Recipes:[{maxUses:5,buy:{id:\"minecraft:potion\",count:1,components:\
             {\"minecraft:potion_contents\":{potion:\"minecraft:water\"}}},\
             sell:{id:\"minecraft:iron_sword\",count:1,components:\
             {\"minecraft:enchantments\":{\"minecraft:sharpness\":2}}}}]}}";

    /// Stacks with components outside the own inventory: worn by a player the visitor sees, lying
    /// on the ground, in a villager's offers and as advancement icons. `packet-check` requires
    /// that the official codec read each of them (`SESSION_STACKS` in `xtask`).
    async fn stacks(
        server: &mut Server,
        operator: &mut Session,
        visitor: &mut Session,
    ) -> Result<()> {
        let mark = operator.mark();
        for command in [
            "item replace entity @s armor.head with \
             iron_helmet[damage=5,enchantments={\"minecraft:protection\":1}]",
            "summon item ~1 ~ ~2 {Item:{id:\"minecraft:iron_pickaxe\",count:1,components:\
             {\"minecraft:damage\":7}},PickupDelay:32767s}",
            "advancement grant @s only minecraft:adventure/voluntary_exile",
            "advancement grant @s only minecraft:adventure/hero_of_the_village",
        ] {
            operator.send_command(command).await?;
            operator.pump_for(STEP).await?;
            visitor.pump_for(STEP).await?;
        }
        server.console(&format!(
            "execute at {OPERATOR} run summon villager ~2 ~ ~ {OFFERING}"
        ))?;
        operator.pump_for(Duration::from_millis(500)).await?;
        let entity_id = announced(operator, mark, "minecraft:villager")?;
        let mark = operator.mark();
        operator
            .send(&Interact {
                entity_id,
                hand: InteractionHand::MainHand,
                location: LpVec3::ZERO,
                using_secondary_action: false,
            })
            .await?;
        operator.pump_for(Duration::from_millis(500)).await?;
        let opened = operator
            .trace()
            .play_since_name(mark, "minecraft:open_screen")
            .next()
            .context("the villager did not trade")?;
        let container_id = decode::<OpenScreen>(opened)?.container_id;
        operator
            .send(&ServerboundContainerClose { container_id })
            .await?;
        operator
            .send_command("kill @e[type=!player,distance=..10]")
            .await?;
        operator.pump_for(STEP).await
    }

    /// Walks around, fights a zombie both ways and stands near an explosion. The visitor watches.
    async fn fight(operator: &mut Session, visitor: &mut Session) -> Result<()> {
        let (_, at) = standing(operator)?;
        for (dx, dz) in [(3.0, 0.0), (3.0, 3.0), (0.0, 3.0), (0.0, 0.0)] {
            operator.walk_to(at[0] + dx, at[1], at[2] + dz).await?;
            visitor.pump_for(STEP).await?;
        }
        let mark = operator.mark();
        for command in [
            "gamemode survival",
            "effect give @s resistance 60 3",
            "time set midnight",
            "summon zombie ~2 ~ ~",
        ] {
            operator.send_command(command).await?;
            operator.pump_for(STEP).await?;
        }
        let entity_id = announced(operator, mark, "minecraft:zombie")?;
        for _ in 0..2 {
            operator.send(&Attack { entity_id }).await?;
            operator.send(&Punch).await?;
            operator.pump_for(Duration::from_secs(1)).await?;
            visitor.pump_for(Duration::from_millis(10)).await?;
        }
        // Then the zombie's turn.
        for _ in 0..40 {
            operator.pump_for(Duration::from_millis(500)).await?;
            visitor.pump_for(Duration::from_millis(10)).await?;
            let hit = operator
                .trace()
                .play_since_name(mark, "minecraft:hurt_animation")
                .next();
            if hit.is_some() {
                break;
            }
        }
        operator.send_command("summon tnt ~4 ~ ~ {fuse:10}").await?;
        operator.pump_for(Duration::from_secs(2)).await?;
        visitor.pump_for(STEP).await
    }

    /// How long the server may take to start (the first start generates the spawn area).
    const START: Duration = Duration::from_secs(120);

    /// A flat world with the nether, offline mode, compression on.
    const PROPERTIES: &str = "online-mode=false\nenforce-secure-profile=false\n\
        level-type=minecraft\\:flat\nlevel-seed=1\ngenerate-structures=false\nallow-nether=true\n\
        network-compression-threshold=256\nview-distance=4\nsimulation-distance=4\n\
        difficulty=normal\nserver-ip=127.0.0.1\n";

    /// The server process; killed if the recorder leaves early.
    struct Server(Child);

    impl Server {
        fn start(
            binary: &Path,
            dir: &Path,
            version: GameVersion,
            log: &Path,
        ) -> Result<(Self, SocketAddr)> {
            std::fs::write(dir.join("server.properties"), PROPERTIES)?;
            std::fs::write(dir.join("ops.json"), operators_json(&[OPERATOR], 4))?;
            std::fs::write(dir.join("eula.txt"), "eula=true\n")?;
            let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
                .local_addr()?
                .port();
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            let output = std::fs::File::create(log)?;
            let mut child = Command::new(binary)
                .arg("--dir")
                .arg(dir)
                .args([
                    "--port",
                    &port.to_string(),
                    "--game-version",
                    version.family(),
                ])
                .stdin(Stdio::piped())
                .stdout(output.try_clone()?)
                .stderr(output)
                .spawn()
                .with_context(|| format!("starting {}", binary.display()))?;
            let deadline = Instant::now() + START;
            while TcpStream::connect(addr).is_err() {
                if let Some(status) = child.try_wait()? {
                    bail!(
                        "the server stopped while starting ({status}), see {}",
                        log.display()
                    );
                }
                if Instant::now() > deadline {
                    let _ = child.kill();
                    bail!(
                        "the server did not start within {START:?}, see {}",
                        log.display()
                    );
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Ok((Self(child), addr))
        }

        /// Runs a command from the console, which has no length limit.
        fn console(&mut self, command: &str) -> Result<()> {
            let console = self.0.stdin.as_mut().context("the console is closed")?;
            writeln!(console, "{command}")?;
            console.flush()?;
            Ok(())
        }

        /// Stops the server from its console, so the tap and the log are complete.
        fn stop(mut self) -> Result<()> {
            if let Some(mut console) = self.0.stdin.take() {
                console.write_all(b"stop\n")?;
            }
            let status = self.0.wait()?;
            ensure!(status.success(), "the server ended with {status}");
            Ok(())
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub fn run() -> Result<()> {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let [version, binary, log] = arguments.as_slice() else {
            bail!("usage: packet-session <version> <server binary> <log file>");
        };
        let version = GameVersion::parse(version)
            .with_context(|| format!("unknown Minecraft version {version}"))?;
        eprintln!("packet session: server and clients run {version}");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let dir = std::env::temp_dir().join(format!("plank-packet-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let (mut server, addr) = Server::start(Path::new(binary), &dir, version, Path::new(log))?;
        let login = LoginOptions::for_version(addr, version);

        runtime.block_on(async {
            TestClient::status_with(addr, &login).await?;
            let mut operator = Session::join_login(addr, OPERATOR, &login).await?;
            operator.wait_chunks(9, Duration::from_secs(60)).await?;
            operator.pump_for(Duration::from_secs(2)).await?;
            let mut visitor =
                Session::join_with_login(addr, VISITOR, KnownPacks::None, &login).await?;
            visitor.pump_for(Duration::from_secs(2)).await?;
            container(&mut operator).await.context("using a chest")?;
            stacks(&mut server, &mut operator, &mut visitor)
                .await
                .context("stacks with components")?;
            fight(&mut operator, &mut visitor)
                .await
                .context("fighting")?;
            book(&mut operator)
                .await
                .context("opening a written book")?;
            let mut step = async |command: &str| -> Result<()> {
                operator.send_command(command).await?;
                operator.pump_for(STEP).await?;
                visitor.pump_for(Duration::from_millis(10)).await
            };
            for command in COMMANDS {
                step(command)
                    .await
                    .with_context(|| format!("running /{command}"))?;
            }
            step("gamemode creative").await?;
            let entities =
                plank_data::registry::static_registry_for(version, "minecraft:entity_type")
                    .context("entity types")?;
            for entity in entities.entries {
                step(&format!("summon {entity} ~3 ~1 ~3"))
                    .await
                    .with_context(|| format!("summoning {entity}"))?;
                step("kill @e[type=!player,distance=..20]").await?;
            }
            for text in ["/gamemode ", "/give @s minecraft:dia", "/tp "] {
                operator.request_suggestions(text).await?;
                operator.pump_for(STEP).await?;
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis();
            visitor
                .send(&Chat {
                    message: BoundedString::from("hello"),
                    timestamp: i64::try_from(now)?,
                    salt: 0,
                    signature: None,
                    last_seen: LastSeenUpdate::default(),
                })
                .await?;
            operator.pump_for(STEP).await?;
            for command in [
                "execute in minecraft:the_nether run tp @s 0.5 100 0.5",
                "execute in minecraft:overworld run tp @s 0.5 100 0.5",
            ] {
                operator.send_command(command).await?;
                operator.pump_for(Duration::from_secs(3)).await?;
            }
            operator.send_command("gamemode survival").await?;
            operator.send_command("kill @s").await?;
            operator.pump_for(Duration::from_secs(1)).await?;
            let seen = operator.trace().packets.len();
            let trace = operator.disconnect().await?;
            eprintln!(
                "packet session: {seen} packets to {OPERATOR}; system messages that report a \
                 problem:"
            );
            for message in trace.system_chats()? {
                if message.translate_key().is_some_and(|key| {
                    key.contains("fail")
                        || key.contains("unknown")
                        || key.contains("error")
                        || key.starts_with("argument.")
                        || key.starts_with("parsing.")
                }) {
                    eprintln!("  {}", message.plain());
                }
            }
            visitor.pump_for(Duration::from_secs(1)).await?;
            let visited = visitor.disconnect().await?;
            let missing: Vec<&str> = REQUIRED
                .iter()
                .copied()
                .filter(|name| {
                    let name = format!("minecraft:{name}");
                    [&trace, &visited]
                        .iter()
                        .all(|trace| trace.first_named(State::Play, &name).is_none())
                })
                .collect();
            ensure!(missing.is_empty(), "the session never saw {missing:?}");
            let respawns = trace.play_since_name(0, "minecraft:respawn").count();
            ensure!(
                respawns >= 2,
                "{respawns} respawns: no trip to the nether and back"
            );
            anyhow::Ok(())
        })?;
        server.stop()?;
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    // The clients decode and translate the server's packets (item stacks included)
    // through the registries read from the official server jars.
    plank_mojang::testing::install_registries()?;
    session::run()
}
