//! The player file and the live player on Paper and on Plank, in both game versions (26.3 and
//! 26.4): the flags of the file and what follows from them, what `data get entity` answers
//! for a player with every part of its data set, and what is saved for each game mode.
//!
//! Every top-level key of the `data get entity` answer and of the saved file is compared,
//! whatever its name, so a key that one server writes and the other does not is a row of its
//! own. Values that run with the clock or with the world's own ids are reduced to their type.
//!
//! Left out, each with a row "Open" in `docs/known-differences.md`: the bookkeeping keys Paper
//! adds to a player ([`PAPER_KEYS`]), the motion of a player whose client sends no
//! movement, the ground flag of the sleeper ([`SLEEPER_SCENES`]), and all but the identity of
//! the ridden entity inside `RootVehicle`.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_player_file::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing the table are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear multi-phase scripts.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt};
use plank_data::GameVersion;
use plank_nbt::{Compound, Tag};
use plank_protocol::State;
use plank_protocol::packets::play::{
    ClientCommand, ClientCommandAction, ClientTickEnd, EntityTagQuery, InteractionHand,
    MovePlayerPos, ServerboundPlayerAbilities, SetCarriedItem, SetEntityData, TagQuery, UseItemOn,
};
use plank_protocol::types::{BlockHitResult, VarInt};
use plank_testkit::client::{LoginOptions, Session};
use plank_testkit::rcon::Rcon;
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup, data_value_text};
use plank_types::{BlockPos, offline_uuid};

const OBS: &str = "Obs";
const FLAG: &str = "Flag";
const FULL: &str = "Full";
const CREA: &str = "Crea";
const SPEC: &str = "Spec";
const SLEEP: &str = "Sleep";
const GONE: &str = "Gone";

/// Keys Paper writes for its own bookkeeping.
const PAPER_KEYS: &[&str] = &[
    "Bukkit.updateLevel",
    "Spigot.ticksLived",
    "Paper.Origin",
    "Paper.OriginWorld",
    "Paper.SpawnReason",
];

/// Paper's respawn memory inside `bukkit`.
const PAPER_BUKKIT_KEYS: &[&str] = &["newExp", "newTotalExp", "newLevel", "expToDrop"];

/// The scenes whose `OnGround` is not compared: what a sleeper's flag reads depends on the
/// tick. It is put an eighth of a block above the bed and its travel still runs, with the
/// position put back after every tick: one travel falls short of the bed (off the ground),
/// the next one reaches it (on the ground), and so on.
const SLEEPER_SCENES: [&str; 2] = ["sleeping", "file sleeping"];

/// `(scene, key)` to the compared text.
type Rows = BTreeMap<(String, String), String>;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn player_file(world: &std::path::Path, name: &str) -> std::path::PathBuf {
    world
        .join("players/data")
        .join(format!("{}.dat", offline_uuid(name)))
}

fn read_player(world: &std::path::Path, name: &str) -> Compound {
    let path = player_file(world, name);
    read_gzip_nbt(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        .unwrap_or_else(|| panic!("{} does not exist", path.display()))
}

/// The values no command can set on a player, written into the file both servers load.
fn edit_player(world: &std::path::Path, name: &str) {
    let mut data = read_player(world, name);
    data.insert("XpSeed", Tag::Int(1234));
    if name == FLAG {
        for key in [
            "Invulnerable",
            "CustomNameVisible",
            "Silent",
            "NoGravity",
            "Glowing",
            "HasVisualFire",
            "spawn_extra_particles_on_fall",
        ] {
            data.insert(key, Tag::Byte(1));
        }
        data.insert("CustomName", Tag::String("Flagged".into()));
        data.insert("Team", Tag::String("red".into()));
        let mut custom = Compound::new();
        custom.insert("marker", Tag::Int(5));
        data.insert("data", Tag::Compound(custom));
        data.insert("Bukkit.MaxAirSupply", Tag::Int(600));
        data.insert("Bukkit.MaxHealth", Tag::Double(30.0));
        data.insert("Paper.FrictionState", Tag::String("FALSE".into()));
        data.insert("post_effects", Tag::List(vec![]));
        data.insert("Bukkit.invisible", Tag::Byte(1));
        data.compound_entry("abilities")
            .insert("walkSpeed", Tag::Float(0.2));
    }
    let path = player_file(world, name);
    std::fs::write(&path, encode_gzip_nbt(&data).unwrap()).unwrap();
    let old = path.with_extension("dat_old");
    if old.exists() {
        std::fs::remove_file(old).unwrap();
    }
}

/// A tag as text: compound keys sorted, the lists that are sets sorted, and the values of
/// clocks and of the world's own ids reduced to their type.
fn canon(key: &str, tag: &Tag) -> String {
    let typed = |t: &str| t.to_owned();
    match (key, tag) {
        (
            "firstPlayed" | "lastPlayed" | "LastLogin" | "LastSeen" | "WorldUUIDMost"
            | "WorldUUIDLeast",
            Tag::Long(_),
        ) => typed("a long"),
        ("duration", Tag::Int(d)) if *d >= 0 => typed("finite"),
        ("Attach", _) => typed("an id"),
        // A clock of the server's own ticks.
        ("ticks_since_last_warning", Tag::Int(_)) => typed("an int"),
        (_, Tag::Double(v)) => format!("{v:.3}d"),
        (_, Tag::Float(v)) => format!("{v:.3}f"),
        (_, Tag::Compound(c)) => {
            let mut parts: Vec<String> = c
                .iter()
                // The ridden entity's own ids differ from run to run.
                .map(|(k, v)| {
                    let v = if key == "Entity" && k == "UUID" {
                        "an id".to_owned()
                    } else {
                        canon(k, v)
                    };
                    format!("{k}:{v}")
                })
                .collect();
            parts.sort();
            format!("{{{}}}", parts.join(","))
        }
        (_, Tag::List(list)) => {
            let mut parts: Vec<String> = list.iter().map(|v| canon(key, v)).collect();
            if matches!(
                key,
                "attributes"
                    | "modifiers"
                    | "active_effects"
                    | "recipes"
                    | "toBeDisplayed"
                    | "Tags"
            ) {
                parts.sort();
            }
            format!("[{}]", parts.join(","))
        }
        (_, other) => format!("{other:?}"),
    }
}

/// Every top-level key of `data`, as rows of `scene`.
fn key_rows(rows: &mut Rows, scene: &str, data: &Compound) {
    for (key, value) in data.iter() {
        let key: &str = key;
        if PAPER_KEYS.contains(&key)
            || key == "Motion"
            || (key == "OnGround" && SLEEPER_SCENES.contains(&scene))
        {
            continue;
        }
        let mut value = value.clone();
        // Values that run with the clock: the air of the player whose maximum is 600 fills
        // up, and the sleep counter counts.
        match (&mut value, key) {
            (Tag::Short(air), "Air") if *air > 300 => *air = 301,
            (Tag::Short(ticks), "SleepTimer") if *ticks > 0 => *ticks = 1,
            _ => {}
        }
        match (&mut value, key) {
            (Tag::Compound(bukkit), "bukkit") => {
                for key in PAPER_BUKKIT_KEYS {
                    bukkit.remove(key);
                }
            }
            (Tag::Compound(vehicle), "RootVehicle") => {
                if let Some(Tag::Compound(entity)) = vehicle.get_mut("Entity") {
                    let mut kept = Compound::new();
                    for key in ["id", "Pos", "Tags"] {
                        if let Some(value) = entity.get(key) {
                            kept.insert(key, value.clone());
                        }
                    }
                    *entity = kept;
                }
            }
            _ => {}
        }
        rows.insert((scene.to_owned(), key.to_owned()), canon(key, &value));
    }
}

fn short(name: &'static str) -> &'static str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

struct Run<'a> {
    kind: Kind,
    server: &'a TickServer,
    rcon: Rcon,
    rows: Rows,
    observer: Option<Session>,
    transaction: i32,
}

impl Run<'_> {
    fn put(&mut self, scene: &str, key: &str, value: impl Into<String>) {
        self.rows
            .insert((scene.to_owned(), key.to_owned()), value.into());
    }

    fn cmd(&mut self, command: &str) -> String {
        self.rcon.command(command).unwrap().trim().to_owned()
    }

    /// Runs the client for `millis`; `false` once the server has disconnected it.
    async fn pump(&mut self, session: &mut Session, millis: u64) -> bool {
        for _ in 0..(millis / 50).max(1) {
            if session.pump_for(Duration::from_millis(50)).await.is_err() {
                return false;
            }
            if session.send(&ClientTickEnd).await.is_err() {
                return false;
            }
            if let Some(observer) = self.observer.as_mut() {
                observer.pump_for(Duration::from_millis(1)).await.unwrap();
            }
        }
        true
    }

    async fn join(&self, name: &str) -> Session {
        let login = LoginOptions::for_version(self.server.addr(), self.server.version);
        let mut session = Session::join_login(self.server.addr(), name, &login)
            .await
            .unwrap();
        session.wait_ready().await.unwrap();
        session
    }

    /// The player's whole saved data as `data get entity` reads it, taken through the
    /// operator's entity tag query (the command's text is cut short on Paper), as rows; and
    /// the answers of the command itself for single paths.
    async fn data_get(&mut self, scene: &str, name: &str, entity_id: i32) {
        println!("step {:?} data get {scene}", self.kind);
        self.transaction += 1;
        let transaction = self.transaction;
        let observer = self.observer.as_mut().unwrap();
        let mark = observer.mark();
        observer
            .send(&EntityTagQuery {
                transaction_id: VarInt(transaction),
                entity_id: VarInt(entity_id),
            })
            .await
            .unwrap();
        let answered = |packet: &plank_testkit::client::Captured| {
            short(packet.name()) == "tag_query"
                && packet
                    .decode_spawn_form::<TagQuery>()
                    .is_ok_and(|q| q.transaction_id.0 == transaction)
        };
        let found = observer
            .pump_until(Duration::from_secs(10), &mut |t| {
                t.packets
                    .get(mark..)
                    .unwrap_or_default()
                    .iter()
                    .any(answered)
            })
            .await
            .unwrap();
        let tag = if found {
            observer.trace().packets[mark..]
                .iter()
                .find(|p| answered(p))
                .and_then(|p| p.decode_spawn_form::<TagQuery>().unwrap().tag.0)
        } else {
            None
        };
        match tag {
            Some(Tag::Compound(data)) => {
                println!(
                    "raw {:?} {scene} {:?}",
                    self.kind,
                    data.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>()
                );
                key_rows(&mut self.rows, scene, &data);
            }
            other => self.put(scene, "tag query", format!("{other:?}")),
        }
        for path in [
            "UUID",
            "Pos",
            "Dimension",
            "playerGameType",
            "previousPlayerGameType",
            "SelectedItemSlot",
            "SelectedItem.id",
            "Inventory[0]",
            "EnderItems[0]",
            "abilities.flying",
            "DataVersion",
            "seenCredits",
        ] {
            let answer = self.cmd(&format!("data get entity {name} {path}"));
            let answer = answer
                .split_once("entity data: ")
                .map_or(answer.as_str(), |(_, v)| v);
            self.put(scene, &format!("command {path}"), answer);
        }
    }

    fn test(&mut self, scene: &str, key: &str, command: &str) {
        let answer = self.cmd(command);
        self.put(scene, key, answer);
    }

    async fn flags(&mut self) {
        let scene = "flags";
        let mut session = self.join(FLAG).await;
        self.cmd(&format!("tp {FLAG} 2.5 4 2.5 0 0"));
        self.pump(&mut session, 2000).await;
        let own = session.trace().own_entity_id().unwrap();
        self.cmd(&format!("gamemode survival {FLAG}"));
        self.pump(&mut session, 500).await;
        // What another player's client was told about the flagged one.
        let mut latest: BTreeMap<u8, String> = BTreeMap::new();
        for packet in &self.observer.as_ref().unwrap().trace().packets {
            if packet.state == State::Play && short(packet.name()) == "set_entity_data" {
                let data: SetEntityData = packet.decode_spawn_form().unwrap();
                if data.entity_id.0 == own {
                    for item in data.items {
                        latest.insert(item.index, data_value_text(&item.value));
                    }
                }
            }
        }
        for index in 0..=7_u8 {
            let value = latest
                .get(&index)
                .cloned()
                .unwrap_or_else(|| "-".to_owned());
            // No flag set reads the same as no flags ever sent.
            let value = match (index, value.parse::<i32>()) {
                (0, _) if value == "-" => "b0".to_owned(),
                // The air refills with the clock.
                (1, Ok(air)) if air > 300 => "above 300".to_owned(),
                _ => value,
            };
            self.put("flags observed", &format!("data {index}"), value);
        }
        self.data_get(scene, FLAG, own).await;
        self.test(scene, "team", "team list red");
        for (key, filter) in [
            ("selector Silent", "Silent:1b"),
            ("selector NoGravity", "NoGravity:1b"),
            ("selector CustomName", "CustomName:\"Flagged\""),
            ("selector Invulnerable", "Invulnerable:1b"),
        ] {
            self.test(
                "flags tests",
                key,
                &format!("execute if entity @a[name={FLAG},nbt={{{filter}}}]"),
            );
        }
        self.test(
            "flags tests",
            "data modify",
            &format!("data modify entity {FLAG} Silent set value 0b"),
        );
        for (key, source) in [
            ("damage generic", "minecraft:generic".to_owned()),
            ("damage cactus", "minecraft:cactus".to_owned()),
            (
                "damage by a creative player",
                format!("minecraft:player_attack by {OBS}"),
            ),
            ("damage out of world", "minecraft:out_of_world".to_owned()),
        ] {
            let answer = self.cmd(&format!("damage {FLAG} 3 {source}"));
            self.pump(&mut session, 1000).await;
            let health = self.cmd(&format!("data get entity {FLAG} Health"));
            self.put("flags tests", key, format!("{answer} / {health}"));
        }
        // Held in the air far longer than the 80 ticks of the floating kick.
        self.cmd(&format!("tp {FLAG} 2.5 12 2.5 0 0"));
        self.pump(&mut session, 1000).await;
        let mut alive = true;
        for _ in 0..50 {
            let _ = session
                .send(&MovePlayerPos {
                    x: 2.5,
                    y: 12.0,
                    z: 2.5,
                    flags: 0,
                })
                .await;
            alive = self.pump(&mut session, 200).await;
            if !alive {
                break;
            }
        }
        self.put("flags tests", "kicked while hovering", (!alive).to_string());
        if alive {
            self.cmd(&format!("tp {FLAG} 2.5 4 2.5 0 0"));
            self.pump(&mut session, 500).await;
            session.disconnect().await.unwrap();
        }
    }

    /// A player with every slot, effects, attributes, recipes, a respawn point and a ridden
    /// boat.
    async fn full(&mut self) {
        let scene = "full";
        let mut session = self.join(FULL).await;
        self.cmd(&format!("gamemode creative {FULL}"));
        self.cmd(&format!("gamemode survival {FULL}"));
        self.cmd(&format!("tp {FULL} 6.5 4 2.5 0 0"));
        self.pump(&mut session, 1000).await;
        let mut commands = Vec::new();
        for slot in 0..9 {
            commands.push(format!(
                "item replace entity {FULL} hotbar.{slot} with minecraft:cobblestone {}",
                slot + 1
            ));
        }
        for slot in 0..27 {
            commands.push(format!(
                "item replace entity {FULL} inventory.{slot} with minecraft:oak_planks {}",
                slot + 1
            ));
            commands.push(format!(
                "item replace entity {FULL} enderchest.{slot} with minecraft:stone {}",
                slot + 1
            ));
        }
        for (slot, item) in [
            ("armor.head", "minecraft:diamond_helmet"),
            ("armor.chest", "minecraft:diamond_chestplate[damage=3]"),
            ("armor.legs", "minecraft:iron_leggings"),
            (
                "armor.feet",
                "minecraft:iron_boots[enchantments={\"minecraft:protection\":2}]",
            ),
            ("weapon.offhand", "minecraft:shield[custom_name=\"Shield\"]"),
            (
                "hotbar.4",
                "minecraft:iron_sword[custom_data={note:\"x\"},attribute_modifiers=[{type:\"minecraft:attack_damage\",id:\"plank:held\",amount:4,operation:\"add_value\",slot:\"mainhand\"}]]",
            ),
        ] {
            commands.push(format!("item replace entity {FULL} {slot} with {item}"));
        }
        commands.extend([
            format!("attribute {FULL} minecraft:max_health base set 26"),
            format!("attribute {FULL} minecraft:armor modifier add plank:perm 3 add_value"),
            format!("effect give {FULL} minecraft:resistance infinite 1"),
            format!("effect give {FULL} minecraft:speed 600 0"),
            format!("effect give {FULL} minecraft:speed 300 2"),
            format!("effect give {FULL} minecraft:absorption infinite 2"),
            format!("xp add {FULL} 7 levels"),
            format!("xp add {FULL} 11 points"),
            format!("tag {FULL} add kept_tag"),
            format!("spawnpoint {FULL} 5 4 5"),
            format!("recipe give {FULL} minecraft:beacon"),
            format!("recipe give {FULL} minecraft:anvil"),
            "summon minecraft:oak_boat 6.5 4 4.5 {Tags:[\"ridden\"]}".to_owned(),
        ]);
        for command in commands {
            self.cmd(&command);
            self.pump(&mut session, 50).await;
        }
        session.send(&SetCarriedItem { slot: 4 }).await.unwrap();
        self.pump(&mut session, 500).await;
        self.cmd(&format!(
            "ride {FULL} mount @e[type=minecraft:oak_boat,tag=ridden,limit=1]"
        ));
        self.pump(&mut session, 3000).await;
        let own = session.trace().own_entity_id().unwrap();
        self.data_get(scene, FULL, own).await;
        for (key, filter) in [
            ("selector SelectedItemSlot", "SelectedItemSlot:4"),
            (
                "selector Inventory",
                "Inventory:[{Slot:0b,id:\"minecraft:cobblestone\"}]",
            ),
            ("selector EnderItems", "EnderItems:[{Slot:26b,count:27}]"),
            (
                "selector SelectedItem",
                "SelectedItem:{id:\"minecraft:iron_sword\"}",
            ),
            ("selector abilities", "abilities:{flying:0b}"),
            ("selector RootVehicle", "RootVehicle:{}"),
        ] {
            self.test(
                "full tests",
                key,
                &format!("execute if entity @a[name={FULL},nbt={{{filter}}}]"),
            );
        }
        for (key, command) in [
            (
                "if data",
                format!("execute if data entity {FULL} Inventory[{{Slot:9b}}]"),
            ),
            (
                "store",
                format!(
                    "execute store result score {FULL} kept run data get entity {FULL} EnderItems[{{Slot:3b}}].count"
                ),
            ),
            (
                "stored score",
                format!("scoreboard players get {FULL} kept"),
            ),
        ] {
            self.test("full tests", key, &command);
        }
        session.disconnect().await.unwrap();
    }

    async fn mode(&mut self, name: &str, mode: &str, flying: bool) {
        let mut session = self.join(name).await;
        self.cmd(&format!("tp {name} 10.5 4 2.5 0 0"));
        self.cmd(&format!("gamemode {mode} {name}"));
        self.pump(&mut session, 500).await;
        if flying {
            session
                .send(&ServerboundPlayerAbilities { flags: 2 })
                .await
                .unwrap();
        }
        self.pump(&mut session, 1500).await;
        let own = session.trace().own_entity_id().unwrap();
        self.data_get(mode, name, own).await;
        session.disconnect().await.unwrap();
    }

    /// A player that held a weapon, died, respawned and became a spectator: which attribute
    /// instances it then has.
    async fn respawned(&mut self) {
        let mut session = self.join(GONE).await;
        self.cmd(&format!("gamemode survival {GONE}"));
        // Out of reach of the observer: the dead player throws its sword a random way and far.
        self.cmd(&format!("tp {GONE} 12.5 4 28.5 0 0"));
        self.pump(&mut session, 500).await;
        self.cmd(&format!(
            "item replace entity {GONE} weapon.mainhand with minecraft:iron_sword"
        ));
        self.pump(&mut session, 500).await;
        self.cmd(&format!("kill {GONE}"));
        self.pump(&mut session, 1500).await;
        session
            .send(&ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            })
            .await
            .unwrap();
        self.pump(&mut session, 1500).await;
        self.cmd("kill @e[type=minecraft:item]");
        self.cmd(&format!("gamemode spectator {GONE}"));
        self.pump(&mut session, 500).await;
        session.disconnect().await.unwrap();
    }

    async fn sleeper(&mut self) {
        let scene = "sleeping";
        let mut session = self.join(SLEEP).await;
        self.cmd(&format!("gamemode survival {SLEEP}"));
        self.cmd("setblock 14 4 3 minecraft:red_bed[facing=south,part=foot]");
        self.cmd("setblock 14 4 4 minecraft:red_bed[facing=south,part=head]");
        self.cmd(&format!("tp {SLEEP} 14.5 4 2.5 0 0"));
        self.cmd("time set 13000");
        self.pump(&mut session, 2000).await;
        session
            .send(&UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos: BlockPos::new(14, 4, 3),
                    face: 1,
                    cursor: [0.5, 0.5625, 0.5],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(1),
            })
            .await
            .unwrap();
        self.pump(&mut session, 1000).await;
        let own = session.trace().own_entity_id().unwrap();
        self.data_get(scene, SLEEP, own).await;
        session.disconnect().await.unwrap();
        self.cmd("time set 1000");
    }
}

fn run_server(kind: Kind, version: GameVersion) -> Rows {
    let mut base = TickSetup::default()
        .with_dimensions("minecraft:flat_all_dimensions")
        .with_operators(&[OBS]);
    base.version = version;
    let names = [OBS, FLAG, FULL, CREA, SPEC, SLEEP, GONE];
    // Every player joins once, so that both servers write a player file.
    let server = TickServer::start(kind, &base).unwrap();
    server
        .connect()
        .unwrap()
        .command("setworldspawn 0 4 0")
        .unwrap();
    runtime().block_on(async {
        let login = LoginOptions::for_version(server.addr(), server.version);
        for name in names {
            let mut session = Session::join_login(server.addr(), name, &login)
                .await
                .unwrap();
            session.wait_ready().await.unwrap();
            session.pump_for(Duration::from_secs(1)).await.unwrap();
            session.disconnect().await.unwrap();
        }
    });
    let world = server.stop().unwrap();
    for name in names {
        edit_player(world.path(), name);
    }

    let server = TickServer::start(kind, &base.clone().with_world(world.path())).unwrap();
    let rcon = server.connect().unwrap();
    let mut run = Run {
        kind,
        server: &server,
        rcon,
        rows: Rows::new(),
        observer: None,
        transaction: 0,
    };
    for command in [
        "gamerule natural_health_regeneration false",
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule respawn_radius 0",
        "setworldspawn 0 4 0",
        "difficulty easy",
        "team add red",
        "scoreboard objectives add kept dummy",
    ] {
        run.cmd(command);
    }
    let run = runtime().block_on(async {
        let observer = run.join(OBS).await;
        run.observer = Some(observer);
        run.cmd(&format!("gamemode creative {OBS}"));
        run.cmd(&format!("tp {OBS} 4.5 4 8.5"));
        run.flags().await;
        run.full().await;
        run.mode(CREA, "creative", true).await;
        run.mode(SPEC, "spectator", false).await;
        run.sleeper().await;
        run.respawned().await;
        if let Some(observer) = run.observer.take() {
            observer.disconnect().await.unwrap();
        }
        run
    });
    let mut rows = run.rows;
    let world = server.stop().unwrap();
    for (scene, name) in [
        ("file flags", FLAG),
        ("file full", FULL),
        ("file creative", CREA),
        ("file spectator", SPEC),
        ("file sleeping", SLEEP),
        ("file observer", OBS),
        ("file respawned", GONE),
    ] {
        key_rows(&mut rows, scene, &read_player(world.path(), name));
    }
    rows
}

/// Runs Paper and Plank at the same time, prints every row and fails on any that differs.
fn compare(version: GameVersion) {
    if version == GameVersion::V26_4 {
        plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    }
    let (paper, plank) = std::thread::scope(|scope| {
        let plank = scope.spawn(move || run_server(Kind::Plank, version));
        let paper = scope.spawn(move || run_server(Kind::Paper, version));
        (
            paper
                .join()
                .unwrap_or_else(|p| std::panic::resume_unwind(p)),
            plank
                .join()
                .unwrap_or_else(|p| std::panic::resume_unwind(p)),
        )
    });
    let keys: BTreeSet<_> = paper.keys().chain(plank.keys()).collect();
    let cell =
        |rows: &Rows, key: &(String, String)| rows.get(key).map_or("-", String::as_str).to_owned();
    let mut differing = Vec::new();
    for key in keys {
        let (scene, value) = key;
        let (a, b) = (cell(&paper, key), cell(&plank, key));
        if a == b {
            let a: String = a.chars().take(100).collect();
            println!("SAME|{version:?}|{scene}|{value}|{a}");
        } else {
            println!("DIFF|{version:?}|{scene}|{value}|paper {a}|plank {b}");
            differing.push(format!("{scene}: {value}"));
        }
    }
    assert!(
        differing.is_empty(),
        "{} cells differ between Paper and Plank: {differing:?}",
        differing.len()
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn player_file_26_3() {
    compare(GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn player_file_26_4() {
    compare(GameVersion::V26_4);
}
